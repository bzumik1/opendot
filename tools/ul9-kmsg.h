#ifndef UL9_KMSG_H
#define UL9_KMSG_H

#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/types.h>
#include <unistd.h>

#ifndef UL9_KMSG_OPEN
#define UL9_KMSG_OPEN(path, flags) open(path, flags)
#endif
#ifndef UL9_KMSG_FSTAT
#define UL9_KMSG_FSTAT(fd, st) fstat(fd, st)
#endif
#ifndef UL9_KMSG_SEEK_END
#define UL9_KMSG_SEEK_END(fd) lseek(fd, 0, SEEK_END)
#endif
#ifndef UL9_KMSG_READ
#define UL9_KMSG_READ(fd, buf, len) read(fd, buf, len)
#endif
#ifndef UL9_KMSG_CLOSE
#define UL9_KMSG_CLOSE(fd) close(fd)
#endif

#define UL9_KMSG_PATH "/dev/kmsg"
#define UL9_KMSG_RECORD_MAX 8192
#define UL9_KMSG_DRAIN_MAX 8
#define UL9_KMSG_EVENTS 4
#define UL9_KMSG_PRI_MAX 191
#define UL9_KMSG_LEVEL_WARNING 4
#define UL9_KMSG_LEVEL_INFO 6
#define UL9_KMSG_DEVICE "mt8519-afe-pcm 10610000.audio-controller: "
#define UL9_KMSG_AFE UL9_KMSG_DEVICE "mt8519_afe_"
#define UL9_KMSG_DICT " SUBSYSTEM=platform\n DEVICE=+platform:10610000.audio-controller\n"

enum ul9_kmsg_phase {
	UL9_KMSG_QUIET,
	UL9_KMSG_TRIAL
};

enum ul9_kmsg_fault {
	UL9_KMSG_OK,
	UL9_KMSG_IO,
	UL9_KMSG_MALFORMED,
	UL9_KMSG_GAP,
	UL9_KMSG_EXCESS,
	UL9_KMSG_WARNING,
	UL9_KMSG_HARDWARE,
	UL9_KMSG_MISMATCH,
	UL9_KMSG_UNEXPECTED,
	UL9_KMSG_INCOMPLETE
};

struct ul9_kmsg {
	int fd;
	int fault;
	int have_seq;
	unsigned int seen;
	unsigned int drain_max;
	uint64_t seq;
};

static const char *const ul9_kmsg_events[UL9_KMSG_EVENTS] = {
	UL9_KMSG_DEVICE "mt8519_afe_enable_etdm, etdm_set 0 active 0 ",
	UL9_KMSG_DEVICE "mt8519_afe_fe_trigger 10 cmd 1",
	UL9_KMSG_DEVICE "mt8519_afe_fe_trigger 10 cmd 0",
	UL9_KMSG_DEVICE "mt8519_afe_disable_etdm, etdm_set 0 active 1"
};

static const char *const ul9_kmsg_words[] = {
	"i2c", "irq", "cpld", "asoc", "dapm", "audio", "alsa", "snd", "regmap", "codec"
};

static inline const char *ul9_kmsg_reason(int fault)
{
	switch (fault) {
	case UL9_KMSG_OK:
		return "ok";
	case UL9_KMSG_IO:
		return "kmsg io";
	case UL9_KMSG_MALFORMED:
		return "kmsg malformed record";
	case UL9_KMSG_GAP:
		return "kmsg sequence gap";
	case UL9_KMSG_EXCESS:
		return "kmsg excessive records";
	case UL9_KMSG_WARNING:
		return "kmsg kernel warning";
	case UL9_KMSG_HARDWARE:
		return "kmsg hardware message";
	case UL9_KMSG_MISMATCH:
		return "kmsg unexpected audio event";
	case UL9_KMSG_UNEXPECTED:
		return "kmsg unexpected message";
	case UL9_KMSG_INCOMPLETE:
		return "kmsg events incomplete";
	}
	return "kmsg unknown";
}

static inline int ul9_kmsg_fail(struct ul9_kmsg *k, int fault)
{
	if (!k->fault)
		k->fault = fault;
	return k->fault;
}

static inline void ul9_kmsg_init(struct ul9_kmsg *k)
{
	memset(k, 0, sizeof *k);
	k->fd = -1;
	k->drain_max = UL9_KMSG_DRAIN_MAX;
}

static inline int ul9_kmsg_fd(const struct ul9_kmsg *k)
{
	return k->fd;
}

static inline int ul9_kmsg_fault(const struct ul9_kmsg *k)
{
	return k->fault;
}

static inline void ul9_kmsg_close(struct ul9_kmsg *k)
{
	if (k->fd >= 0)
		UL9_KMSG_CLOSE(k->fd);
	k->fd = -1;
}

static inline int ul9_kmsg_open(struct ul9_kmsg *k)
{
	struct stat st;

	if (k->fault)
		return k->fault;
	if (k->fd >= 0)
		return ul9_kmsg_fail(k, UL9_KMSG_IO);
	k->fd = UL9_KMSG_OPEN(UL9_KMSG_PATH, O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW);
	if (k->fd < 0)
		return ul9_kmsg_fail(k, UL9_KMSG_IO);
	if (UL9_KMSG_FSTAT(k->fd, &st) != 0 || !S_ISCHR(st.st_mode) ||
	    major(st.st_rdev) != 1 || minor(st.st_rdev) != 11 ||
	    UL9_KMSG_SEEK_END(k->fd) != 0) {
		ul9_kmsg_close(k);
		return ul9_kmsg_fail(k, UL9_KMSG_IO);
	}
	return UL9_KMSG_OK;
}

static inline int ul9_kmsg_number(const char **p, uint64_t *value)
{
	uint64_t v = 0;
	int digits = 0;

	while (**p >= '0' && **p <= '9') {
		if (digits == 19 || (digits && !v))
			return -1;
		v = v * 10 + (uint64_t)(**p - '0');
		digits++;
		(*p)++;
	}
	if (!digits)
		return -1;
	*value = v;
	return 0;
}

static inline int ul9_kmsg_skip(const char **p, char c)
{
	if (**p != c)
		return -1;
	(*p)++;
	return 0;
}

static inline int ul9_kmsg_header(const char **p, uint64_t *pri, uint64_t *seq, char *flag)
{
	uint64_t ts;

	if (ul9_kmsg_number(p, pri) || ul9_kmsg_skip(p, ',') ||
	    ul9_kmsg_number(p, seq) || ul9_kmsg_skip(p, ',') ||
	    ul9_kmsg_number(p, &ts) || ul9_kmsg_skip(p, ','))
		return -1;
	*flag = **p;
	if (*flag != '-' && *flag != 'c')
		return -1;
	(*p)++;
	if (strncmp(*p, ",caller=", 8) == 0) {
		*p += 8;
		if (**p != 'T' && **p != 'C')
			return -1;
		(*p)++;
		if (ul9_kmsg_number(p, &ts))
			return -1;
	}
	return ul9_kmsg_skip(p, ';');
}

static inline int ul9_kmsg_is_event(const char *text, unsigned int index)
{
	const char *want = ul9_kmsg_events[index];
	size_t len = strlen(want);

	if (strcmp(text, want) == 0)
		return 1;
	return index == 0 && strlen(text) + 1 == len && strncmp(text, want, len - 1) == 0;
}

static inline int ul9_kmsg_mentions(const char *s)
{
	size_t i;

	for (; *s; s++)
		for (i = 0; i < sizeof ul9_kmsg_words / sizeof *ul9_kmsg_words; i++)
			if (strncasecmp(s, ul9_kmsg_words[i], strlen(ul9_kmsg_words[i])) == 0)
				return 1;
	return 0;
}

static inline int ul9_kmsg_hardware(const char *text, const char *dict)
{
	if (strncmp(text, UL9_KMSG_DEVICE, sizeof UL9_KMSG_DEVICE - 1) == 0)
		text += sizeof UL9_KMSG_DEVICE - 1;
	if (strcmp(dict, UL9_KMSG_DICT) == 0)
		dict = "";
	return ul9_kmsg_mentions(text) || ul9_kmsg_mentions(dict);
}

static inline int ul9_kmsg_record(struct ul9_kmsg *k, char *rec, size_t len, enum ul9_kmsg_phase phase)
{
	const char *p = rec;
	const char *text;
	const char *dict;
	const char *line;
	char *end;
	uint64_t pri;
	uint64_t seq;
	char flag;

	if (len == 0 || len >= UL9_KMSG_RECORD_MAX)
		return UL9_KMSG_MALFORMED;
	rec[len] = '\0';
	if (strlen(rec) != len || rec[len - 1] != '\n' ||
	    ul9_kmsg_header(&p, &pri, &seq, &flag) || pri > UL9_KMSG_PRI_MAX)
		return UL9_KMSG_MALFORMED;
	text = p;
	end = strchr(rec + (p - rec), '\n');
	*end = '\0';
	dict = end + 1;
	for (line = dict; *line; line = strchr(line, '\n') + 1)
		if (*line != ' ')
			return UL9_KMSG_MALFORMED;
	if (k->have_seq && seq != k->seq + 1)
		return UL9_KMSG_GAP;
	k->have_seq = 1;
	k->seq = seq;
	if (phase == UL9_KMSG_TRIAL && k->seen < UL9_KMSG_EVENTS &&
	    pri == UL9_KMSG_LEVEL_INFO && flag == '-' &&
	    strcmp(dict, UL9_KMSG_DICT) == 0 && ul9_kmsg_is_event(text, k->seen)) {
		k->seen++;
		return UL9_KMSG_OK;
	}
	if ((pri & 7) <= UL9_KMSG_LEVEL_WARNING)
		return UL9_KMSG_WARNING;
	if (ul9_kmsg_hardware(text, dict))
		return UL9_KMSG_HARDWARE;
	if (strncmp(text, UL9_KMSG_AFE, sizeof UL9_KMSG_AFE - 1) == 0)
		return UL9_KMSG_MISMATCH;
	return UL9_KMSG_UNEXPECTED;
}

static inline int ul9_kmsg_drain(struct ul9_kmsg *k, enum ul9_kmsg_phase phase)
{
	char rec[UL9_KMSG_RECORD_MAX];
	unsigned int n;
	ssize_t len;
	int fault;

	if (k->fault)
		return k->fault;
	if (k->fd < 0)
		return ul9_kmsg_fail(k, UL9_KMSG_IO);
	for (n = 0; n < k->drain_max; n++) {
		len = UL9_KMSG_READ(k->fd, rec, sizeof rec);
		if (len < 0)
			return errno == EAGAIN ? UL9_KMSG_OK : ul9_kmsg_fail(k, UL9_KMSG_IO);
		fault = ul9_kmsg_record(k, rec, (size_t)len, phase);
		if (fault)
			return ul9_kmsg_fail(k, fault);
	}
	return ul9_kmsg_fail(k, UL9_KMSG_EXCESS);
}

static inline int ul9_kmsg_verify(struct ul9_kmsg *k)
{
	if (!ul9_kmsg_drain(k, UL9_KMSG_QUIET) && k->seen != UL9_KMSG_EVENTS)
		ul9_kmsg_fail(k, UL9_KMSG_INCOMPLETE);
	return k->fault;
}

#endif
