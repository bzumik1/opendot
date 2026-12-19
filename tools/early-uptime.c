// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void put(const char *path, const char *text)
{
	FILE *f = fopen(path, "w");

	if (!f || fputs(text, f) < 0 || fclose(f) != 0) {
		perror(path);
		exit(125);
	}
}

int main(int argc, char **argv)
{
	char text[64];
	struct timespec now;
	uid_t uid = geteuid();
	gid_t gid = getegid();
	int status;
	pid_t pid;

	if (argc < 3) {
		fprintf(stderr, "usage: early-uptime SECONDS PROGRAM [ARG...]\n");
		return 125;
	}
	if (unshare(CLONE_NEWTIME | (uid ? CLONE_NEWUSER : 0)) != 0) {
		perror("unshare");
		return 125;
	}
	if (uid) {
		put("/proc/self/setgroups", "deny");
		snprintf(text, sizeof(text), "0 %u 1\n", (unsigned int)uid);
		put("/proc/self/uid_map", text);
		snprintf(text, sizeof(text), "0 %u 1\n", (unsigned int)gid);
		put("/proc/self/gid_map", text);
	}
	clock_gettime(CLOCK_BOOTTIME, &now);
	snprintf(text, sizeof(text), "boottime %lld 0\n", atoll(argv[1]) - (long long)now.tv_sec);
	put("/proc/self/timens_offsets", text);
	pid = fork();
	if (pid == 0) {
		execvp(argv[2], argv + 2);
		perror(argv[2]);
		_exit(125);
	}
	if (pid < 0 || waitpid(pid, &status, 0) != pid)
		return 125;
	return WIFEXITED(status) ? WEXITSTATUS(status) : 125;
}
