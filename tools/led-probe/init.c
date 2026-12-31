#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/wait.h>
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
	check(access("opendot_sync", F_OK) == -1 && errno == ENOENT, "unexpected sync");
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

static void store(const char *file, const char *input, size_t len, int error)
{
	test++;
	int fd = open(file, O_WRONLY);
	check(fd >= 0, file);
	ssize_t n = write(fd, input, len);
	check(error ? n == -1 && errno == error : n == (ssize_t)len, file);
	check(!close(fd), file);
}

static void transfers(void)
{
	const char *rgb = "multi_intensity";
	const char *level = "brightness";
	const char hidden[] = "1\0junk";
	struct step {
		const char *file;
		const char *input;
		int error;
	} steps[] = {
		{ rgb, "7 14 21\n", EREMOTEIO },
		{ level, "19\n", EIO },
		{ rgb, "0 0 0\n", EREMOTEIO },
		{ level, "0\n", EIO },
	};

	test = 0;
	device = "/sys/class/leds/suspended";
	check(!chdir(device), "chdir");
	expect("opendot_sync", "1\n");
	store(rgb, "1 2 3", 5, EBUSY);
	store(level, "1", 1, EBUSY);
	expect(rgb, "0 0 0\n");
	expect(level, "0\n");
	expect("calls", "0\n");

	device = "/sys/class/leds/sync";
	check(!chdir(device), "chdir");
	expect("opendot_sync", "1\n");
	store(level, "256", 3, ERANGE);
	store(level, hidden, sizeof(hidden) - 1, EINVAL);
	store(rgb, "1 2 256", 7, ERANGE);
	expect("calls", "0\n");
	for (unsigned int i = 0; i < sizeof(steps) / sizeof(steps[0]); i++) {
		struct step *s = &steps[i];
		for (unsigned int attempt = 0; attempt < 2; attempt++) {
			char count[16];
			store(s->file, s->input, strlen(s->input), attempt ? 0 : s->error);
			snprintf(count, sizeof(count), "%u\n", 2 * i + attempt + 1);
			expect("calls", count);
			expect(s->file, s->input);
		}
	}
	for (unsigned int width = 3; width <= 4; width++) {
		device = width == 3 ? "/sys/class/leds/issi" : "/sys/class/leds/ti";
		test = 0;
		check(!chdir(device), "chdir");
		expect("opendot_sync", "1\n");
		for (unsigned int i = 0; i < sizeof(steps) / sizeof(steps[0]); i++) {
			struct step *s = &steps[i];
			for (unsigned int fault = 0; fault < width; fault++)
				store(s->file, s->input, strlen(s->input), EREMOTEIO);
			store(s->file, s->input, strlen(s->input), 0);
		}
		if (width == 3) {
			char buf[16];
			int fd = open(level, O_RDONLY);
			check(fd >= 0, "open level");
			check(read(fd, buf, sizeof(buf)) == -1 && errno == EREMOTEIO, "read error");
			check(!close(fd), "close");
		}
		expect(level, "0\n");
	}
	dprintf(1, "LED-SYNC errors=4 retries=4 refused=5\n");
}

static void run_probe(const char *path)
{
	int status;
	pid_t child = fork();

	check(child >= 0, "fork");
	if (!child) {
		execl(path, path, NULL);
		_exit(127);
	}
	check(waitpid(child, &status, 0) == child, "wait");
	check(WIFEXITED(status) && !WEXITSTATUS(status), path);
}

int main(void)
{
	if (getpid() != 1)
		return 1;
	check(!mount("sysfs", "/sys", "sysfs", 0, NULL), "mount");
	run("/sys/class/leds/probe255", 255);
	run("/sys/class/leds/probe31", 31);
	transfers();
	device = "evdev";
	check(!mount("devtmpfs", "/dev", "devtmpfs", 0, NULL), "mount");
	check(!mount("proc", "/proc", "proc", 0, NULL), "mount");
	run_probe("/keys");
	device = "ring";
	test = 0;
	run_probe("/ring");
	device = "tsl2540";
	run_probe("/registers");
	device = "mt8519";
	run_probe("/thermal");
	dprintf(1, "LED-PASS max=255,31\n");
	halt();
	return 0;
}
