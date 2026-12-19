// SPDX-License-Identifier: GPL-2.0-or-later

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/watchdog.h>
#include <net/if.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

enum { LINK_ABSENT, LINK_DOWN, LINK_UP };

static long long clock_cs;
static int link_state, has_address, keepalive_errno, delay_alive_cs, delay_confirm_cs;
static int commands = -1, rounds = -1, events = -1;

int __real_open(const char *path, int flags, ...);
int __real_ioctl(int fd, unsigned long request, ...);
int __real_fstatat(int dir, const char *path, struct stat *st, int flags);
pid_t __real_fork(void);
int __real_bind(int fd, const struct sockaddr *address, socklen_t length);

static void set(const char *line)
{
	if (sscanf(line, "%lld %d %d %d %d %d", &clock_cs, &link_state, &has_address, &keepalive_errno,
		   &delay_alive_cs, &delay_confirm_cs) != 6)
		_exit(99);
}

static int inside(const char *name, int flags)
{
	char path[PATH_MAX];

	snprintf(path, sizeof(path), "%s/%s", getenv("OD_BOARD"), name);
	return __real_open(path, flags);
}

__attribute__((constructor)) static void start(void)
{
	set(getenv("OD_START"));
	commands = fcntl(STDIN_FILENO, F_DUPFD_CLOEXEC, 100);
	rounds = fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 100);
	events = inside("events", O_WRONLY | O_APPEND | O_CLOEXEC);
	if (commands < 0 || rounds < 0 || events < 0)
		_exit(99);
	for (const char *fd = getenv("OD_CLOSED"); *fd; fd++)
		close(*fd - '0');
}

int __wrap_open(const char *path, int flags, ...)
{
	if (strcmp(path, "/dev/kmsg") == 0)
		return inside("kmsg", flags | O_APPEND);
	if (strcmp(path, "/dev/watchdog") == 0)
		return inside("watchdog", flags);
	if (strcmp(path, "/proc") == 0)
		return inside("proc", flags);
	if (strcmp(path, "/sys") == 0)
		return inside("sys", flags);
	return __real_open(path, flags);
}

int __wrap_ioctl(int fd, unsigned long request, ...)
{
	struct ifreq *ifr;
	va_list ap;
	void *arg;

	va_start(ap, request);
	arg = va_arg(ap, void *);
	va_end(ap);
	switch (request) {
	case WDIOC_SETTIMEOUT:
		return 0;
	case WDIOC_KEEPALIVE:
		dprintf(events, "keepalive %lld %d\n", clock_cs, keepalive_errno);
		errno = keepalive_errno;
		return keepalive_errno ? -1 : 0;
	case SIOCGIFFLAGS:
		clock_cs += delay_alive_cs;
		delay_alive_cs = 0;
		ifr = arg;
		ifr->ifr_flags = link_state == LINK_UP ? IFF_UP | IFF_RUNNING : 0;
		errno = ENODEV;
		return link_state == LINK_ABSENT ? -1 : 0;
	case SIOCGIFADDR:
		errno = EADDRNOTAVAIL;
		return has_address ? 0 : -1;
	default:
		return __real_ioctl(fd, request, arg);
	}
}

int __wrap_fstatat(int dir, const char *path, struct stat *st, int flags)
{
	clock_cs += delay_confirm_cs;
	delay_confirm_cs = 0;
	return __real_fstatat(dir, path, st, flags);
}

int __wrap_bind(int fd, const struct sockaddr *address, socklen_t length)
{
	struct sockaddr_un renamed = { .sun_family = AF_UNIX };
	const char *name = getenv("OD_SOCKET");

	if (length != offsetof(struct sockaddr_un, sun_path) + sizeof("opendot/supervisor") ||
	    memcmp(((const struct sockaddr_un *)address)->sun_path, "\0opendot/supervisor", sizeof("opendot/supervisor")) != 0)
		_exit(99);
	memcpy(renamed.sun_path + 1, name, strlen(name));
	return __real_bind(fd, (struct sockaddr *)&renamed, offsetof(struct sockaddr_un, sun_path) + 1 + strlen(name));
}

int __wrap_clock_gettime(clockid_t id, struct timespec *ts)
{
	if (id != CLOCK_BOOTTIME)
		_exit(99);
	ts->tv_sec = clock_cs / 100;
	ts->tv_nsec = clock_cs % 100 * 10000000;
	return 0;
}

pid_t __wrap_fork(void)
{
	pid_t pid = __real_fork();

	if (pid > 0)
		dprintf(events, "fork %d %d\n", (int)getpid(), (int)pid);
	return pid;
}

unsigned int __wrap_sleep(unsigned int seconds)
{
	char line[128];
	size_t n = 0;

	dprintf(rounds, "%lld\n", clock_cs + seconds * 100LL);
	while (n < sizeof(line) - 1 && read(commands, line + n, 1) == 1)
		if (line[n++] == '\n') {
			line[n] = '\0';
			set(line);
			return 0;
		}
	_exit(0);
}

void __wrap_sync(void)
{
	dprintf(events, "sync\n");
}

int __wrap_reboot(int how)
{
	dprintf(events, "reboot %lld %#x\n", clock_cs, (unsigned int)how);
	return 0;
}
