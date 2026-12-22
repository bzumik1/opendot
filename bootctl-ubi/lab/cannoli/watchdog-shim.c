#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/reboot.h>
#include <linux/watchdog.h>
#include <net/if.h>
#include <netinet/in.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/reboot.h>
#include <sys/syscall.h>
#include <unistd.h>

static int feed = -1;

static void expire(void)
{
	int fd = open("/dev/kmsg", O_WRONLY);

	if (fd >= 0)
		dprintf(fd, "<0>opendot-lab: watchdog expired\n");
	sync();
	syscall(SYS_reboot, LINUX_REBOOT_MAGIC1, LINUX_REBOOT_MAGIC2,
		LINUX_REBOOT_CMD_RESTART2, "watchdog");
	_exit(1);
}

static void helper(int rd)
{
	int seconds = 30;
	unsigned char msg[8];
	struct pollfd p = { .fd = rd, .events = POLLIN };

	signal(SIGTERM, SIG_IGN);
	signal(SIGHUP, SIG_IGN);
	signal(SIGINT, SIG_IGN);
	setsid();
	for (;;) {
		if (poll(&p, 1, seconds * 1000) == 0)
			expire();
		ssize_t n = read(rd, msg, sizeof(msg));

		if (n == 0)
			expire();
		if (n == 5 && msg[0] == 't')
			memcpy(&seconds, msg + 1, 4);
	}
}

int lab_open(const char *path, int flags, ...)
{
	int fds[2];
	pid_t pid;

	if (strcmp(path, "/dev/watchdog") != 0) {
		va_list ap;
		int mode;

		va_start(ap, flags);
		mode = va_arg(ap, int);
		va_end(ap);
		return open(path, flags, mode);
	}
	if (pipe2(fds, O_CLOEXEC) < 0)
		return -1;
	pid = fork();
	if (pid < 0)
		return -1;
	if (pid == 0) {
		close(fds[1]);
		for (int fd = 3; fd < 64; fd++)
			if (fd != fds[0])
				close(fd);
		helper(fds[0]);
	}
	close(fds[0]);
	feed = fds[1];
	return feed;
}

int lab_ioctl(int fd, unsigned long request, ...)
{
	va_list ap;
	void *arg;

	va_start(ap, request);
	arg = va_arg(ap, void *);
	va_end(ap);
	if (fd == feed && feed >= 0) {
		unsigned char msg[5] = { 'k' };

		if (request == WDIOC_SETTIMEOUT) {
			msg[0] = 't';
			memcpy(msg + 1, arg, 4);
			return write(feed, msg, 5) == 5 ? 0 : -1;
		}
		if (request == WDIOC_KEEPALIVE)
			return write(feed, msg, 1) == 1 ? 0 : -1;
		return -1;
	}
	if ((request == SIOCGIFFLAGS || request == SIOCGIFADDR) && arg) {
		struct ifreq *ifr = arg;

		if (strcmp(ifr->ifr_name, "wlan0") == 0) {
			if (request == SIOCGIFFLAGS) {
				ifr->ifr_flags = IFF_UP | IFF_RUNNING;
			} else {
				struct sockaddr_in *sin = (struct sockaddr_in *)&ifr->ifr_addr;

				memset(sin, 0, sizeof(*sin));
				sin->sin_family = AF_INET;
				sin->sin_addr.s_addr = htonl(0x7f000001);
			}
			return 0;
		}
	}
	return ioctl(fd, request, arg);
}
