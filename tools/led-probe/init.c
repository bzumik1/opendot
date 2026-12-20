#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <unistd.h>

static const char *device = "sysfs";
static unsigned int test;

static void halt(void)
{
	reboot(RB_POWER_OFF);
	for (;;)
		pause();
}

static void check(int ok, const char *step)
{
	if (!ok) {
		dprintf(1, "LED-FAIL %s case=%u %s\n", device, test, step);
		halt();
	}
}

static void expect(const char *file, const char *expected)
{
	char buf[64];
	int fd = open(file, O_RDONLY);
	check(fd >= 0, file);
	ssize_t n = read(fd, buf, sizeof(buf));
	check(n == (ssize_t)strlen(expected) && !memcmp(buf, expected, n), file);
	check(!close(fd), file);
}

static void run(const char *path, unsigned int max)
{
	const char embedded[] = "1 2 3\0junk";
	char full[32], over[32], counter[32];
	const char *current = "0 0 0\n";
	unsigned int calls = 0;

	device = path;
	test = 0;
	check(!chdir(path), "chdir");
	snprintf(full, sizeof(full), "%u %u %u\n", max, max, max);
	snprintf(over, sizeof(over), "1 2 %u", max + 1);
	expect("calls", "0\n");
	expect("multi_intensity", current);

	struct sample {
		const char *input;
		const char *result;
	} samples[] = {
		{ "0 0 0", "0 0 0\n" },
		{ full, full },
		{ over, NULL },
		{ "1\t2   3", "1 2 3\n" },
		{ "+1 +2 +3", "1 2 3\n" },
		{ "0x10 010 0", "16 8 0\n" },
		{ "1 2 3 4", NULL },
		{ "1 2", NULL },
		{ "1 2 3x", NULL },
		{ "-1 0 0", NULL },
		{ " \t\n", NULL },
		{ "0 + 1", NULL },
		{ "1 2 4294967296", NULL },
		{ "99999999999999999999 0 0", NULL },
		{ "1 2 08", NULL },
		{ embedded, NULL },
	};
	for (unsigned int i = 0; i < sizeof(samples) / sizeof(samples[0]); i++) {
		test = i + 1;
		const char *input = samples[i].input;
		const char *result = samples[i].result;
		size_t len = input == embedded ? sizeof(embedded) - 1 : strlen(input);
		int fd = open("multi_intensity", O_WRONLY);
		check(fd >= 0, "open");
		ssize_t n = write(fd, input, len);
		if (result) {
			check(n == (ssize_t)len, "accept");
			current = result;
			calls++;
		} else {
			check(n == -1 && (errno == EINVAL || errno == ERANGE), "refuse");
		}
		check(!close(fd), "close");
		snprintf(counter, sizeof(counter), "%u\n", calls);
		expect("calls", counter);
		expect("multi_intensity", current);
	}
}

int main(void)
{
	if (getpid() != 1)
		return 1;
	check(!mount("sysfs", "/sys", "sysfs", 0, NULL), "mount");
	run("/sys/class/leds/probe255", 255);
	run("/sys/class/leds/probe31", 31);
	dprintf(1, "LED-PASS max=255,31\n");
	halt();
	return 0;
}
