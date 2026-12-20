// SPDX-License-Identifier: GPL-2.0-only
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/magic.h>
#include <linux/watchdog.h>
#include <net/if.h>
#include <net/route.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/reboot.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/vfs.h>
#include <time.h>
#include <unistd.h>

enum {
	GRACE_SECONDS = 180,
	TOLERANCE_SECONDS = 60,
	TRIAL_DEADLINE_SECONDS = 300,
	COMMIT_DEADLINE_SECONDS = 900,
	CLEAR_AFTER_SECONDS = 600,
	NET_LOST_SECONDS = 3600,
	CHECK_SECONDS = 5,
	TIMEOUT_SECONDS = 30,
	SSH_PORT = 22,
	TCP_LISTEN = 0x0A,
	BOOT_ID_LENGTH = 36,
	QUEUED_REPORTS = 32,
	NONCE_LENGTH = 64,
	REQUESTS_PER_CHECK = 16,
};

enum keepalive { KEEPALIVE_NONE, KEEPALIVE_OK, KEEPALIVE_FAILED };

struct report {
	long long checked, fed, confirmed, committed;
	unsigned int failures;
	enum keepalive keepalive;
	bool alive, network, feed, expired;
};

struct boot {
	char id[BOOT_ID_LENGTH + 1];
	char slot;
	bool trial, must_commit;
};

struct request {
	bool found, committed;
	char nonce[NONCE_LENGTH + 1];
	struct sockaddr_un from;
	socklen_t from_length;
};

static const char *const IFACE = "wlan0";
static const char *const FAIL_COUNT_PATH = "firmware/devicetree/base/chosen/opendot,fail-count";
static const char *const TRIAL_PATH = "firmware/devicetree/base/chosen/opendot,trial";
static const char *const SLOT_PATH = "firmware/devicetree/base/chosen/opendot,slot";
static const char *const REASON_PATH = "firmware/devicetree/base/chosen/opendot,boot-reason";
static const char *const BOOT_ID_PATH = "sys/kernel/random/boot_id";
static const char *const BOOTSTATE_DRIVER_PATH = "bus/platform/drivers/opendot-bootstate";
static const char REQUEST_SOCKET[] = "opendot/supervisor";
static const char CHECK_REQUEST[] = "check ";
static const char COMMITTED_REQUEST[] = "committed ";
static int kmsg = -1;

__attribute__((format(printf, 1, 2))) static void say(const char *fmt, ...)
{
	char line[256];
	va_list ap;
	int n = snprintf(line, sizeof(line), "opendot-watchdogd: ");

	va_start(ap, fmt);
	vsnprintf(line + n, sizeof(line) - (size_t)n, fmt, ap);
	va_end(ap);
	if (kmsg >= 0)
		dprintf(kmsg, "%s\n", line);
}

static long long uptime_centis(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_BOOTTIME, &ts);
	return (long long)ts.tv_sec * 100 + ts.tv_nsec / 10000000;
}

static bool iface_ioctl(unsigned long request, struct ifreq *ifr)
{
	int fd = socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, 0);
	bool ok;

	if (fd < 0)
		return false;
	memset(ifr, 0, sizeof(*ifr));
	strncpy(ifr->ifr_name, IFACE, IFNAMSIZ - 1);
	ok = ioctl(fd, request, ifr) == 0;
	close(fd);
	return ok;
}

static bool link_up(void)
{
	struct ifreq ifr;

	return iface_ioctl(SIOCGIFFLAGS, &ifr) && (ifr.ifr_flags & (IFF_UP | IFF_RUNNING)) == (IFF_UP | IFF_RUNNING);
}

static bool has_ipv4(void)
{
	struct ifreq ifr;

	return iface_ioctl(SIOCGIFADDR, &ifr);
}

static FILE *open_proc(int proc, const char *path)
{
	int fd = openat(proc, path, O_RDONLY | O_CLOEXEC);
	FILE *f;

	if (fd < 0)
		return NULL;
	f = fdopen(fd, "r");
	if (!f)
		close(fd);
	return f;
}

static bool has_default_route(int proc)
{
	char line[256], name[IFNAMSIZ];
	unsigned long dest, gateway;
	unsigned int flags;
	bool found = false;
	FILE *f = open_proc(proc, "net/route");

	if (!f)
		return false;
	while (!found && fgets(line, sizeof(line), f)) {
		if (sscanf(line, "%15s %lx %lx %x", name, &dest, &gateway, &flags) != 4)
			continue;
		found = dest == 0 && (flags & RTF_UP) && strcmp(name, IFACE) == 0;
	}
	fclose(f);
	return found;
}

static bool listens(int proc, const char *path, unsigned int port)
{
	char line[512];
	unsigned int local_port, state;
	bool found = false;
	FILE *f = open_proc(proc, path);

	if (!f)
		return false;
	while (!found && fgets(line, sizeof(line), f)) {
		if (sscanf(line, " %*u: %*[0-9A-Fa-f]:%x %*[0-9A-Fa-f]:%*x %x", &local_port, &state) != 2)
			continue;
		found = local_port == port && state == TCP_LISTEN;
	}
	fclose(f);
	return found;
}

static bool iface_exists(void)
{
	struct ifreq ifr;

	return iface_ioctl(SIOCGIFFLAGS, &ifr);
}

static bool process_running(int proc, const char *name)
{
	char path[32], comm[32];
	struct dirent *entry;
	bool found = false;
	DIR *dir;
	FILE *f;
	int fd;

	fd = dup(proc);
	if (fd < 0)
		return false;
	dir = fdopendir(fd);
	if (!dir) {
		close(fd);
		return false;
	}
	rewinddir(dir);
	while (!found && (entry = readdir(dir))) {
		if (entry->d_name[0] < '1' || entry->d_name[0] > '9')
			continue;
		if (snprintf(path, sizeof(path), "%s/comm", entry->d_name) >= (int)sizeof(path))
			continue;
		f = open_proc(proc, path);
		if (!f)
			continue;
		if (fgets(comm, sizeof(comm), f)) {
			comm[strcspn(comm, "\n")] = '\0';
			found = strcmp(comm, name) == 0;
		}
		fclose(f);
	}
	closedir(dir);
	return found;
}

static const char *alive(int proc)
{
	if (!iface_exists())
		return "wlan0 does not exist";
	if (!process_running(proc, "wpa_supplicant"))
		return "wpa_supplicant is not running";
	if (!process_running(proc, "udhcpc"))
		return "udhcpc is not running";
	if (!listens(proc, "net/tcp", SSH_PORT) && !listens(proc, "net/tcp6", SSH_PORT))
		return "nothing listens on port 22";
	return NULL;
}

static bool network_up(int proc)
{
	return link_up() && has_ipv4() && has_default_route(proc);
}

static bool read_chosen_u32(int sys, const char *path, uint32_t *value)
{
	unsigned char cell[5];
	ssize_t n;
	int fd;

	if (sys < 0)
		return false;
	fd = openat(sys, path, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return false;
	n = read(fd, cell, sizeof(cell));
	close(fd);
	if (n != 4)
		return false;
	*value = (uint32_t)cell[0] << 24 | (uint32_t)cell[1] << 16 | (uint32_t)cell[2] << 8 | (uint32_t)cell[3];
	return true;
}

static bool key_trial(int sys)
{
	char reason[sizeof("key") + 1];
	ssize_t n;
	int fd = openat(sys, REASON_PATH, O_RDONLY | O_CLOEXEC);

	if (fd < 0)
		return false;
	n = read(fd, reason, sizeof(reason));
	close(fd);
	return n == sizeof("key") && memcmp(reason, "key", sizeof("key")) == 0;
}

static bool skip_driver_entry(const char *name)
{
	static const char *const skip[] = { ".", "..", "bind", "unbind", "uevent", "module" };

	for (size_t i = 0; i < sizeof(skip) / sizeof(skip[0]); i++)
		if (strcmp(name, skip[i]) == 0)
			return true;
	return false;
}

static bool clear_fail_count(int sys)
{
	char path[NAME_MAX + sizeof("/clear_fail_count")];
	struct dirent *entry;
	bool cleared = false;
	DIR *dir;
	int drv, fd;

	drv = openat(sys, BOOTSTATE_DRIVER_PATH, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	if (drv < 0)
		return false;
	dir = fdopendir(drv);
	if (!dir) {
		close(drv);
		return false;
	}
	while (!cleared && (entry = readdir(dir))) {
		if (skip_driver_entry(entry->d_name))
			continue;
		if (snprintf(path, sizeof(path), "%s/clear_fail_count", entry->d_name) >= (int)sizeof(path))
			continue;
		fd = openat(drv, path, O_WRONLY | O_CLOEXEC);
		if (fd < 0)
			continue;
		cleared = write(fd, "1\n", 2) == 2;
		close(fd);
	}
	closedir(dir);
	return cleared;
}

static bool identify_boot(int proc, int sys, struct boot *boot)
{
	char text[BOOT_ID_LENGTH + 2];
	ssize_t n;
	int fd;

	fd = openat(proc, BOOT_ID_PATH, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return false;
	n = read(fd, text, sizeof(text));
	close(fd);
	if (n != BOOT_ID_LENGTH + 1 || text[BOOT_ID_LENGTH] != '\n')
		return false;
	memcpy(boot->id, text, BOOT_ID_LENGTH);
	boot->id[BOOT_ID_LENGTH] = '\0';
	if (sys < 0)
		return false;
	fd = openat(sys, SLOT_PATH, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return false;
	n = read(fd, text, sizeof(text));
	close(fd);
	if (n != 2 || (text[0] != 'a' && text[0] != 'b') || text[1] != '\0')
		return false;
	boot->slot = text[0];
	return true;
}

static int open_tmpfs_dir(int parent, const char *name)
{
	int fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
	struct statfs fs;

	if (fd >= 0 && (fstatfs(fd, &fs) != 0 || fs.f_type != TMPFS_MAGIC)) {
		close(fd);
		return -1;
	}
	return fd;
}

static int open_state_dir(int proc, bool create)
{
	int root, run, dir;

	root = openat(proc, "1/root", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	if (root < 0)
		return -1;
	run = open_tmpfs_dir(root, "run");
	close(root);
	if (run < 0)
		return -1;
	if (create)
		mkdirat(run, "opendot", 0755);
	dir = open_tmpfs_dir(run, "opendot");
	close(run);
	return dir;
}

static bool confirmed(int proc)
{
	struct stat st;
	int dir = open_state_dir(proc, false);
	bool valid;

	if (dir < 0)
		return false;
	valid = fstatat(dir, "reachable", &st, AT_SYMLINK_NOFOLLOW) == 0 &&
		S_ISREG(st.st_mode) && st.st_size == 0 && st.st_nlink == 1;
	close(dir);
	return valid;
}

static const char *moment(char *text, size_t size, long long centis)
{
	if (centis < 0)
		return "never";
	snprintf(text, size, "%lld.%02lld", centis / 100, centis % 100);
	return text;
}

static int format_report(char *text, size_t size, const struct boot *boot, const struct report *r)
{
	static const char *const results[] = { "none", "ok", "failed" };
	char checked[32], fed[32], confirmed_at[32], committed_at[32], commit_deadline[16] = "none";
	int n;

	if (boot->must_commit)
		snprintf(commit_deadline, sizeof(commit_deadline), "%d", COMMIT_DEADLINE_SECONDS);
	n = snprintf(text, size,
		     "format 2\nboot-id %s\nslot %c\ntrial %d\nchecked %s\nalive %d\nnetwork %d\nfeed %d\n"
		     "keepalive %s\nkeepalive-failures %u\nfed %s\ndeadline %d\nconfirmed %s\n"
		     "commit-deadline %s\ncommitted %s\nexpired %d\nend\n",
		     boot->id, boot->slot, boot->trial, moment(checked, sizeof(checked), r->checked), r->alive,
		     r->network, r->feed, results[r->keepalive], r->failures, moment(fed, sizeof(fed), r->fed),
		     TRIAL_DEADLINE_SECONDS, moment(confirmed_at, sizeof(confirmed_at), r->confirmed),
		     commit_deadline, moment(committed_at, sizeof(committed_at), r->committed), r->expired);
	return n < 0 || (size_t)n >= size ? -1 : n;
}

static void write_report(int proc, const struct boot *boot, const struct report *r)
{
	char text[512];
	bool written;
	int dir, fd, n;

	n = format_report(text, sizeof(text), boot, r);
	if (n < 0)
		return;
	dir = open_state_dir(proc, true);
	if (dir < 0)
		return;
	unlinkat(dir, "supervisor.new", 0);
	fd = openat(dir, "supervisor.new", O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0444);
	if (fd >= 0) {
		written = write(fd, text, (size_t)n) == n;
		written = close(fd) == 0 && written;
		if (!written || renameat(dir, "supervisor.new", dir, "supervisor") != 0)
			unlinkat(dir, "supervisor.new", 0);
	}
	close(dir);
}

static void remove_report(int proc)
{
	int dir = open_state_dir(proc, true);

	if (dir < 0)
		return;
	unlinkat(dir, "supervisor", 0);
	close(dir);
}

static void report_until_closed(int queue, int proc, const struct boot *boot)
{
	struct report reports[QUEUED_REPORTS];
	ssize_t n;

	for (;;) {
		n = read(queue, reports, sizeof(reports));
		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0 || n % (ssize_t)sizeof(reports[0]) != 0)
			break;
		write_report(proc, boot, &reports[n / (ssize_t)sizeof(reports[0]) - 1]);
	}
	remove_report(proc);
}

static int listen_for_requests(void)
{
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	int fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);

	if (fd < 0)
		return -1;
	memcpy(address.sun_path + 1, REQUEST_SOCKET, sizeof(REQUEST_SOCKET) - 1);
	if (bind(fd, (struct sockaddr *)&address, offsetof(struct sockaddr_un, sun_path) + sizeof(REQUEST_SOCKET)) != 0) {
		close(fd);
		return -1;
	}
	return fd;
}

static bool read_nonce(const char *text, size_t length, const char *request, char *nonce)
{
	const size_t prefix = strlen(request);

	if (length != prefix + NONCE_LENGTH || memcmp(text, request, prefix) != 0)
		return false;
	memcpy(nonce, text + prefix, NONCE_LENGTH);
	nonce[NONCE_LENGTH] = '\0';
	return strspn(nonce, "0123456789abcdef") == NONCE_LENGTH;
}

static struct request take_requests(int requests)
{
	struct request last = { 0 };

	for (int i = 0; requests >= 0 && i < REQUESTS_PER_CHECK; i++) {
		struct request next = { .found = true, .committed = last.committed, .from_length = sizeof(next.from) };
		char text[128];
		ssize_t n = recvfrom(requests, text, sizeof(text), MSG_DONTWAIT, (struct sockaddr *)&next.from,
				     &next.from_length);

		if (n < 0)
			break;
		if (next.from_length <= offsetof(struct sockaddr_un, sun_path))
			continue;
		if (read_nonce(text, (size_t)n, COMMITTED_REQUEST, next.nonce))
			next.committed = true;
		else if (!read_nonce(text, (size_t)n, CHECK_REQUEST, next.nonce))
			continue;
		last = next;
	}
	return last;
}

static void answer(int requests, const struct request *request, const struct boot *boot, const struct report *r)
{
	char text[640];
	int n = snprintf(text, sizeof(text), "reply %s\n", request->nonce);
	int length = format_report(text + n, sizeof(text) - (size_t)n, boot, r);

	if (length > 0)
		sendto(requests, text, (size_t)(n + length), MSG_DONTWAIT | MSG_NOSIGNAL,
		       (const struct sockaddr *)&request->from, request->from_length);
}

static int start_reporter(int wdt, int proc, int requests, const struct boot *boot)
{
	int queue[2];
	pid_t pid;

	if (pipe(queue) != 0)
		return -1;
	if (fcntl(queue[1], F_SETFL, O_NONBLOCK) != 0) {
		close(queue[0]);
		close(queue[1]);
		return -1;
	}
	pid = fork();
	if (pid == 0) {
		close(wdt);
		close(queue[1]);
		if (requests >= 0)
			close(requests);
		prctl(PR_SET_NAME, "opendot-report");
		report_until_closed(queue[0], proc, boot);
		_exit(0);
	}
	close(queue[0]);
	if (pid < 0) {
		close(queue[1]);
		return -1;
	}
	return queue[1];
}

static bool fill_standard_fds(void)
{
	int fd;

	do {
		fd = open("/dev/null", O_RDWR | O_CLOEXEC);
		if (fd < 0)
			fd = open("/", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	} while (fd >= 0 && fd <= STDERR_FILENO);
	if (fd >= 0)
		close(fd);
	for (fd = STDIN_FILENO; fd <= STDERR_FILENO; fd++)
		if (fcntl(fd, F_GETFD) < 0)
			return false;
	return true;
}

static void leave_console(void)
{
	int null = open("/dev/null", O_RDWR | O_CLOEXEC);
	int error = null < 0 ? errno : 0;

	for (int fd = STDIN_FILENO; null >= 0 && fd <= STDERR_FILENO; fd++)
		if (dup2(null, fd) < 0)
			error = errno;
	if (null >= 0)
		close(null);
	if (error)
		say("a standard descriptor still points where it did at the start: errno %d", error);
}

static void set_timeout(int wdt)
{
	int timeout = TIMEOUT_SECONDS;

	if (ioctl(wdt, WDIOC_SETTIMEOUT, &timeout) == 0)
		say("timeout %d s", timeout);
	else if (ioctl(wdt, WDIOC_GETTIMEOUT, &timeout) == 0)
		say("timeout %d s, the driver refused to set %d s", timeout, TIMEOUT_SECONDS);
	else
		say("timeout unknown, the driver neither set %d s nor told its own: errno %d", TIMEOUT_SECONDS, errno);
}

static bool keep_alive(int wdt, struct report *report)
{
	if (ioctl(wdt, WDIOC_KEEPALIVE, 0) == 0) {
		report->keepalive = KEEPALIVE_OK;
		report->fed = uptime_centis();
		return true;
	}
	report->keepalive = KEEPALIVE_FAILED;
	if (report->failures++ == 0)
		say("the watchdog refused a keepalive: errno %d", errno);
	return false;
}

int main(void)
{
	int wdt, proc, sys, reports = -1, requests = -1;
	const char *last = "";
	long last_alive = 0, net_since = -1;
	long long net_lost_since = -1;
	uint32_t fail_count = 0, trial_cell;
	struct report report = { .fed = -1, .confirmed = -1, .committed = -1 };
	struct boot boot = { 0 };
	bool trial, trial_valid, identified, net_seen = false;
	bool clear_pending, clear_failed = false;
	bool filled = fill_standard_fds();
	pid_t pid;

	kmsg = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
	if (!filled) {
		say("cannot fill the standard descriptors");
		return 1;
	}
	wdt = open("/dev/watchdog", O_WRONLY | O_CLOEXEC);
	if (wdt < 0) {
		say("cannot open /dev/watchdog");
		return 1;
	}
	proc = open("/proc", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	if (proc < 0) {
		say("cannot open /proc");
		return 1;
	}
	sys = open("/sys", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	if (sys < 0)
		say("cannot open /sys");
	read_chosen_u32(sys, FAIL_COUNT_PATH, &fail_count);
	clear_pending = fail_count > 0;
	trial_valid = read_chosen_u32(sys, TRIAL_PATH, &trial_cell) && trial_cell <= 1;
	trial = !trial_valid || trial_cell != 0;
	if (!trial_valid && sys >= 0 && faccessat(sys, SLOT_PATH, F_OK, 0) == 0)
		say("WARNING: /chosen has opendot,slot but no valid opendot,trial; treating this boot as a trial");
	set_timeout(wdt);
	keep_alive(wdt, &report);
	identified = trial_valid && identify_boot(proc, sys, &boot);
	boot.trial = trial;
	boot.must_commit = trial_valid && trial && !key_trial(sys);

	pid = fork();
	if (pid < 0) {
		say("fork failed");
		return 1;
	}
	if (pid > 0)
		return 0;

	setsid();
	signal(SIGTERM, SIG_IGN);
	signal(SIGHUP, SIG_IGN);
	signal(SIGINT, SIG_IGN);
	signal(SIGPIPE, SIG_IGN);
	signal(SIGCHLD, SIG_IGN);
	leave_console();
	if (chdir("/") != 0)
		say("cannot change to /");
	say("fed for %d s after boot, then while wlan0 exists, wpa_supplicant and udhcpc run and port 22 listens, with "
	    "%d s of tolerance", GRACE_SECONDS, TOLERANCE_SECONDS);
	if (trial)
		say("trial boot: needs a remote confirmation within %d s", TRIAL_DEADLINE_SECONDS);
	else
		say("committed boot");
	if (boot.must_commit)
		say("this trial ends at %d s unless it is committed", COMMIT_DEADLINE_SECONDS);
	if (identified) {
		requests = listen_for_requests();
		if (requests < 0)
			say("cannot answer a commit in this boot: errno %d", errno);
		reports = start_reporter(wdt, proc, requests, &boot);
	}
	if (reports < 0)
		say("no supervisor report in this boot, so nothing can be committed");

	for (;;) {
		struct request request = take_requests(requests);
		long long checked = uptime_centis();
		long now = (long)(checked / 100);
		const char *problem = alive(proc);
		bool net = !problem && network_up(proc);
		bool feed;
		const char *state;

		if (!problem)
			last_alive = now;
		if (trial && report.confirmed < 0 && !report.expired) {
			bool seen = confirmed(proc);
			long long at = uptime_centis();

			if (at >= TRIAL_DEADLINE_SECONDS * 100LL) {
				report.expired = true;
			} else if (seen) {
				report.confirmed = at;
				say("confirmed at %lld s", at / 100);
			}
		}
		if (boot.must_commit && report.confirmed >= 0 && report.committed < 0 && !report.expired) {
			long long at = uptime_centis();

			if (request.committed) {
				report.committed = at;
				say("committed at %lld s", at / 100);
			} else if (at >= COMMIT_DEADLINE_SECONDS * 100LL) {
				report.expired = true;
			}
		}
		if (net) {
			if (net_since < 0) {
				net_since = now;
				say("network up");
			}
			net_seen = true;
			net_lost_since = -1;
		} else {
			if (net_since >= 0)
				say("network lost");
			net_since = -1;
			if (net_seen && net_lost_since < 0)
				net_lost_since = checked;
		}
		if (clear_pending && net && now - net_since >= CLEAR_AFTER_SECONDS && (!trial || report.confirmed >= 0)) {
			if (clear_fail_count(sys)) {
				say("cleared fail count %u", (unsigned int)fail_count);
				clear_pending = false;
			} else if (!clear_failed) {
				say("cannot clear fail count %u, retrying while the network is up", (unsigned int)fail_count);
				clear_failed = true;
			}
		}

		if (report.expired) {
			feed = false;
			state = report.confirmed < 0 ? "trial not confirmed by 300 s, not feeding" :
						       "trial not committed by 900 s, not feeding";
		} else if (now < GRACE_SECONDS) {
			feed = true;
			state = problem ? "starting" : "alive";
		} else if (!problem) {
			feed = true;
			state = "alive";
		} else if (now - last_alive < TOLERANCE_SECONDS) {
			feed = true;
			state = problem;
		} else {
			feed = false;
			state = "not alive too long, not feeding";
		}

		report.keepalive = KEEPALIVE_NONE;
		if (feed && !keep_alive(wdt, &report))
			state = "the watchdog refuses to be fed";
		if (strcmp(state, last) != 0) {
			say("%s", state);
			last = state;
		}
		report.checked = checked;
		report.alive = !problem;
		report.network = net;
		report.feed = feed;
		if (reports >= 0 && write(reports, &report, sizeof(report)) < 0 && errno == EPIPE) {
			say("the supervisor report ended, so nothing can be committed once the last one is old");
			close(reports);
			reports = -1;
		}
		if (request.found)
			answer(requests, &request, &boot, &report);
		if (feed && net_lost_since >= 0 && checked - net_lost_since >= NET_LOST_SECONDS * 100LL) {
			say("network lost for %d s, rebooting once", NET_LOST_SECONDS);
			sync();
			if (reboot(RB_AUTOBOOT) < 0)
				say("network recovery reboot failed (errno %d), waiting another %d s", errno, NET_LOST_SECONDS);
			net_lost_since = uptime_centis();
		}
		sleep(CHECK_SECONDS);
	}
}
