#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/types.h>
#include <unistd.h>

#define FAKE_FD 77
#define QUEUE_MAX 128
#define RECORD_CAP 8300

#define T_DEV "mt8519-afe-pcm 10610000.audio-controller: "
#define T_DICT " SUBSYSTEM=platform\n DEVICE=+platform:10610000.audio-controller\n"

static int fake_open(const char *path, int flags);
static int fake_fstat(int fd, struct stat *st);
static off_t fake_seek_end(int fd);
static ssize_t fake_read(int fd, void *buf, size_t len);
static int fake_close(int fd);

#define UL9_KMSG_OPEN(path, flags) fake_open(path, flags)
#define UL9_KMSG_FSTAT(fd, st) fake_fstat(fd, st)
#define UL9_KMSG_SEEK_END(fd) fake_seek_end(fd)
#define UL9_KMSG_READ(fd, buf, len) fake_read(fd, buf, len)
#define UL9_KMSG_CLOSE(fd) fake_close(fd)

#pragma GCC poison open openat lseek fstat read close

#include "ul9-kmsg.h"

static const char *const event[4] = {
	T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0 ",
	T_DEV "mt8519_afe_fe_trigger 10 cmd 1",
	T_DEV "mt8519_afe_fe_trigger 10 cmd 0",
	T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 1"
};

static struct {
	struct {
		char data[RECORD_CAP];
		ssize_t len;
		int err;
	} queue[QUEUE_MAX];
	unsigned int head;
	unsigned int tail;
	unsigned int open_calls;
	unsigned int opens;
	unsigned int closes;
	unsigned int seeks;
	unsigned int reads;
	int flags;
	char path[32];
	int open_err;
	int fstat_err;
	int seek_err;
	mode_t mode;
	dev_t rdev;
	int misuse;
} fake;

static struct ul9_kmsg k;
static const char *name;
static unsigned int cases;
static unsigned int failures;

static int fake_open(const char *path, int flags)
{
	fake.open_calls++;
	snprintf(fake.path, sizeof fake.path, "%s", path);
	fake.flags = flags;
	if (fake.open_err) {
		errno = fake.open_err;
		return -1;
	}
	fake.opens++;
	return FAKE_FD;
}

static int fake_fstat(int fd, struct stat *st)
{
	if (fd != FAKE_FD)
		fake.misuse = 1;
	if (fake.fstat_err) {
		errno = fake.fstat_err;
		return -1;
	}
	memset(st, 0, sizeof *st);
	st->st_mode = fake.mode;
	st->st_rdev = fake.rdev;
	return 0;
}

static off_t fake_seek_end(int fd)
{
	if (fd != FAKE_FD || fake.reads)
		fake.misuse = 1;
	fake.seeks++;
	if (fake.seek_err) {
		errno = fake.seek_err;
		return -1;
	}
	return 0;
}

static ssize_t fake_read(int fd, void *buf, size_t len)
{
	if (fd != FAKE_FD || fake.seeks != 1 || len < UL9_KMSG_RECORD_MAX)
		fake.misuse = 1;
	fake.reads++;
	if (fake.head == fake.tail) {
		errno = EAGAIN;
		return -1;
	}
	if (fake.queue[fake.head].err) {
		errno = fake.queue[fake.head++].err;
		return -1;
	}
	if ((size_t)fake.queue[fake.head].len > len) {
		fake.head++;
		errno = EINVAL;
		return -1;
	}
	memcpy(buf, fake.queue[fake.head].data, (size_t)fake.queue[fake.head].len);
	return fake.queue[fake.head++].len;
}

static int fake_close(int fd)
{
	if (fd != FAKE_FD)
		fake.misuse = 1;
	fake.closes++;
	return 0;
}

static void check(int ok, const char *what)
{
	if (!ok) {
		failures++;
		fprintf(stderr, "FAIL %s: %s\n", name, what);
	}
}

static void expect(int got, int want, const char *what)
{
	if (got != want) {
		failures++;
		fprintf(stderr, "FAIL %s: %s: got \"%s\" want \"%s\"\n", name, what,
			ul9_kmsg_reason(got), ul9_kmsg_reason(want));
	}
}

static void push_bytes(const char *data, size_t len)
{
	if (fake.tail >= QUEUE_MAX || len >= RECORD_CAP) {
		fprintf(stderr, "test queue overflow\n");
		exit(2);
	}
	memcpy(fake.queue[fake.tail].data, data, len);
	fake.queue[fake.tail++].len = (ssize_t)len;
}

static void push_error(int err)
{
	if (fake.tail >= QUEUE_MAX) {
		fprintf(stderr, "test queue overflow\n");
		exit(2);
	}
	fake.queue[fake.tail++].err = err;
}

static void push_full(unsigned int pri, unsigned long long seq, char flag, const char *text, const char *dict)
{
	char line[512];
	int len = snprintf(line, sizeof line, "%u,%llu,%llu,%c;%s\n%s", pri, seq, seq * 1000 + 7, flag, text, dict);

	push_bytes(line, (size_t)len);
}

static void push_record(unsigned int pri, unsigned long long seq, const char *text, const char *dict)
{
	push_full(pri, seq, '-', text, dict);
}

static void push_event(unsigned int index, unsigned long long seq)
{
	push_record(6, seq, event[index], T_DICT);
}

static int quiet(void)
{
	return ul9_kmsg_drain(&k, UL9_KMSG_QUIET);
}

static int trial(void)
{
	return ul9_kmsg_drain(&k, UL9_KMSG_TRIAL);
}

static void begin(const char *label)
{
	memset(&fake, 0, sizeof fake);
	fake.mode = S_IFCHR;
	fake.rdev = makedev(1, 11);
	ul9_kmsg_init(&k);
	name = label;
	cases++;
}

static void start(const char *label)
{
	begin(label);
	expect(ul9_kmsg_open(&k), UL9_KMSG_OK, "open");
}

static void finish(void)
{
	ul9_kmsg_close(&k);
	check(fake.opens == fake.closes, "descriptor left open");
	check(fake.seeks <= 1, "more than one seek");
	check(fake.open_calls <= 1, "more than one open call");
	check(!fake.misuse, "fake misused");
	check(ul9_kmsg_fd(&k) == -1, "fd after close");
}

static void test_open(void)
{
	begin("open");
	expect(ul9_kmsg_open(&k), UL9_KMSG_OK, "open");
	check(fake.open_calls == 1 && fake.opens == 1, "one open");
	check(strcmp(fake.path, "/dev/kmsg") == 0, "path");
	check(fake.flags == (O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW), "flags");
	check(fake.seeks == 1 && fake.reads == 0, "seek once, no read");
	check(ul9_kmsg_fd(&k) == FAKE_FD, "fd");
	expect(ul9_kmsg_open(&k), UL9_KMSG_IO, "second open");
	check(fake.open_calls == 1, "no second open call");
	finish();
}

static void rejected(const char *label)
{
	expect(ul9_kmsg_open(&k), UL9_KMSG_IO, label);
	check(ul9_kmsg_fd(&k) == -1, "fd kept");
	check(fake.opens == fake.closes, "descriptor leaked");
	expect(ul9_kmsg_open(&k), UL9_KMSG_IO, "reopen after fault");
	check(fake.open_calls == 1, "reopened");
	expect(quiet(), UL9_KMSG_IO, "drain after rejection");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_IO, "verify after rejection");
	check(fake.reads == 0, "read after rejection");
	finish();
}

static void test_open_rejections(void)
{
	static const struct {
		const char *label;
		mode_t mode;
		unsigned int major;
		unsigned int minor;
	} devices[] = {
		{ "regular file", S_IFREG, 0, 0 },
		{ "directory", S_IFDIR, 0, 0 },
		{ "fifo", S_IFIFO, 0, 0 },
		{ "socket", S_IFSOCK, 0, 0 },
		{ "symlink", S_IFLNK, 1, 11 },
		{ "block 1:11", S_IFBLK, 1, 11 },
		{ "null 1:3", S_IFCHR, 1, 3 },
		{ "kmem 1:12", S_IFCHR, 1, 12 },
		{ "2:11", S_IFCHR, 2, 11 },
		{ "0:0", S_IFCHR, 0, 0 },
		{ "11:1", S_IFCHR, 11, 1 }
	};
	static const int errors[] = { ENOENT, EACCES, EPERM, ELOOP, ENXIO, EMFILE };
	size_t i;

	for (i = 0; i < sizeof devices / sizeof *devices; i++) {
		begin(devices[i].label);
		fake.mode = devices[i].mode;
		fake.rdev = makedev(devices[i].major, devices[i].minor);
		rejected(devices[i].label);
	}
	for (i = 0; i < sizeof errors / sizeof *errors; i++) {
		begin("open error");
		fake.open_err = errors[i];
		rejected("open error");
	}
	begin("fstat error");
	fake.fstat_err = EIO;
	rejected("fstat error");
	begin("seek error");
	fake.seek_err = ESPIPE;
	rejected("seek error");
}

static void test_quiet(void)
{
	start("quiet idle");
	expect(quiet(), UL9_KMSG_OK, "first");
	expect(quiet(), UL9_KMSG_OK, "second");
	expect(ul9_kmsg_fault(&k), UL9_KMSG_OK, "fault");
	finish();

	begin("not opened");
	expect(quiet(), UL9_KMSG_IO, "drain");
	expect(trial(), UL9_KMSG_IO, "trial drain");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_IO, "verify");
	check(fake.reads == 0, "read without open");
	finish();
}

struct row {
	const char *label;
	const char *record;
	size_t len;
	int want;
};

#define ROW(label, text, want) { label, text, sizeof(text) - 1, want }

static const struct row rows[] = {
	ROW("empty", "", UL9_KMSG_MALFORMED),
	ROW("no newline", "6,1,1000,-;text", UL9_KMSG_MALFORMED),
	ROW("only newline", "\n", UL9_KMSG_MALFORMED),
	ROW("not a number", "x,1,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("negative", "-6,1,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("missing priority", ",1,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("missing field", "6,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("no semicolon", "6,1,1,-\n", UL9_KMSG_MALFORMED),
	ROW("semicolon for comma", "6;1,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("bad flag", "6,1,1,x;t\n", UL9_KMSG_MALFORMED),
	ROW("no flag", "6,1,1,;t\n", UL9_KMSG_MALFORMED),
	ROW("leading zero", "6,01,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("sequence overflow", "6,99999999999999999999,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("timestamp overflow", "6,1,99999999999999999999,-;t\n", UL9_KMSG_MALFORMED),
	ROW("bad caller", "6,1,1,-,caller=X1;t\n", UL9_KMSG_MALFORMED),
	ROW("caller without id", "6,1,1,-,caller=T;t\n", UL9_KMSG_MALFORMED),
	ROW("unknown field", "6,1,1,-,foo;t\n", UL9_KMSG_MALFORMED),
	ROW("priority too large", "192,1,1,-;t\n", UL9_KMSG_MALFORMED),
	ROW("bare continuation", "6,1,1,-;t\nbad\n", UL9_KMSG_MALFORMED),
	ROW("unterminated continuation", "6,1,1,-;t\n SUBSYSTEM=x", UL9_KMSG_MALFORMED),
	ROW("embedded nul", "6,1,1,-;te\0xt\n", UL9_KMSG_MALFORMED),
	ROW("unrelated", "6,1,1000,-;usb 1-1: new device\n", UL9_KMSG_UNEXPECTED),
	ROW("unrelated with dict", "6,1,1000,-;usb 1-1: new device\n SUBSYSTEM=usb\n DEVICE=c189:1\n", UL9_KMSG_UNEXPECTED),
	ROW("empty text", "6,1,1,-;\n", UL9_KMSG_UNEXPECTED),
	ROW("user facility", "14,1,1,-;hello\n", UL9_KMSG_UNEXPECTED),
	ROW("notice", "5,1,1,-;hello\n", UL9_KMSG_UNEXPECTED),
	ROW("debug", "7,1,1,-;hello\n", UL9_KMSG_UNEXPECTED),
	ROW("continued", "6,1,1,c;hello\n", UL9_KMSG_UNEXPECTED),
	ROW("caller accepted", "6,1,1,-,caller=T123;hello\n", UL9_KMSG_UNEXPECTED),
	ROW("emergency", "0,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("alert", "1,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("critical", "2,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("error", "3,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("warning", "4,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("user warning", "12,1,1,-;hello\n", UL9_KMSG_WARNING),
	ROW("warning with i2c", "4,1,1,-;i2c timeout\n", UL9_KMSG_WARNING),
	ROW("afe error", "3," "1,1,-;" T_DEV "mt8519_afe_probe failed\n" T_DICT, UL9_KMSG_WARNING),
	ROW("i2c", "6,1,1,-;i2c i2c-1: transfer timed out\n", UL9_KMSG_HARDWARE),
	ROW("I2C upper case", "6,1,1,-;I2C bus recovery\n", UL9_KMSG_HARDWARE),
	ROW("irq", "6,1,1,-;irq 52: nobody cared\n", UL9_KMSG_HARDWARE),
	ROW("cpld", "6,1,1,-;cpld: lost sync\n", UL9_KMSG_HARDWARE),
	ROW("asoc", "6,1,1,-;ASoC: no backend DAIs enabled\n", UL9_KMSG_HARDWARE),
	ROW("dapm", "6,1,1,-;widget stuck in dapm\n", UL9_KMSG_HARDWARE),
	ROW("audio", "6,1,1,-;audio path broken\n", UL9_KMSG_HARDWARE),
	ROW("alsa", "6,1,1,-;ALSA: xrun\n", UL9_KMSG_HARDWARE),
	ROW("snd", "6,1,1,-;snd_pcm: stop\n", UL9_KMSG_HARDWARE),
	ROW("regmap", "6,1,1,-;regmap: cache sync\n", UL9_KMSG_HARDWARE),
	ROW("codec", "6,1,1,-;codec reset\n", UL9_KMSG_HARDWARE),
	ROW("i2c in dict", "6,1,1,-;probe done\n SUBSYSTEM=i2c\n DEVICE=+i2c:1-002e\n", UL9_KMSG_HARDWARE),
	ROW("afe i2c text", "6,1,1,-;" T_DEV "regmap write failed\n" T_DICT, UL9_KMSG_HARDWARE),
	ROW("other device name", "6,1,1,-;mt8519-afe-pcm 10610001.audio-controller: mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT, UL9_KMSG_HARDWARE),
	ROW("etdm2 startup", "6,1,1,-;" T_DEV "mt8519_afe_etdm2_startup stream 0 clk_mode 0 occupied 0\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("etdm2 enable", "6,1,1,-;" T_DEV "mt8519_afe_enable_etdm, etdm_set 1 active 0 \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("etdm2 disable", "6,1,1,-;" T_DEV "mt8519_afe_disable_etdm, etdm_set 1 active 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("other dai start", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 9 cmd 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("other dai stop", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 11 cmd 0\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("other command", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 3\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("enable active 1", "6,1,1,-;" T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 1 \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("disable active 0", "6,1,1,-;" T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 0\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("disable active 2", "6,1,1,-;" T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 2\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("hw params", "6,1,1,-;" T_DEV "mt8519_afe_prepare_etdm_in#1 rate:96000 ch:6 bits:32 slave:1 data:0\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("trigger trailing space", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1 \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("stop trailing space", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 0 \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("disable trailing space", "6,1,1,-;" T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 1 \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("enable two spaces", "6,1,1,-;" T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0  \n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("enable leading space", "6,1,1,-; " T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0 \n" T_DICT, UL9_KMSG_HARDWARE),
	ROW("event user facility", "14,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("event notice", "5,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("event debug", "7,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("event continued", "6,1,1,c;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT, UL9_KMSG_MISMATCH),
	ROW("event without dict", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n", UL9_KMSG_MISMATCH),
	ROW("event subsystem only", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n SUBSYSTEM=platform\n", UL9_KMSG_MISMATCH),
	ROW("event reversed dict", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n DEVICE=+platform:10610000.audio-controller\n SUBSYSTEM=platform\n", UL9_KMSG_HARDWARE),
	ROW("event extra dict", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n" T_DICT " EXTRA=1\n", UL9_KMSG_HARDWARE),
	ROW("event wrong device", "6,1,1,-;" T_DEV "mt8519_afe_fe_trigger 10 cmd 1\n SUBSYSTEM=platform\n DEVICE=+platform:10610001.audio-controller\n", UL9_KMSG_HARDWARE)
};

static void test_rows(void)
{
	size_t i;
	int phase;

	for (phase = UL9_KMSG_QUIET; phase <= UL9_KMSG_TRIAL; phase++)
		for (i = 0; i < sizeof rows / sizeof *rows; i++) {
			start(rows[i].label);
			push_bytes(rows[i].record, rows[i].len);
			expect(ul9_kmsg_drain(&k, (enum ul9_kmsg_phase)phase), rows[i].want, "record");
			check(k.seen == 0, "event counted");
			expect(quiet(), rows[i].want, "sticky");
			check(fake.reads == 1, "read after fault");
			finish();
		}
}

static void test_big_records(void)
{
	char line[UL9_KMSG_RECORD_MAX + 1];
	size_t body;

	memcpy(line, "6,1,1,-;", 8);
	body = UL9_KMSG_RECORD_MAX - 8 - 1;
	memset(line + 8, 'a', body);
	line[8 + body] = '\n';
	start("record fills buffer");
	push_bytes(line, 8 + body + 1);
	expect(quiet(), UL9_KMSG_MALFORMED, "full buffer");
	finish();

	start("record one short of buffer");
	memcpy(line, "6,1,1,-;", 8);
	memset(line + 8, 'a', body - 1);
	line[8 + body - 1] = '\n';
	push_bytes(line, 8 + body);
	expect(quiet(), UL9_KMSG_UNEXPECTED, "long record");
	finish();

	start("record larger than read");
	memset(line, 'a', sizeof line);
	push_bytes(line, UL9_KMSG_RECORD_MAX + 1);
	expect(quiet(), UL9_KMSG_IO, "kernel EINVAL");
	finish();
}

static void test_trial(void)
{
	unsigned int i;

	start("trial one drain");
	for (i = 0; i < 4; i++)
		push_event(i, 500 + i);
	expect(trial(), UL9_KMSG_OK, "drain");
	check(k.seen == 4, "events seen");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	finish();

	start("trial first seq arbitrary");
	for (i = 0; i < 4; i++)
		push_event(i, 1000000 + i);
	expect(trial(), UL9_KMSG_OK, "drain");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	finish();

	start("trial one by one");
	for (i = 0; i < 4; i++) {
		expect(trial(), UL9_KMSG_OK, "idle");
		push_event(i, 10 + i);
		expect(trial(), UL9_KMSG_OK, "event");
		check(k.seen == i + 1, "count");
	}
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	finish();

	start("first event without trailing space");
	push_record(6, 1, T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0", T_DICT);
	push_event(1, 2);
	push_event(2, 3);
	push_event(3, 4);
	expect(trial(), UL9_KMSG_OK, "drain");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	finish();

	start("caller field");
	push_bytes("6,1,1,-,caller=T123;" T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0 \n" T_DICT,
		   sizeof("6,1,1,-,caller=T123;" T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0 \n" T_DICT) - 1);
	push_event(1, 2);
	push_event(2, 3);
	push_bytes("6,4,4,-,caller=C9;" T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 1\n" T_DICT,
		   sizeof("6,4,4,-,caller=C9;" T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 1\n" T_DICT) - 1);
	expect(trial(), UL9_KMSG_OK, "drain");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	finish();

	start("events in quiet");
	push_event(0, 1);
	expect(quiet(), UL9_KMSG_MISMATCH, "quiet drain");
	finish();
}

static void test_contract(void)
{
	start("contract");
	expect(quiet(), UL9_KMSG_OK, "preflight");
	expect(quiet(), UL9_KMSG_OK, "after first enable");
	expect(quiet(), UL9_KMSG_OK, "after second enable");
	push_event(0, 100);
	expect(trial(), UL9_KMSG_OK, "monitor");
	expect(trial(), UL9_KMSG_OK, "monitor idle");
	push_event(1, 101);
	push_event(2, 102);
	expect(trial(), UL9_KMSG_OK, "monitor again");
	push_event(3, 103);
	expect(trial(), UL9_KMSG_OK, "after reap");
	expect(quiet(), UL9_KMSG_OK, "after restoration");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	check(k.seen == 4 && ul9_kmsg_fd(&k) == FAKE_FD, "state");
	finish();

	start("noise during rollback");
	push_event(0, 1);
	push_event(1, 2);
	push_event(2, 3);
	push_event(3, 4);
	expect(trial(), UL9_KMSG_OK, "after reap");
	push_record(6, 5, "usb 1-1: reset", "");
	expect(quiet(), UL9_KMSG_UNEXPECTED, "after restoration");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_UNEXPECTED, "verify");
	finish();

	start("noise before trial");
	push_record(6, 1, "usb 1-1: reset", "");
	expect(quiet(), UL9_KMSG_UNEXPECTED, "preflight");
	push_event(0, 2);
	expect(trial(), UL9_KMSG_UNEXPECTED, "sticky in trial");
	check(ul9_kmsg_fd(&k) == FAKE_FD, "fd kept for rollback");
	check(fake.reads == 1, "reads after fault");
	finish();

	start("fault during trial keeps fd");
	push_event(0, 1);
	push_record(6, 2, "irq 5: spurious", "");
	expect(trial(), UL9_KMSG_HARDWARE, "monitor");
	check(ul9_kmsg_fault(&k) == UL9_KMSG_HARDWARE && ul9_kmsg_fd(&k) == FAKE_FD, "state");
	push_event(1, 3);
	push_event(2, 4);
	push_event(3, 5);
	expect(trial(), UL9_KMSG_HARDWARE, "after reap");
	expect(quiet(), UL9_KMSG_HARDWARE, "after restoration");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_HARDWARE, "verify");
	check(k.seen == 1, "count after fault");
	finish();
}

static void test_order(void)
{
	static const unsigned int orders[][5] = {
		{ 1, 0, 2, 3, 9 },
		{ 0, 2, 1, 3, 9 },
		{ 0, 1, 3, 2, 9 },
		{ 0, 0, 9, 9, 9 },
		{ 0, 1, 1, 9, 9 },
		{ 0, 1, 2, 2, 9 },
		{ 3, 9, 9, 9, 9 },
		{ 2, 9, 9, 9, 9 },
		{ 0, 1, 2, 3, 0 },
		{ 0, 1, 2, 3, 3 }
	};
	size_t i;
	unsigned int j;

	for (i = 0; i < sizeof orders / sizeof *orders; i++) {
		start("order");
		for (j = 0; j < 5 && orders[i][j] != 9; j++)
			push_event(orders[i][j], 1 + j);
		expect(trial(), UL9_KMSG_MISMATCH, "order");
		expect(ul9_kmsg_verify(&k), UL9_KMSG_MISMATCH, "verify");
		finish();
	}
}

static void test_verify(void)
{
	unsigned int count;
	unsigned int i;

	for (count = 0; count < 4; count++) {
		start("incomplete");
		for (i = 0; i < count; i++)
			push_event(i, 1 + i);
		expect(trial(), UL9_KMSG_OK, "drain");
		expect(ul9_kmsg_verify(&k), UL9_KMSG_INCOMPLETE, "verify");
		expect(ul9_kmsg_verify(&k), UL9_KMSG_INCOMPLETE, "verify again");
		expect(quiet(), UL9_KMSG_INCOMPLETE, "sticky");
		finish();
	}

	start("late event after verify");
	for (i = 0; i < 4; i++)
		push_event(i, 1 + i);
	expect(trial(), UL9_KMSG_OK, "drain");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_OK, "verify");
	push_event(3, 5);
	expect(ul9_kmsg_verify(&k), UL9_KMSG_MISMATCH, "late duplicate");
	finish();

	begin("verify after close");
	expect(ul9_kmsg_open(&k), UL9_KMSG_OK, "open");
	for (i = 0; i < 4; i++)
		push_event(i, 1 + i);
	expect(trial(), UL9_KMSG_OK, "drain");
	ul9_kmsg_close(&k);
	expect(ul9_kmsg_verify(&k), UL9_KMSG_IO, "verify closed");
	finish();
}

static void test_gap(void)
{
	static const unsigned long long seqs[][4] = {
		{ 1, 3, 4, 5 },
		{ 1, 2, 4, 5 },
		{ 1, 2, 3, 5 },
		{ 1, 1, 2, 3 },
		{ 5, 4, 3, 2 },
		{ 1, 2, 2, 3 },
		{ 10, 11, 12, 10 },
		{ 1, 2, 3, 1000000 }
	};
	size_t i;
	unsigned int j;

	for (i = 0; i < sizeof seqs / sizeof *seqs; i++) {
		start("sequence");
		for (j = 0; j < 4; j++)
			push_event(j, seqs[i][j]);
		expect(trial(), UL9_KMSG_GAP, "gap");
		check(k.seen < 4, "all events counted");
		expect(ul9_kmsg_verify(&k), UL9_KMSG_GAP, "verify");
		finish();
	}

	start("gap across drains");
	push_event(0, 1);
	expect(trial(), UL9_KMSG_OK, "first");
	push_event(1, 3);
	expect(trial(), UL9_KMSG_GAP, "second");
	finish();

	start("gap before warning");
	push_record(6, 1, "usb 1-1: reset", "");
	push_record(6, 3, "usb 1-1: reset", "");
	expect(quiet(), UL9_KMSG_UNEXPECTED, "first record wins");
	finish();
}

static void test_io(void)
{
	static const int errors[] = { EPIPE, EINVAL, EIO, EINTR, EBADF, ENOMEM, EFAULT, ENODEV, EPERM, ECONNRESET };
	size_t i;

	for (i = 0; i < sizeof errors / sizeof *errors; i++) {
		start("io error");
		push_error(errors[i]);
		expect(quiet(), UL9_KMSG_IO, "quiet");
		expect(trial(), UL9_KMSG_IO, "sticky trial");
		expect(ul9_kmsg_verify(&k), UL9_KMSG_IO, "verify");
		check(fake.reads == 1, "read after fault");
		finish();
	}

	start("lost events mid trial");
	push_event(0, 1);
	push_event(1, 2);
	push_error(EPIPE);
	push_event(2, 3);
	push_event(3, 4);
	expect(trial(), UL9_KMSG_IO, "epipe");
	expect(trial(), UL9_KMSG_IO, "sticky");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_IO, "verify");
	check(k.seen == 2 && fake.head == 3, "state");
	finish();

	start("eagain is clean");
	expect(trial(), UL9_KMSG_OK, "idle");
	push_event(0, 1);
	expect(trial(), UL9_KMSG_OK, "event");
	expect(trial(), UL9_KMSG_OK, "idle again");
	check(fake.reads == 4, "read count");
	finish();
}

static void test_excess(void)
{
	unsigned int i;

	start("excessive records");
	k.drain_max = 2;
	for (i = 0; i < 3; i++)
		push_event(i, 1 + i);
	expect(trial(), UL9_KMSG_EXCESS, "limit");
	check(fake.reads == 2 && k.seen == 2, "bounded");
	expect(ul9_kmsg_verify(&k), UL9_KMSG_EXCESS, "verify");
	finish();

	start("within the limit");
	k.drain_max = 2;
	push_event(0, 1);
	expect(trial(), UL9_KMSG_OK, "one record");
	finish();

	start("flood");
	for (i = 0; i < QUEUE_MAX; i++)
		push_record(6, 1 + i, "usb 1-1: reset", "");
	expect(quiet(), UL9_KMSG_UNEXPECTED, "flood");
	check(fake.reads == 1, "reads after first fault");
	finish();

	start("default limit");
	check(k.drain_max == UL9_KMSG_DRAIN_MAX && UL9_KMSG_DRAIN_MAX > UL9_KMSG_EVENTS, "limit");
	finish();
}

static void test_shapes(void)
{
	static const struct {
		const char *label;
		unsigned int pri;
		char flag;
		const char *dict;
		int want;
	} shapes[] = {
		{ "other facility", 14, '-', T_DICT, UL9_KMSG_MISMATCH },
		{ "notice level", 5, '-', T_DICT, UL9_KMSG_MISMATCH },
		{ "debug level", 7, '-', T_DICT, UL9_KMSG_MISMATCH },
		{ "warning level", 4, '-', T_DICT, UL9_KMSG_WARNING },
		{ "error level", 3, '-', T_DICT, UL9_KMSG_WARNING },
		{ "continued flag", 6, 'c', T_DICT, UL9_KMSG_MISMATCH },
		{ "no dict", 6, '-', "", UL9_KMSG_MISMATCH },
		{ "subsystem only", 6, '-', " SUBSYSTEM=platform\n", UL9_KMSG_MISMATCH },
		{ "wrong subsystem", 6, '-', " SUBSYSTEM=i2c\n DEVICE=+i2c:1-002e\n", UL9_KMSG_HARDWARE },
		{ "reversed dict", 6, '-', " DEVICE=+platform:10610000.audio-controller\n SUBSYSTEM=platform\n", UL9_KMSG_HARDWARE },
		{ "extra dict line", 6, '-', T_DICT " EXTRA=1\n", UL9_KMSG_HARDWARE },
		{ "wrong device", 6, '-', " SUBSYSTEM=platform\n DEVICE=+platform:10610001.audio-controller\n", UL9_KMSG_HARDWARE }
	};
	size_t i;
	unsigned int j;
	unsigned int n;

	for (i = 0; i < sizeof shapes / sizeof *shapes; i++)
		for (j = 0; j < 4; j++) {
			start(shapes[i].label);
			for (n = 0; n < j; n++)
				push_event(n, 1 + n);
			push_full(shapes[i].pri, 1 + j, shapes[i].flag, event[j], shapes[i].dict);
			expect(trial(), shapes[i].want, "shape");
			check(k.seen == j, "bad event counted");
			finish();
		}
}

static void test_text(void)
{
	char text[128];
	unsigned int j;
	unsigned int n;

	for (j = 0; j < 4; j++) {
		start("truncated event");
		for (n = 0; n < j; n++)
			push_event(n, 1 + n);
		snprintf(text, sizeof text, "%.*s", (int)strlen(event[j]) - (j ? 1 : 2), event[j]);
		push_record(6, 1 + j, text, T_DICT);
		expect(trial(), UL9_KMSG_MISMATCH, "truncated");
		check(k.seen == j, "truncated counted");
		finish();

		start("extended event");
		for (n = 0; n < j; n++)
			push_event(n, 1 + n);
		snprintf(text, sizeof text, "%sx", event[j]);
		push_record(6, 1 + j, text, T_DICT);
		expect(trial(), UL9_KMSG_MISMATCH, "extended");
		check(k.seen == j, "extended counted");
		finish();
	}
}

static void test_reason(void)
{
	int a;
	int b;

	begin("reason");
	for (a = UL9_KMSG_OK; a <= UL9_KMSG_INCOMPLETE; a++) {
		check(strlen(ul9_kmsg_reason(a)) > 0, "empty reason");
		for (b = a + 1; b <= UL9_KMSG_INCOMPLETE; b++)
			check(strcmp(ul9_kmsg_reason(a), ul9_kmsg_reason(b)) != 0, "duplicate reason");
	}
	check(strcmp(ul9_kmsg_reason(99), "kmsg unknown") == 0, "unknown reason");
}

int main(void)
{
	test_open();
	test_open_rejections();
	test_quiet();
	test_rows();
	test_big_records();
	test_trial();
	test_contract();
	test_order();
	test_verify();
	test_gap();
	test_io();
	test_excess();
	test_shapes();
	test_text();
	test_reason();
	printf("%u cases, %u failures\n", cases, failures);
	return failures ? 1 : 0;
}
