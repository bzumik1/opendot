// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/reboot.h>
#include <mtd/ubi-user.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#define LEB_BYTES 258048
#define WORDS 24
#define ACTIONS 8
#define NVOL 17

struct action {
	int fired;
	long ms;
	const char *match;
	int argc;
	char *argv[WORDS];
};

static struct action actions[ACTIONS];
static int nactions;
static int held[8];
static int nheld;
static pid_t named;
static unsigned char leb[LEB_BYTES];
static const char *const sysattr[] = { "mtd_num", "ro_mode", "volumes_count" };
static const char *const volattr[] = { "name", "reserved_ebs", "usable_eb_size", "upd_marker", "corrupted" };

static void emit(const char *fmt, ...)
{
	char line[1200];
	va_list ap;
	int n;

	va_start(ap, fmt);
	n = vsnprintf(line, sizeof(line) - 1, fmt, ap);
	va_end(ap);
	if (n > (int)sizeof(line) - 2)
		n = sizeof(line) - 2;
	line[n++] = '\n';
	if (write(1, line, (size_t)n) != n)
		_exit(90);
	tcdrain(1);
}

static void must(int ok, const char *what)
{
	if (!ok)
		emit("@@ E %s: %s", what, strerror(errno));
}

static long now_ms(void)
{
	struct timespec t;

	clock_gettime(CLOCK_MONOTONIC, &t);
	return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static int split(char *text, char **argv)
{
	int argc = 0;
	char *word = strtok(text, " ");

	while (word && argc < WORDS - 1) {
		argv[argc++] = word;
		word = strtok(NULL, " ");
	}
	argv[argc] = NULL;
	return argc;
}

static void control(int argc, char **argv)
{
	char text[256];
	int i, n = 0, fd;

	for (i = 0; i < argc; i++)
		n += snprintf(text + n, sizeof(text) - (size_t)n, "%s%s", i ? " " : "", argv[i]);
	fd = open("/proc/synthnand", O_WRONLY);
	must(fd >= 0 && write(fd, text, (size_t)n) == n, text);
	close(fd);
}

static int volume(const char *id, int flags)
{
	char path[64];

	snprintf(path, sizeof(path), "/dev/ubi0_%s", id);
	return open(path, flags);
}

static void change(const char *id, const char *lnum, const char *file)
{
	struct ubi_leb_change_req req;
	int fd = volume(id, O_RDWR), in;
	ssize_t len = 4096;

	memset(leb, 0xa5, sizeof(leb));
	if (file) {
		in = open(file, O_RDONLY);
		len = read(in, leb, sizeof(leb));
		must(len > 0, file);
		close(in);
	}
	memset(&req, 0, sizeof(req));
	req.lnum = atoi(lnum);
	req.bytes = (int32_t)len;
	req.dtype = 3;
	must(fd >= 0 && !ioctl(fd, UBI_IOCEBCH, &req) && write(fd, leb, (size_t)len) == len, "leb change");
	close(fd);
}

static int signal_number(const char *name)
{
	if (!strcmp(name, "INT"))
		return SIGINT;
	if (!strcmp(name, "HUP"))
		return SIGHUP;
	if (!strcmp(name, "TERM"))
		return SIGTERM;
	if (!strcmp(name, "STOP"))
		return SIGSTOP;
	return SIGCONT;
}

static void act(struct action *a, const char *tag, pid_t child)
{
	a->fired = 1;
	emit("@@ H %s %s %s", tag, a->argv[0], a->argc > 1 ? a->argv[1] : "");
	if (!strcmp(a->argv[0], "kill"))
		must(!kill(child, signal_number(a->argv[1])), "kill");
	else if (!strcmp(a->argv[0], "proc"))
		control(a->argc - 1, a->argv + 1);
	else if (!strcmp(a->argv[0], "ebch"))
		change(a->argv[1], a->argv[2], a->argc > 3 ? a->argv[3] : NULL);
}

static void run(const char *tag, char **argv)
{
	char line[1100], chunk[512];
	int out[2], used = 0, status = 0, i;
	long start = now_ms();
	pid_t child;

	must(!pipe(out), "pipe");
	child = fork();
	if (!child) {
		dup2(out[1], 1);
		dup2(out[1], 2);
		close(out[0]);
		close(out[1]);
		execv("/nand-check", argv);
		_exit(91);
	}
	close(out[1]);
	for (;;) {
		struct pollfd p = { out[0], POLLIN, 0 };
		long wait = -1, gone = now_ms() - start;
		ssize_t n;

		for (i = 0; i < nactions; i++) {
			struct action *a = &actions[i];

			if (a->fired || a->match)
				continue;
			if (gone >= a->ms)
				act(a, tag, child);
			else if (wait < 0 || a->ms - gone < wait)
				wait = a->ms - gone;
		}
		if (poll(&p, 1, (int)wait) <= 0)
			continue;
		n = read(out[0], chunk, sizeof(chunk));
		if (n <= 0)
			break;
		for (i = 0; i < n; i++) {
			int j;

			if (chunk[i] != '\n') {
				if (used < (int)sizeof(line) - 1)
					line[used++] = chunk[i];
				continue;
			}
			line[used] = '\0';
			used = 0;
			emit("@@ O %s %s", tag, line);
			for (j = 0; j < nactions; j++)
				if (!actions[j].fired && actions[j].match && strstr(line, actions[j].match))
					act(&actions[j], tag, child);
		}
	}
	close(out[0]);
	waitpid(child, &status, 0);
	emit("@@ X %s %d %ld", tag, WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status), now_ms() - start);
	nactions = 0;
}

static void show(const char *kind, const char *tag, const char *path)
{
	FILE *f = fopen(path, "r");
	char line[200];

	if (!f)
		return;
	while (fgets(line, sizeof(line), f)) {
		line[strcspn(line, "\n")] = '\0';
		emit("@@ %s %s %s", kind, tag, line);
	}
	fclose(f);
}

static void kernel_log(void)
{
	static const char *const marks[] = { "ubi", "UBI", "BUG", "WARNING", "Oops", "Call trace", "panic" };
	char record[1100];
	int fd = open("/dev/kmsg", O_RDONLY | O_NONBLOCK);
	ssize_t n;
	size_t i;

	while ((n = read(fd, record, sizeof(record) - 1)) != 0) {
		char *text;

		if (n < 0) {
			if (errno == EPIPE)
				continue;
			break;
		}
		record[n] = '\0';
		text = strchr(record, ';');
		if (!text)
			continue;
		text[strcspn(text, "\n")] = '\0';
		for (i = 0; i < sizeof(marks) / sizeof(marks[0]); i++)
			if (strstr(text, marks[i])) {
				emit("@@ K %s", text + 1);
				break;
			}
	}
	close(fd);
}

static const char *override(int argc, char **argv, const char *key)
{
	size_t n = strlen(key);
	int i;

	for (i = 0; i < argc; i++)
		if (!strncmp(argv[i], key, n) && argv[i][n] == '=')
			return argv[i] + n + 1;
	return NULL;
}

static void put_text(const char *path, const char *text)
{
	int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0444);

	must(fd >= 0 && write(fd, text, strlen(text)) == (ssize_t)strlen(text) && write(fd, "\n", 1) == 1, path);
	close(fd);
}

static void fake_dir(int argc, char **argv, const char *name, const char *real, const char *const *attr, int nattr)
{
	char path[600], target[PATH_MAX + 64], key[96];
	const char *value;
	int i;

	snprintf(path, sizeof(path), "/sys/class/ubi/%s", name);
	must(!mkdir(path, 0755), path);
	for (i = 0; i < nattr; i++) {
		snprintf(path, sizeof(path), "/sys/class/ubi/%s/%s", name, attr[i]);
		snprintf(target, sizeof(target), "%s/%s", real, attr[i]);
		snprintf(key, sizeof(key), "%s/%s", name, attr[i]);
		value = override(argc, argv, key);
		if (value)
			put_text(path, value);
		else
			must(!symlink(target, path), path);
	}
}

static void fake(int argc, char **argv)
{
	static char real[NVOL + 1][PATH_MAX];
	char name[32], path[96];
	char *guard = argv[0], *p;
	int i;

	for (i = 0; i <= NVOL; i++) {
		snprintf(name, sizeof(name), i < NVOL ? "ubi0_%d" : "ubi0", i);
		snprintf(path, sizeof(path), "/sys/class/ubi/%s", name);
		real[i][0] = '\0';
		must(realpath(path, real[i]) != NULL, path);
	}
	must(!mount("none", "/sys/class/ubi", "tmpfs", 0, NULL), "mount fake");
	fake_dir(argc - 1, argv + 1, "ubi0", real[NVOL], sysattr, 3);
	for (i = 0; i < NVOL; i++) {
		snprintf(name, sizeof(name), "ubi0_%d", i);
		fake_dir(argc - 1, argv + 1, name, real[i], volattr, 5);
	}
	if (strcmp(guard, "-")) {
		for (p = guard; *p; p++)
			if (*p == '+')
				*p = ' ';
		put_text("/sys/class/ubi/opendot_guard", guard);
	}
}

static void checksum(const char *tag, const char *path)
{
	static uint32_t table[256];
	uint32_t c = 0xffffffffu, v;
	int fd = open(path, O_RDONLY), k, i;
	unsigned long long total = 0;
	ssize_t n;

	for (i = 0; i < 256; i++) {
		v = (uint32_t)i;
		for (k = 0; k < 8; k++)
			v = v & 1 ? (v >> 1) ^ 0xedb88320u : v >> 1;
		table[i] = v;
	}
	while ((n = read(fd, leb, sizeof(leb))) > 0) {
		for (i = 0; i < n; i++)
			c = table[(c ^ leb[i]) & 0xff] ^ (c >> 8);
		total += (unsigned long long)n;
	}
	must(n == 0, path);
	close(fd);
	emit("@@ C %s %llu %08x", tag, total, c ^ 0xffffffffu);
}

static void peek(const char *tag, const char *path, const char *at)
{
	unsigned char data[64];
	char hex[2 * sizeof(data) + 1];
	int fd = open(path, O_RDONLY), i;

	must(pread(fd, data, sizeof(data), atol(at)) == (ssize_t)sizeof(data), path);
	close(fd);
	for (i = 0; i < (int)sizeof(data); i++)
		snprintf(hex + 2 * i, 3, "%02x", data[i]);
	emit("@@ P %s %s", tag, hex);
}

static void attach(void)
{
	struct ubi_attach_req req;
	int fd = open("/dev/ubi_ctrl", O_RDONLY);

	memset(&req, 0, sizeof(req));
	req.ubi_num = 0;
	req.mtd_num = 7;
	must(fd >= 0 && !ioctl(fd, UBI_IOCATT, &req), "attach");
	close(fd);
}

static void command(int argc, char **argv)
{
	const char *cmd = argv[0];
	int fd;

	if (!strcmp(cmd, "attach")) {
		attach();
	} else if (!strcmp(cmd, "nc")) {
		const char *tag = argv[1];

		argv[1] = (char *)"nand-check";
		run(tag, argv + 1);
	} else if (!strcmp(cmd, "hook") || !strcmp(cmd, "alarm")) {
		struct action *a = &actions[nactions++];
		int i;
		char *p;

		memset(a, 0, sizeof(*a));
		if (cmd[0] == 'h') {
			for (p = argv[1]; *p; p++)
				if (*p == '+')
					*p = ' ';
			a->match = argv[1];
		} else {
			a->ms = atol(argv[1]);
		}
		for (i = 2; i < argc; i++)
			a->argv[a->argc++] = argv[i];
	} else if (!strcmp(cmd, "proc")) {
		control(argc - 1, argv + 1);
	} else if (!strcmp(cmd, "state")) {
		show("S", argv[1], "/proc/synthnand");
	} else if (!strcmp(cmd, "ebch")) {
		change(argv[1], argv[2], argc > 3 ? argv[3] : NULL);
	} else if (!strcmp(cmd, "unmap")) {
		int32_t lnum, last = atoi(argv[argc > 3 ? 3 : 2]);

		fd = volume(argv[1], O_RDWR);
		for (lnum = atoi(argv[2]); lnum <= last; lnum++)
			must(fd >= 0 && !ioctl(fd, UBI_IOCEBUNMAP, &lnum), "unmap");
		close(fd);
	} else if (!strcmp(cmd, "hold") || !strcmp(cmd, "holdro")) {
		held[nheld] = volume(argv[1], cmd[4] ? O_RDONLY : O_RDWR);
		must(held[nheld] >= 0, "hold");
		nheld++;
	} else if (!strcmp(cmd, "drop")) {
		while (nheld)
			close(held[--nheld]);
	} else if (!strcmp(cmd, "comm")) {
		named = fork();
		if (!named) {
			prctl(PR_SET_NAME, argv[1], 0, 0, 0);
			for (;;)
				pause();
		}
		usleep(200000);
	} else if (!strcmp(cmd, "uncomm")) {
		kill(named, SIGKILL);
		waitpid(named, NULL, 0);
	} else if (!strcmp(cmd, "fake")) {
		fake(argc - 1, argv + 1);
	} else if (!strcmp(cmd, "unfake")) {
		must(!umount("/sys/class/ubi"), "unfake");
	} else if (!strcmp(cmd, "sleep")) {
		usleep((useconds_t)atoi(argv[1]) * 1000);
	} else if (!strcmp(cmd, "crc")) {
		checksum(argv[1], argv[2]);
	} else if (!strcmp(cmd, "peek")) {
		peek(argv[1], argv[2], argv[3]);
	} else {
		emit("@@ E unknown step %s", cmd);
	}
}

int main(void)
{
	static char steps[16384];
	char *line, *next, *argv[WORDS];
	ssize_t n;
	int fd;

	mount("proc", "/proc", "proc", 0, NULL);
	mount("sysfs", "/sys", "sysfs", 0, NULL);
	mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
	signal(SIGTTOU, SIG_IGN);
	fd = open("/steps", O_RDONLY);
	n = read(fd, steps, sizeof(steps) - 1);
	must(n > 0, "steps");
	close(fd);
	emit("@@ BEGIN");
	for (line = steps; line && *line; line = next) {
		int argc;

		next = strchr(line, '\n');
		if (next)
			*next++ = '\0';
		argc = split(line, argv);
		if (argc)
			command(argc, argv);
	}
	kernel_log();
	emit("@@ END");
	sync();
	reboot(LINUX_REBOOT_CMD_POWER_OFF);
	return 0;
}
