// SPDX-License-Identifier: GPL-2.0-only
#include <dirent.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/watchdog.h>
#include <net/if.h>
#include <net/route.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/reboot.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum {
	GRACE_SECONDS = 180,
	TOLERANCE_SECONDS = 60,
	TRIAL_DEADLINE_SECONDS = 300,
	CLEAR_AFTER_SECONDS = 600,
	NET_LOST_SECONDS = 3600,
	CHECK_SECONDS = 5,
	TIMEOUT_SECONDS = 30,
	SSH_PORT = 22,
	TCP_LISTEN = 0x0A,
};

static const char *const IFACE = "wlan0";
static const char *const FAIL_COUNT_PATH = "firmware/devicetree/base/chosen/opendot,fail-count";
static const char *const TRIAL_PATH = "firmware/devicetree/base/chosen/opendot,trial";
static const char *const SLOT_PATH = "firmware/devicetree/base/chosen/opendot,slot";
static const char *const CONFIRM_PATH = "1/root/run/opendot/reachable";
static const char *const BOOTSTATE_DRIVER_PATH = "bus/platform/drivers/opendot-bootstate";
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

static long uptime_seconds(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_BOOTTIME, &ts);
	return (long)ts.tv_sec;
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

	return fd < 0 ? NULL : fdopen(fd, "r");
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

static bool comm_is(int base, const char *path, const char *name)
{
	char comm[32];
	bool same = false;
	FILE *f = open_proc(base, path);

	if (!f)
		return false;
	if (fgets(comm, sizeof(comm), f)) {
		comm[strcspn(comm, "\n")] = '\0';
		same = strcmp(comm, name) == 0;
	}
	fclose(f);
	return same;
}

static bool process_running(int proc, const char *name, int *seen)
{
	char path[32];
	struct dirent *entry;
	bool found = false;
	DIR *dir;
	int fd;

	if (*seen >= 0) {
		if (comm_is(*seen, "comm", name))
			return true;
		close(*seen);
		*seen = -1;
	}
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
		found = comm_is(proc, path, name);
		if (found)
			*seen = openat(proc, entry->d_name, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
	}
	closedir(dir);
	return found;
}

static const char *alive(int proc)
{
	static int supplicant = -1, dhcp = -1;

	if (!iface_exists())
		return "wlan0 does not exist";
	if (!process_running(proc, "wpa_supplicant", &supplicant))
		return "wpa_supplicant is not running";
	if (!process_running(proc, "udhcpc", &dhcp))
		return "udhcpc is not running";
	if (!listens(proc, "net/tcp", SSH_PORT) && !listens(proc, "net/tcp6", SSH_PORT))
		return "nothing listens on port 22";
	return NULL;
}

static bool network_up(int proc)
{
	return link_up() && has_ipv4() && has_default_route(proc);
}

static bool confirmed(int proc)
{
	struct stat st;

	return fstatat(proc, CONFIRM_PATH, &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(st.st_mode);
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

int main(void)
{
	int timeout = TIMEOUT_SECONDS;
	int wdt, proc, sys, null;
	const char *last = "";
	long last_alive = 0, net_since = -1, net_lost_since = -1;
	uint32_t fail_count = 0, trial_cell;
	bool trial, trial_valid, is_confirmed = false, expired = false, net_seen = false;
	bool clear_pending, clear_failed = false;
	pid_t pid;

	kmsg = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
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
	if (ioctl(wdt, WDIOC_SETTIMEOUT, &timeout) != 0)
		ioctl(wdt, WDIOC_GETTIMEOUT, &timeout);
	ioctl(wdt, WDIOC_KEEPALIVE, 0);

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
	null = open("/dev/null", O_RDWR | O_CLOEXEC);
	if (null >= 0) {
		dup2(null, STDIN_FILENO);
		dup2(null, STDOUT_FILENO);
		dup2(null, STDERR_FILENO);
		close(null);
	}
	if (chdir("/") != 0)
		say("cannot change to /");
	say("timeout %d s; fed for %d s after boot, then while wlan0 exists, wpa_supplicant and udhcpc run and port 22 "
	    "listens, with %d s of tolerance", timeout, GRACE_SECONDS, TOLERANCE_SECONDS);
	if (trial)
		say("trial boot: needs a remote confirmation within %d s", TRIAL_DEADLINE_SECONDS);
	else
		say("committed boot");

	for (;;) {
		long now;
		const char *problem = alive(proc);
		bool net = !problem && network_up(proc);
		bool marker = trial && !is_confirmed && !expired && confirmed(proc);
		bool feed;
		const char *state;

		now = uptime_seconds();
		if (!problem)
			last_alive = now;
		if (marker && now < TRIAL_DEADLINE_SECONDS) {
			is_confirmed = true;
			say("confirmed at %ld s", now);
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
				net_lost_since = now;
		}
		if (clear_pending && net && now - net_since >= CLEAR_AFTER_SECONDS && (!trial || is_confirmed)) {
			if (clear_fail_count(sys)) {
				say("cleared fail count %u", (unsigned int)fail_count);
				clear_pending = false;
			} else if (!clear_failed) {
				say("cannot clear fail count %u, retrying while the network is up", (unsigned int)fail_count);
				clear_failed = true;
			}
		}
		if (trial && !is_confirmed && now >= TRIAL_DEADLINE_SECONDS)
			expired = true;

		if (expired) {
			feed = false;
			state = "trial not confirmed by 300 s, not feeding";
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

		if (feed)
			ioctl(wdt, WDIOC_KEEPALIVE, 0);
		if (strcmp(state, last) != 0) {
			say("%s", state);
			last = state;
		}
		if (feed && net_lost_since >= 0 && now - net_lost_since >= NET_LOST_SECONDS) {
			say("network lost for %d s, rebooting once", NET_LOST_SECONDS);
			sync();
			reboot(RB_AUTOBOOT);
		}
		sleep(CHECK_SECONDS);
	}
}
