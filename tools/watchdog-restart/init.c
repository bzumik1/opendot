// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/watchdog.h>
#include <linux/reboot.h>
#include <sys/syscall.h>
#include <sched.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <termios.h>
#include <unistd.h>

#define MACHINE "linux,dummy-virt"
#define IDENTITY "mtk-wdt"
#define DEVICE_PREFIX "50000000."
#define TIMEOUT_SECONDS 30
#define FEED_TIMEOUT_SECONDS 28
#define SHUTDOWN_FILE "/proc/lab_shutdown"
#define SYSFS_WATCHDOG "/sys/class/watchdog/watchdog0"

struct action {
	const char *name;
	unsigned int mode;
	int opened;
};

static const struct action actions[] = {
	{ "restart", RB_AUTOBOOT, 1 },
	{ "try-a", LINUX_REBOOT_CMD_RESTART2, 1 },
	{ "try-b", LINUX_REBOOT_CMD_RESTART2, 1 },
	{ "bootloader", LINUX_REBOOT_CMD_RESTART2, 1 },
	{ "inherited", RB_AUTOBOOT, 0 },
	{ "halt", RB_HALT_SYSTEM, 1 },
	{ "poweroff", RB_POWER_OFF, 1 },
	{ "inactive", RB_AUTOBOOT, 0 },
};

static void __attribute__((noreturn, format(printf, 1, 2))) fail(const char *format, ...)
{
	va_list args;

	fflush(stdout);
	fputs("LAB init error: ", stderr);
	va_start(args, format);
	vfprintf(stderr, format, args);
	va_end(args);
	fputc('\n', stderr);
	fflush(stderr);
	if (getpid() != 1)
		_exit(1);
	for (;;)
		pause();
}

static void mount_filesystem(const char *type, const char *target)
{
	if (mkdir(target, 0755) && errno != EEXIST)
		fail("mkdir %s: %s", target, strerror(errno));
	if (mount(type, target, type, MS_NOSUID | MS_NOEXEC, NULL) && errno != EBUSY)
		fail("mount %s: %s", target, strerror(errno));
}

static void attach_console(void)
{
	int fd = open("/dev/console", O_RDWR | O_NOCTTY);

	if (fd < 0)
		fail("open /dev/console: %s", strerror(errno));
	for (int target = 0; target <= 2; target++)
		if (fd != target && dup2(fd, target) < 0)
			fail("dup2 %d: %s", target, strerror(errno));
	if (fd > 2)
		close(fd);
}

static size_t read_file(const char *path, char *buffer, size_t size)
{
	size_t length = 0;
	int fd = open(path, O_RDONLY | O_CLOEXEC);

	if (fd < 0)
		fail("open %s: %s", path, strerror(errno));
	for (;;) {
		ssize_t count = read(fd, buffer + length, size - length);

		if (count < 0 && errno == EINTR)
			continue;
		if (count < 0)
			fail("read %s: %s", path, strerror(errno));
		if (count == 0)
			break;
		length += (size_t)count;
		if (length == size)
			fail("%s is too long", path);
	}
	close(fd);
	buffer[length] = '\0';
	return length;
}

static void require_machine(void)
{
	char compatible[1024];
	size_t length = read_file("/proc/device-tree/compatible", compatible, sizeof(compatible));

	for (size_t offset = 0; offset < length; offset += strlen(compatible + offset) + 1)
		if (!strcmp(compatible + offset, MACHINE))
			return;
	fail("machine is not %s", MACHINE);
}

static const struct action *select_action(void)
{
	static const char key[] = "lab.action=";
	char cmdline[4096];
	const struct action *selected = NULL;

	read_file("/proc/cmdline", cmdline, sizeof(cmdline));
	for (char *token = strtok(cmdline, " \t\n"); token; token = strtok(NULL, " \t\n")) {
		const struct action *match = NULL;

		if (strncmp(token, key, sizeof(key) - 1))
			continue;
		if (selected)
			fail("lab.action is given more than once");
		for (size_t i = 0; i < sizeof(actions) / sizeof(actions[0]); i++)
			if (!strcmp(token + sizeof(key) - 1, actions[i].name))
				match = &actions[i];
		if (!match)
			fail("unknown %s", token);
		selected = match;
	}
	if (!selected)
		fail("lab.action is missing");
	return selected;
}

static int selected(const char *key)
{
	size_t length = strlen(key);
	char cmdline[4096];
	int found = 0;

	read_file("/proc/cmdline", cmdline, sizeof(cmdline));
	for (char *token = strtok(cmdline, " \t\n"); token; token = strtok(NULL, " \t\n")) {
		if (strncmp(token, key, length))
			continue;
		if (found)
			fail("%s is given more than once", key);
		if (strcmp(token + length, "1"))
			fail("unknown %s", token);
		found = 1;
	}
	return found;
}

static const char *resolve_name(const char *path, char *resolved)
{
	if (!realpath(path, resolved))
		fail("resolve %s: %s", path, strerror(errno));
	return strrchr(resolved, '/') + 1;
}

static void require_watchdog(void)
{
	char device_path[PATH_MAX];
	char driver_path[PATH_MAX];
	const char *device = resolve_name(SYSFS_WATCHDOG "/device", device_path);
	const char *driver = resolve_name(SYSFS_WATCHDOG "/device/driver", driver_path);

	if (strncmp(device, DEVICE_PREFIX, strlen(DEVICE_PREFIX)))
		fail("watchdog0 is %s, expected %s*", device, DEVICE_PREFIX);
	if (strcmp(driver, IDENTITY))
		fail("watchdog0 driver is %s, expected %s", driver, IDENTITY);
	char value[8];
	read_file(SYSFS_WATCHDOG "/nowayout", value, sizeof(value));
	if (strcmp(value, "1\n"))
		fail("nowayout is not 1");
}

static int arm_watchdog(void)
{
	struct watchdog_info info = { 0 };
	int timeout = TIMEOUT_SECONDS;
	int pretimeout;
	int fd = open("/dev/watchdog0", O_RDWR | O_CLOEXEC);

	if (fd < 0)
		fail("open /dev/watchdog0: %s", strerror(errno));
	if (ioctl(fd, WDIOC_GETSUPPORT, &info))
		fail("WDIOC_GETSUPPORT: %s", strerror(errno));
	if (strncmp((const char *)info.identity, IDENTITY, sizeof(info.identity)))
		fail("watchdog0 identity is %.32s, expected %s", (const char *)info.identity, IDENTITY);
	if (ioctl(fd, WDIOC_SETTIMEOUT, &timeout))
		fail("WDIOC_SETTIMEOUT: %s", strerror(errno));
	if (ioctl(fd, WDIOC_KEEPALIVE, 0))
		fail("WDIOC_KEEPALIVE: %s", strerror(errno));
	timeout = -1;
	pretimeout = -1;
	if (ioctl(fd, WDIOC_GETTIMEOUT, &timeout))
		fail("WDIOC_GETTIMEOUT: %s", strerror(errno));
	if (ioctl(fd, WDIOC_GETPRETIMEOUT, &pretimeout))
		fail("WDIOC_GETPRETIMEOUT: %s", strerror(errno));
	if (timeout != TIMEOUT_SECONDS)
		fail("timeout is %d, expected %d", timeout, TIMEOUT_SECONDS);
	if (pretimeout != TIMEOUT_SECONDS / 2)
		fail("pretimeout is %d, expected 15", pretimeout);
	return fd;
}

static void __attribute__((noreturn)) feed_watchdog(int watchdog, int shutdown)
{
	static const char ready[] = "ready\n";
	static const char done[] = "done\n";
	char message[16];
	int timeout = FEED_TIMEOUT_SECONDS;
	int pretimeout = 0;
	int keep_error;
	int write_error;
	int timeout_error;
	int pretimeout_error;
	ssize_t count = read(shutdown, message, sizeof(message));

	if (count < 0)
		fail("read %s: %s", SHUTDOWN_FILE, strerror(errno));
	if (count != sizeof(ready) - 1 || memcmp(message, ready, sizeof(ready) - 1))
		fail("%s is not ready", SHUTDOWN_FILE);
	keep_error = ioctl(watchdog, WDIOC_KEEPALIVE, 0) < 0 ? errno : 0;
	count = write(watchdog, "", 1);
	write_error = count < 0 ? errno : count == 1 ? 0 : EIO;
	timeout_error = ioctl(watchdog, WDIOC_SETTIMEOUT, &timeout) < 0 ? errno : 0;
	pretimeout_error = ioctl(watchdog, WDIOC_SETPRETIMEOUT, &pretimeout) < 0 ? errno : 0;
	if (printf("LAB feed keep=%d write=%d timeout=%d pretimeout=%d\n", keep_error, write_error,
		   timeout_error, pretimeout_error) < 0 || fflush(stdout))
		fail("console write: %s", strerror(errno));
	tcdrain(STDOUT_FILENO);
	count = write(shutdown, done, sizeof(done) - 1);
	if (count != sizeof(done) - 1)
		fail("write %s: %s", SHUTDOWN_FILE, count < 0 ? strerror(errno) : "short write");
	_exit(0);
}

static void start_feeder(int watchdog)
{
	int shutdown = open(SHUTDOWN_FILE, O_RDWR | O_CLOEXEC);
	pid_t child;

	if (shutdown < 0)
		fail("open %s: %s", SHUTDOWN_FILE, strerror(errno));
	child = fork();
	if (child < 0)
		fail("fork: %s", strerror(errno));
	if (!child)
		feed_watchdog(watchdog, shutdown);
	close(shutdown);
}

static void __attribute__((noreturn)) race_watchdog(int watchdog)
{
	cpu_set_t set;

	CPU_ZERO(&set);
	CPU_SET(1, &set);
	if (sched_setaffinity(0, sizeof(set), &set))
		fail("sched_setaffinity cpu1: %s", strerror(errno));
	for (;;) {
		ssize_t count;

		if (ioctl(watchdog, WDIOC_KEEPALIVE, 0) < 0 && errno != ESHUTDOWN)
			fail("WDIOC_KEEPALIVE: %s", strerror(errno));
		count = write(watchdog, "", 1);
		if (count != 1 && (count >= 0 || errno != ESHUTDOWN))
			fail("concurrent write: %s", count < 0 ? strerror(errno) : "short write");
	}
}

static void start_racer(int watchdog)
{
	cpu_set_t set;
	pid_t child;

	CPU_ZERO(&set);
	CPU_SET(0, &set);
	if (sched_setaffinity(0, sizeof(set), &set))
		fail("sched_setaffinity cpu0: %s", strerror(errno));
	child = fork();
	if (child < 0)
		fail("fork: %s", strerror(errno));
	if (!child)
		race_watchdog(watchdog);
}

int main(void)
{
	const struct action *action;
	int watchdog = -1;
	int feed;
	int smp;

	if (getpid() != 1)
		fail("not running as PID 1");
	mount_filesystem("devtmpfs", "/dev");
	attach_console();
	mount_filesystem("proc", "/proc");
	mount_filesystem("sysfs", "/sys");
	require_machine();
	action = select_action();
	feed = selected("lab.feed=");
	smp = selected("lab.smp=");
	if (feed && smp)
		fail("lab.feed and lab.smp are mutually exclusive");
	if (smp && (strcmp(action->name, "restart") &&
		    strcmp(action->name, "try-a") && strcmp(action->name, "try-b")))
		fail("lab.smp requires action restart, try-a or try-b");
	require_watchdog();
	if (action->opened)
		watchdog = arm_watchdog();
	if (printf("LAB init action=%s opened=%d\n", action->name, action->opened) < 0 || fflush(stdout))
		fail("console write: %s", strerror(errno));
	tcdrain(STDOUT_FILENO);
	if (feed && action->opened)
		start_feeder(watchdog);
	if (smp)
		start_racer(watchdog);
	if (action->mode == LINUX_REBOOT_CMD_RESTART2)
		syscall(SYS_reboot, LINUX_REBOOT_MAGIC1, LINUX_REBOOT_MAGIC2, action->mode, action->name);
	else
		reboot(action->mode);
	fail("reboot %s returned: %s", action->name, strerror(errno));
}
