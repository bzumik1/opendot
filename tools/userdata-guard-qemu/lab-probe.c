// SPDX-License-Identifier: GPL-2.0
#include <arpa/inet.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

int main(void)
{
	struct sockaddr_in to = { .sin_family = AF_INET, .sin_port = htons(22) };
	struct timeval wait = { .tv_sec = 10 };
	char line[64];
	ssize_t n;
	int fd, tries;

	inet_pton(AF_INET, "127.0.0.1", &to.sin_addr);
	for (tries = 0; tries < 30; tries++) {
		fd = socket(AF_INET, SOCK_STREAM, 0);
		if (fd < 0)
			return 2;
		setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &wait, sizeof(wait));
		if (!connect(fd, (struct sockaddr *)&to, sizeof(to))) {
			n = read(fd, line, sizeof(line) - 1);
			if (n > 0) {
				line[n] = 0;
				line[strcspn(line, "_\r\n")] = 0;
				puts(line);
				return 0;
			}
		}
		close(fd);
		sleep(1);
	}
	puts("no answer");
	return 1;
}
