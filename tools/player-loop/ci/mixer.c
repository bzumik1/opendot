#define _GNU_SOURCE
#include <assert.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <sound/asound.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

static const char *names[] = {
	"Digital Volume", "Speaker Volume", "Safe Mode Switch",
	"Ramp Up Switch", "Ramp Down Switch", "O04 I40 Switch", "O05 I41 Switch"
};

static void check_control(int fd, int i, const char *scenario, int create)
{
	struct snd_ctl_elem_info info = { 0 };
	struct snd_ctl_elem_value value = { 0 };
	long expected = (i >= 2 && i <= 4) || i == 6;

	if (i == 6 && !strcmp(scenario, "missing"))
		return;
	info.id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	strcpy((char *)info.id.name, names[i]);
	info.type = i < 2 ? SNDRV_CTL_ELEM_TYPE_INTEGER : SNDRV_CTL_ELEM_TYPE_BOOLEAN;
	info.count = 1;
	info.value.integer.max = i == 0 ? 67 : 1;
	if (i == 0 && !strcmp(scenario, "cap"))
		info.value.integer.max++;
	if (i == 1 && !strcmp(scenario, "type"))
		info.type = SNDRV_CTL_ELEM_TYPE_BOOLEAN;
	if (i == 2 && !strcmp(scenario, "unsafe"))
		expected = 0;
	if (i == 3 && !strcmp(scenario, "inactive"))
		info.access = SNDRV_CTL_ELEM_ACCESS_READWRITE | SNDRV_CTL_ELEM_ACCESS_INACTIVE;
	if (i == 4 && !strcmp(scenario, "stereo"))
		info.count = 2;
	if (i == 5 && !strcmp(scenario, "reverse"))
		expected = 1;
	if (i == 6 && !strcmp(scenario, "reverse"))
		expected = 0;

	if (create) {
		assert(ioctl(fd, SNDRV_CTL_IOCTL_ELEM_ADD, &info) == 0);
		value.id = info.id;
		value.value.integer.value[0] = expected;
		assert(ioctl(fd, SNDRV_CTL_IOCTL_ELEM_WRITE, &value) == 0);
	} else {
		value.id = info.id;
		assert(ioctl(fd, SNDRV_CTL_IOCTL_ELEM_READ, &value) == 0);
		assert(value.value.integer.value[0] == expected);
		if (info.count == 2)
			assert(value.value.integer.value[1] == 0);
		assert(ioctl(fd, SNDRV_CTL_IOCTL_ELEM_REMOVE, &info.id) == 0);
	}
}

static void change_byte(const char *path, off_t offset, unsigned char from, unsigned char to)
{
	unsigned char value;
	int fd = open(path, O_RDWR | O_CLOEXEC);
	assert(fd >= 0);
	assert(pread(fd, &value, 1, offset) == 1 && value == from);
	assert(pwrite(fd, &to, 1, offset) == 1);
	assert(close(fd) == 0);
}

static void exercise(int fd, const char *scenario)
{
	char line[1024], path[128];
	struct termios term;
	int reads = 0, prompt = 0, diagnostic = 0, final = 0, verified = 0;
	int late = !strcmp(scenario, "late");
	int cap = !strcmp(scenario, "dt-cap");
	int mask = !strcmp(scenario, "dt-mask");
	const char *limits = "/lab/proc/device-tree/sound/opendot,control-max";
	const char *registers = "/lab/proc/device-tree/sound/opendot,amp-registers";
	int seen = 0, locked = 0;
	int success = !strcmp(scenario, "ok") || !strcmp(scenario, "reverse");
	int master = posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC);
	assert(master >= 0 && grantpt(master) == 0 && unlockpt(master) == 0);
	assert(ptsname_r(master, path, sizeof(path)) == 0);
	int slave = open(path, O_RDWR | O_NOCTTY | O_CLOEXEC);
	assert(slave >= 0 && tcgetattr(slave, &term) == 0);
	cfmakeraw(&term);
	assert(tcsetattr(slave, TCSANOW, &term) == 0);
	assert(mount(path, "/lab/dev/ttyGS0", NULL, MS_BIND, NULL) == 0);
	for (int i = 0; i < 7; ++i)
		check_control(fd, i, scenario, 1);

	int subscribe = 1;
	assert(ioctl(fd, SNDRV_CTL_IOCTL_SUBSCRIBE_EVENTS, &subscribe) == 0);
	pid_t child = fork();
	assert(child >= 0);
	if (!child) {
		assert(setsid() >= 0 && chroot("/lab") == 0 && chdir("/") == 0);
		execl("/init", "/init", NULL);
		_exit(127);
	}

	FILE *report = fdopen(master, "r");
	assert(report);
	alarm(25);
	assert(write(master, "REP", 3) == 3 && write(master, "ORT\n", 4) == 4);
	for (;;) {
		assert(fgets(line, sizeof(line), report));
		if (!strcmp(line, "RAM audio awaiting READ\n")) {
			assert(!prompt && !reads && locked == 1 && verified == 1);
			prompt = 1;
			if (cap)
				change_byte(limits, 3, 67, 68);
			assert(write(master, "READ\n", 5) == 5);
		} else if (!strcmp(line, "RAM audio final log\n")) {
			assert(prompt && !final);
			final = 1;
		} else if (strstr(line, "OpenDot Safe Mode and ramp switches are read-only")) {
			assert(locked == (final || (cap && prompt)) && verified == locked);
			locked++;
		} else if (strstr(line, "OpenDot limits verified on 2-0038, speaker playback disabled")) {
			verified++;
			assert(verified == 1 + (final || (cap && prompt)) && locked == verified);
		} else if (strstr(line, "max98396 test -EREMOTEIO")) {
			assert(late && final && !seen);
			seen = 1;
		} else if (!strncmp(line, "od-alsactl", 10)) {
			assert(prompt && !diagnostic);
			if (!strcmp(scenario, "missing"))
				assert(strstr(line, "O05 I41 Switch: No such file or directory"));
			else
				assert(strstr(line, "unexpected control profile for "));
			diagnostic = 1;
		} else if (strstr(line, " min=")) {
			assert(prompt && reads < 7);
			assert(!strncmp(line, names[reads], strlen(names[reads])));
			if (reads >= 5) {
				int state = !strcmp(scenario, "reverse") ? reads == 5 : reads == 6;
				assert(strstr(line, state ? "values=1\n" : "values=0\n"));
			}
			reads++;
			if (mask && reads == 1)
				change_byte(registers, 19, 1, 0);
			if (late && reads == 1) {
				int log = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
				assert(log >= 0);
				assert(dprintf(log, "<7>max98396 test -EREMOTEIO\n") > 0);
				close(log);
			}
		} else if (!strncmp(line, "RAM audio ", 10)) {
			assert(prompt && final == !cap && verified == 2);
			assert(!strcmp(line, success ? "RAM audio complete\n" : "RAM audio refused\n"));
			break;
		}
	}
	if (cap) {
		assert(reads == 0);
		change_byte(limits, 3, 68, 67);
	}
	if (mask) {
		assert(reads == 7);
		change_byte(registers, 19, 0, 1);
	}
	assert(!success || reads == 7);
	assert(seen == late);
	assert(diagnostic == (!success && !late && !cap && !mask && strcmp(scenario, "unsafe") != 0));
	assert(kill(-child, SIGKILL) == 0 && waitpid(child, NULL, 0) == child);
	alarm(0);
	struct pollfd events = { .fd = fd, .events = POLLIN };
	assert(poll(&events, 1, 0) == 0);
	subscribe = 0;
	assert(ioctl(fd, SNDRV_CTL_IOCTL_SUBSCRIBE_EVENTS, &subscribe) == 0);
	assert(umount("/lab/dev/ttyGS0") == 0);
	close(slave);
	fclose(report);
	assert(unlink("/lab/dev/ram-audio-fed") == 0);
	assert(unlink("/lab/dev/ram-audio-log") == 0);
	for (int i = 0; i < 7; ++i)
		check_control(fd, i, scenario, 0);
	printf("MIXER %s %s lines=%d unchanged\n", scenario, success ? "accepted" : "refused", reads);
}

int main(void)
{
	struct snd_ctl_card_info card = { 0 };
	const char *cases[] = { "ok", "cap", "type", "unsafe", "inactive", "stereo", "missing", "dt-cap", "dt-mask", "reverse", "late" };
	setbuf(stdout, NULL);
	assert(getppid() == 1);

	int fd = open("/dev/snd/controlC0", O_RDWR | O_CLOEXEC);
	assert(fd >= 0 && ioctl(fd, SNDRV_CTL_IOCTL_CARD_INFO, &card) == 0);
	assert(!strcmp((char *)card.id, "Loopback") && !strcmp((char *)card.driver, "Loopback"));
	for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); ++i)
		exercise(fd, cases[i]);
	close(fd);
	return 0;
}
