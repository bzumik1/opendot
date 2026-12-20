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
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

enum { LINK_ABSENT, LINK_DOWN, LINK_UP };

static long long clock_cs;
static int link_state, has_address, keepalive_errno, delay_alive_cs, delay_confirm_cs;
static int commands = -1, rounds = -1, events = -1;
static char faults[128];
static struct {
	const char *name;
	int calls;
} counted[] = { { "null", 0 }, { "root", 0 }, { "dup2", 0 }, { "fork", 0 }, { "pipe", 0 }, { "setfl", 0 },
	       { "fdopen", 0 }, { "read", 0 }, { "settimeout", 0 }, { "gettimeout", 0 }, { "nofile", 0 }, { "reboot", 0 } };

int __real_open(const char *path, int flags, ...);
int __real_ioctl(int fd, unsigned long request, ...);
int __real_fstatat(int dir, const char *path, struct stat *st, int flags);
pid_t __real_fork(void);
int __real_dup2(int from, int to);
int __real_pipe(int ends[2]);
int __real_fcntl(int fd, int command, ...);
FILE *__real_fdopen(int fd, const char *mode);
ssize_t __real_read(int fd, void *data, size_t size);
ssize_t __real_write(int fd, const void *data, size_t size);
int __real_bind(int fd, const struct sockaddr *address, socklen_t length);

static int fault(const char *name)
{
	size_t length = strlen(name);
	int calls = 0, nth, error;

	for (size_t i = 0; i < sizeof(counted) / sizeof(counted[0]); i++)
		if (strcmp(counted[i].name, name) == 0)
			calls = ++counted[i].calls;
	if (!calls)
		_exit(99);
	for (const char *f = faults; (f = strstr(f, name)); f += length) {
		if (f[length] == '=' && sscanf(f + length, "=%d", &error) == 1)
			return error;
		if (f[length] == '@' && sscanf(f + length, "@%d=%d", &nth, &error) == 2 && nth == calls)
			return error;
	}
	return 0;
}

static int refused(const char *name)
{
	int error = fault(name);

	if (error)
		errno = error;
	return error != 0;
}

static void set(const char *line)
{
	static rlim_t normal;
	struct rlimit files;

	if (sscanf(line, "%lld %d %d %d %d %d %127s", &clock_cs, &link_state, &has_address, &keepalive_errno,
		   &delay_alive_cs, &delay_confirm_cs, faults) != 7)
		_exit(99);
	for (size_t i = 0; i < sizeof(counted) / sizeof(counted[0]); i++)
		counted[i].calls = 0;
	getrlimit(RLIMIT_NOFILE, &files);
	if (!normal)
		normal = files.rlim_cur;
	files.rlim_cur = fault("nofile") ? 0 : normal;
	setrlimit(RLIMIT_NOFILE, &files);
}

static int inside(const char *name, int flags)
{
	char path[PATH_MAX];

	snprintf(path, sizeof(path), "%s/%s", getenv("OD_BOARD"), name);
	return __real_open(path, flags);
}

__attribute__((constructor)) static void start(void)
{
#ifdef OD_TEST_CHILD_UMASK
	umask(OD_TEST_CHILD_UMASK);
#endif
	set(getenv("OD_START"));
	commands = __real_fcntl(STDIN_FILENO, F_DUPFD_CLOEXEC, 100);
	rounds = __real_fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 100);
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
	if (strcmp(path, "/dev/null") == 0 && refused("null"))
		return -1;
	if (strcmp(path, "/") == 0 && refused("root"))
		return -1;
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
		return refused("settimeout") ? -1 : 0;
	case WDIOC_GETTIMEOUT:
		if (refused("gettimeout"))
			return -1;
		*(int *)arg = 31;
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
	pid_t pid;

	if (refused("fork"))
		return -1;
	pid = __real_fork();
	if (pid > 0)
		dprintf(events, "fork %d %d\n", (int)getpid(), (int)pid);
	return pid;
}

int __wrap_dup2(int from, int to)
{
	return refused("dup2") ? -1 : __real_dup2(from, to);
}

int __wrap_pipe(int ends[2])
{
	return refused("pipe") ? -1 : __real_pipe(ends);
}

int __wrap_fcntl(int fd, int command, ...)
{
	va_list ap;
	long arg;

	va_start(ap, command);
	arg = va_arg(ap, long);
	va_end(ap);
	if (command == F_SETFL && refused("setfl"))
		return -1;
	return __real_fcntl(fd, command, arg);
}

FILE *__wrap_fdopen(int fd, const char *mode)
{
	return refused("fdopen") ? NULL : __real_fdopen(fd, mode);
}

ssize_t __wrap_read(int fd, void *data, size_t size)
{
	return __real_read(fd, data, fault("read") && size > 1 ? 1 : size);
}

ssize_t __wrap_write(int fd, const void *data, size_t size)
{
	struct stat st;
	int full;

	if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || size < 100)
		return __real_write(fd, data, size);
	full = inside("full", O_RDONLY | O_CLOEXEC);
	if (full < 0)
		return __real_write(fd, data, size);
	close(full);
	if (st.st_size == 0)
		return __real_write(fd, data, 100);
	errno = ENOSPC;
	return -1;
}

unsigned int __wrap_sleep(unsigned int seconds)
{
	char line[128];
	size_t n = 0;

	dprintf(rounds, "%lld\n", clock_cs + seconds * 100LL);
	while (n < sizeof(line) - 1 && __real_read(commands, line + n, 1) == 1)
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
	return refused("reboot") ? -1 : 0;
}
