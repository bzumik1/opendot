// SPDX-License-Identifier: GPL-2.0
#include <fcntl.h>
#include <mtd/ubi-user.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define BYTES 65536

static unsigned char want[BYTES], got[BYTES];

static int all(int fd, unsigned char *b, int out)
{
	ssize_t n, done = 0;

	while (done < BYTES) {
		n = out ? write(fd, b + done, BYTES - done) : read(fd, b + done, BYTES - done);
		if (n <= 0)
			return -1;
		done += n;
	}
	return 0;
}

int main(int argc, char **argv)
{
	struct ubi_leb_change_req req;
	int in, node;

	if (argc != 3)
		return 2;
	in = open(argv[2], O_RDONLY);
	if (in < 0 || all(in, want, 0))
		return 2;
	node = open(argv[1], O_RDWR);
	memset(&req, 0, sizeof(req));
	req.bytes = BYTES;
	req.dtype = 3;
	if (node < 0 || ioctl(node, UBI_IOCEBCH, &req) || all(node, want, 1)) {
		puts("refused");
		return 0;
	}
	close(node);
	node = open(argv[1], O_RDONLY);
	if (node < 0 || all(node, got, 0) || memcmp(want, got, BYTES))
		puts("differs");
	else
		puts("written");
	return 0;
}
