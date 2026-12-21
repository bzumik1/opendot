// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/signalfd.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <sound/asound.h>
#include "ul9-kmsg.h"

#define CTL_PATH "/dev/snd/controlC0"
#define CARD_ID "mtsndcard"
#define CARD_NAME "mt-snd-card"
#define CARD_DRIVER_LINK "/sys/class/sound/card0/device/driver"
#define CARD_DRIVER "mt8519-mendocino"
#define ADC_NAME_FILE "/sys/bus/i2c/devices/3-004c/name"
#define ADC_NAME "tlv320adc5140"
#define ADC_DRIVER_LINK "/sys/bus/i2c/devices/3-004c/driver"
#define ADC_DRIVER "tlv320adcx140-codec"
#if defined(UL9_ASSIST) && defined(UL9_MUTE_TRACE)
#error UL9_ASSIST and UL9_MUTE_TRACE exclude each other
#elif defined(UL9_ASSIST)
#define CHILD_PATH "./opendot-agent-ul9"
#elif defined(UL9_MUTE_TRACE)
#define CHILD_PATH "./ul9-mute-trace"
#else
#define CHILD_PATH "./ul9-energy"
#endif

#ifndef CHILD_LIMIT_MS
#ifdef UL9_MUTE_TRACE
#define CHILD_LIMIT_MS 60000
#else
#define CHILD_LIMIT_MS 10000
#endif
#endif
#ifndef TERM_GRACE_MS
#define TERM_GRACE_MS 2000
#endif
#ifndef KILL_WAIT_MS
#define KILL_WAIT_MS 3000
#endif
#define REAP_POLL_MS 100

#define ROUTES 112
#define CHANNELS 4
#define CONTROLS (ROUTES + 3 * CHANNELS)
#define STEPS 8
#define VOLUME_BASELINE 201
#define MAX_LISTED 8192
#define PCMS 12
#define PLAYBACK_PCMS 4
#define UL9_DEVICE 9
#define UL9_PCM_ID "UL9 Capture (*)"

enum { RC_OK = 0, RC_USAGE = 2, RC_REFUSED = 10, RC_FAILED = 11, RC_RESTORE = 12 };

struct backend {
	int (*ctl_open)(const char *path, int flags);
	int (*ctl_ioctl)(int fd, unsigned long request, void *arg);
	int (*read_text)(const char *path, char *out, size_t size);
	int (*read_link)(const char *path, char *out, size_t size);
	pid_t (*reap)(pid_t pid, int *status);
};

struct profile {
	int type;
	unsigned int access;
	long min;
	long max;
};

struct control {
	char name[32];
	const struct profile *profile;
	long baseline;
	long trial;
};

struct session {
#ifdef UL9_ASSIST
	char *listen_arg, *mac_arg, *name_arg;
	long long deadline;
	int channel;
	int granted;
#endif
	const struct backend *be;
	struct control controls[CONTROLS];
	int steps[STEPS];
	int attempted[STEPS];
	int attempts;
	int writes;
	int fd;
	int sfd;
	int stopped;
	int lost;
	int timeout;
	int unreaped;
	int unknown;
	int kmsg_said;
	struct ul9_kmsg km;
};

static const struct profile switch_profile = {
	SNDRV_CTL_ELEM_TYPE_BOOLEAN, SNDRV_CTL_ELEM_ACCESS_READWRITE, 0, 1
};
static const struct profile volume_profile = {
	SNDRV_CTL_ELEM_TYPE_INTEGER,
	SNDRV_CTL_ELEM_ACCESS_READWRITE | SNDRV_CTL_ELEM_ACCESS_TLV_READ, 0, 255
};
static const struct profile gain_profile = {
	SNDRV_CTL_ELEM_TYPE_INTEGER,
	SNDRV_CTL_ELEM_ACCESS_READWRITE | SNDRV_CTL_ELEM_ACCESS_TLV_READ, 0, 42
};

static const char *const route_names[] = {
	"O04 I20 Switch", "O04 I22 Switch", "O04 I24 Switch", "O04 I26 Switch",
	"O04 I28 Switch", "O04 I40 Switch", "O05 I21 Switch", "O05 I23 Switch",
	"O05 I25 Switch", "O05 I27 Switch", "O05 I29 Switch", "O05 I41 Switch",
	"O26 I12 Switch", "O26 I40 Switch", "O26 I42 Switch", "O26 I43 Switch",
	"O26 I44 Switch", "O26 I45 Switch", "O27 I13 Switch", "O27 I41 Switch",
	"O27 I42 Switch", "O27 I43 Switch", "O27 I44 Switch", "O27 I45 Switch",
	"O28 I14 Switch", "O28 I22 Switch", "O28 I42 Switch", "O28 I43 Switch",
	"O28 I44 Switch", "O28 I45 Switch", "O29 I15 Switch", "O29 I23 Switch",
	"O29 I40 Switch", "O29 I42 Switch", "O29 I43 Switch", "O29 I44 Switch",
	"O29 I45 Switch", "O30 I16 Switch", "O30 I22 Switch", "O30 I26 Switch",
	"O30 I27 Switch", "O30 I40 Switch", "O30 I41 Switch", "O30 I46 Switch",
	"O31 I17 Switch", "O31 I23 Switch", "O31 I27 Switch", "O31 I28 Switch",
	"O31 I41 Switch", "O31 I47 Switch", "O32 I18 Switch", "O32 I22 Switch",
	"O32 I26 Switch", "O32 I28 Switch", "O32 I29 Switch", "O32 I40 Switch",
	"O32 I42 Switch", "O32 I48 Switch", "O33 I19 Switch", "O33 I23 Switch",
	"O33 I27 Switch", "O33 I29 Switch", "O33 I41 Switch", "O33 I43 Switch",
	"O33 I49 Switch", "O33 I58 Switch", "O34 I12 Switch", "O34 I22 Switch",
	"O34 I24 Switch", "O34 I28 Switch", "O34 I44 Switch", "O34 I50 Switch",
	"O34 I59 Switch", "O35 I12 Switch", "O35 I13 Switch", "O35 I23 Switch",
	"O35 I25 Switch", "O35 I29 Switch", "O35 I45 Switch", "O35 I51 Switch",
	"O36 I12 Switch", "O36 I13 Switch", "O36 I14 Switch", "O36 I24 Switch",
	"O36 I52 Switch", "O36 I58 Switch", "O37 I13 Switch", "O37 I14 Switch",
	"O37 I15 Switch", "O37 I25 Switch", "O37 I53 Switch", "O37 I59 Switch",
	"O38 I12 Switch", "O38 I14 Switch", "O38 I15 Switch", "O38 I16 Switch",
	"O38 I26 Switch", "O38 I54 Switch", "O39 I13 Switch", "O39 I15 Switch",
	"O39 I16 Switch", "O39 I17 Switch", "O39 I27 Switch", "O39 I55 Switch",
	"O40 I14 Switch", "O40 I18 Switch", "O40 I28 Switch", "O40 I56 Switch",
	"O41 I15 Switch", "O41 I19 Switch", "O41 I29 Switch", "O41 I57 Switch",

};

_Static_assert(sizeof route_names / sizeof route_names[0] == ROUTES, "route table size");

static const char *const step_names[STEPS] = {
	"CH1_ASI_EN Switch", "CH2_ASI_EN Switch", "CH3_ASI_EN Switch", "CH4_ASI_EN Switch",
	"O26 I42 Switch", "O27 I43 Switch", "O28 I44 Switch", "O29 I45 Switch",
};

static int diag_fd = 2;

static void say(const char *fmt, ...)
{
	struct pollfd out = { diag_fd, POLLOUT, 0 };
	char text[256], line[300];
	va_list ap;
	int n;

	va_start(ap, fmt);
	vsnprintf(text, sizeof text, fmt, ap);
	va_end(ap);
	n = snprintf(line, sizeof line, "ul9-session: %s\n", text);
	if (n <= 0 || poll(&out, 1, 0) != 1 || (out.revents & (POLLERR | POLLHUP | POLLNVAL)))
		return;
	(void)!write(diag_fd, line, (size_t)n);
}

static void diag_open(void)
{
	struct stat st;
	int fd;

	if (fstat(2, &st) < 0 || !S_ISFIFO(st.st_mode))
		return;
	fd = open("/proc/self/fd/2", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
	if (fd > 2)
		diag_fd = fd;
	else if (fd >= 0)
		close(fd);
}

static void diag_close(void)
{
	if (diag_fd > 2)
		close(diag_fd);
	diag_fd = 2;
}

static long long now_ms(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static int same(const unsigned char *field, size_t size, const char *want)
{
	size_t n = strlen(want);

	return strnlen((const char *)field, size) == n && !memcmp(field, want, n);
}

static void set_id(struct snd_ctl_elem_id *id, const char *name)
{
	memset(id, 0, sizeof *id);
	id->iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	snprintf((char *)id->name, sizeof id->name, "%s", name);
}

static int ctl(const struct session *s, unsigned long request, void *arg)
{
	return s->be->ctl_ioctl(s->fd, request, arg);
}

static void kmsg_note(struct session *s)
{
	int fault = ul9_kmsg_fault(&s->km);

	if (fault && !s->kmsg_said) {
		s->kmsg_said = 1;
		say("kernel log fault: %s", ul9_kmsg_reason(fault));
	}
}

static int kmsg_drain(struct session *s, enum ul9_kmsg_phase phase)
{
	ul9_kmsg_drain(&s->km, phase);
	kmsg_note(s);
	return ul9_kmsg_fault(&s->km) ? -1 : 0;
}

static void kmsg_fail(struct session *s, int fault)
{
	ul9_kmsg_fail(&s->km, fault);
	kmsg_note(s);
}

static struct control *find_control(struct session *s, const char *name)
{
	int i;

	for (i = 0; i < CONTROLS; i++)
		if (!strcmp(s->controls[i].name, name))
			return &s->controls[i];
	return NULL;
}

static void add_control(struct session *s, int *n, const char *name,
			const struct profile *profile, long baseline)
{
	struct control *c = &s->controls[(*n)++];

	snprintf(c->name, sizeof c->name, "%s", name);
	c->profile = profile;
	c->baseline = baseline;
	c->trial = baseline;
}

static void init_controls(struct session *s)
{
	char name[32];
	int n = 0, i, ch;

	for (i = 0; i < ROUTES; i++)
		add_control(s, &n, route_names[i], &switch_profile, 0);
	for (ch = 1; ch <= CHANNELS; ch++) {
		snprintf(name, sizeof name, "CH%d_ASI_EN Switch", ch);
		add_control(s, &n, name, &switch_profile, 0);
		snprintf(name, sizeof name, "Digital CH%d Out Volume", ch);
		add_control(s, &n, name, &volume_profile, VOLUME_BASELINE);
		snprintf(name, sizeof name, "Analog CH%d Mic Gain Volume", ch);
		add_control(s, &n, name, &gain_profile, 0);
	}
	for (i = 0; i < STEPS; i++) {
		struct control *c = find_control(s, step_names[i]);

		c->trial = 1;
		s->steps[i] = (int)(c - s->controls);
	}
}

static int bound_to(const struct session *s, const char *link, const char *driver)
{
	char target[256];
	const char *base;

	if (s->be->read_link(link, target, sizeof target) < 0) {
		say("refused: cannot read link %s: %s", link, strerror(errno));
		return -1;
	}
	base = strrchr(target, '/');
	base = base ? base + 1 : target;
	if (strcmp(base, driver)) {
		say("refused: %s points to %s, expected %s", link, base, driver);
		return -1;
	}
	return 0;
}

static int named(const struct session *s, const char *path, const char *want)
{
	char text[64];

	if (s->be->read_text(path, text, sizeof text) < 0) {
		say("refused: cannot read %s: %s", path, strerror(errno));
		return -1;
	}
	if (strcmp(text, want)) {
		say("refused: %s reads %s, expected %s", path, text, want);
		return -1;
	}
	return 0;
}

static int identity(const struct session *s)
{
	struct snd_ctl_card_info card;

	memset(&card, 0, sizeof card);
	if (ctl(s, SNDRV_CTL_IOCTL_CARD_INFO, &card) < 0) {
		say("refused: card info: %s", strerror(errno));
		return -1;
	}
	if (card.card != 0 || !same(card.id, sizeof card.id, CARD_ID) ||
	    !same(card.name, sizeof card.name, CARD_NAME)) {
		say("refused: card %d is not %s", card.card, CARD_NAME);
		return -1;
	}
	if (bound_to(s, CARD_DRIVER_LINK, CARD_DRIVER) < 0 ||
	    named(s, ADC_NAME_FILE, ADC_NAME) < 0 ||
	    bound_to(s, ADC_DRIVER_LINK, ADC_DRIVER) < 0)
		return -1;
	return 0;
}

static int pcm_topology(const struct session *s)
{
	struct snd_pcm_info info;
	int device, stream, next, want;

	for (device = 0; device <= PCMS; device++) {
		next = device - 1;
		if (ctl(s, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &next) < 0) {
			say("refused: pcm scan: %s", strerror(errno));
			return -1;
		}
		if (next != (device < PCMS ? device : -1)) {
			say("refused: pcm device %d is followed by %d", device - 1, next);
			return -1;
		}
	}
	for (device = 0; device < PCMS; device++) {
		for (stream = 0; stream < 2; stream++) {
			want = stream == (device < PLAYBACK_PCMS ? SNDRV_PCM_STREAM_PLAYBACK :
								   SNDRV_PCM_STREAM_CAPTURE);
			memset(&info, 0, sizeof info);
			info.device = (unsigned int)device;
			info.stream = stream;
			if (ctl(s, SNDRV_CTL_IOCTL_PCM_INFO, &info) < 0) {
				if (!want && errno == ENOENT)
					continue;
				say("refused: pcm %d stream %d info: %s", device, stream,
				    strerror(errno));
				return -1;
			}
			if (!want || info.card != 0 || (int)info.device != device ||
			    info.stream != stream || info.subdevice != 0 ||
			    info.subdevices_count != 1 || info.subdevices_avail != 1 ||
			    (device == UL9_DEVICE && !same(info.id, sizeof info.id, UL9_PCM_ID))) {
				say("refused: pcm %d stream %d is not a single free subdevice",
				    device, stream);
				return -1;
			}
		}
	}
	return 0;
}

static int target_route(const char *name)
{
	unsigned int out;

	if (strlen(name) != 14 || name[0] != 'O' || name[3] != ' ' || name[4] != 'I' ||
	    strcmp(name + 7, " Switch"))
		return 0;
	if (!isdigit((unsigned char)name[1]) || !isdigit((unsigned char)name[2]) ||
	    !isdigit((unsigned char)name[5]) || !isdigit((unsigned char)name[6]))
		return 0;
	out = (unsigned int)(name[1] - '0') * 10 + (unsigned int)(name[2] - '0');
	return out == 4 || out == 5 || (out >= 26 && out <= 41);
}

static int list_check(struct session *s)
{
	struct snd_ctl_elem_list list;
	struct snd_ctl_elem_id *ids = NULL;
	char name[sizeof ids->name + 1];
	unsigned int n;
	int i, attempt, seen, bad = 0;

	for (attempt = 0; attempt < 3; attempt++) {
		memset(&list, 0, sizeof list);
		if (ctl(s, SNDRV_CTL_IOCTL_ELEM_LIST, &list) < 0 || list.count > MAX_LISTED)
			goto fail;
		free(ids);
		ids = calloc(list.count + 16, sizeof *ids);
		if (!ids)
			goto fail;
		list.space = list.count + 16;
		list.pids = ids;
		if (ctl(s, SNDRV_CTL_IOCTL_ELEM_LIST, &list) < 0)
			goto fail;
		if (list.used == list.count)
			break;
	}
	if (list.used != list.count)
		goto fail;
	for (n = 0; n < list.used; n++) {
		memcpy(name, ids[n].name, sizeof ids[n].name);
		name[sizeof ids[n].name] = 0;
		if (target_route(name) && !find_control(s, name)) {
			say("refused: unexpected route control %s", name);
			bad++;
		}
	}
	for (i = 0; i < CONTROLS; i++) {
		seen = 0;
		for (n = 0; n < list.used; n++) {
			if (!same(ids[n].name, sizeof ids[n].name, s->controls[i].name))
				continue;
			seen++;
			if (ids[n].iface != SNDRV_CTL_ELEM_IFACE_MIXER || ids[n].device ||
			    ids[n].subdevice || ids[n].index)
				seen += 2;
		}
		if (seen != 1) {
			say("refused: %s is missing, duplicated or on another interface or index",
			    s->controls[i].name);
			bad++;
		}
	}
	free(ids);
	return bad ? -1 : 0;
fail:
	say("refused: control list is unavailable or unstable");
	free(ids);
	return -1;
}

static int read_control(const struct session *s, const struct control *c, long *value)
{
	struct snd_ctl_elem_value v;

	memset(&v, 0, sizeof v);
	set_id(&v.id, c->name);
	if (ctl(s, SNDRV_CTL_IOCTL_ELEM_READ, &v) < 0)
		return -1;
	*value = v.value.integer.value[0];
	return 0;
}

static int check_control(const struct session *s, const struct control *c, long want)
{
	struct snd_ctl_elem_info info;
	const struct profile *p = c->profile;
	long value;

	memset(&info, 0, sizeof info);
	set_id(&info.id, c->name);
	if (ctl(s, SNDRV_CTL_IOCTL_ELEM_INFO, &info) < 0) {
		say("mismatch: %s info: %s", c->name, strerror(errno));
		return -1;
	}
	if (!same(info.id.name, sizeof info.id.name, c->name) ||
	    info.id.iface != SNDRV_CTL_ELEM_IFACE_MIXER || info.id.device ||
	    info.id.subdevice || info.id.index || info.type != p->type || info.count != 1 ||
	    info.access != p->access || info.value.integer.min != p->min ||
	    info.value.integer.max != p->max) {
		say("mismatch: %s has type %d count %u access 0x%x range %ld..%ld", c->name,
		    (int)info.type, info.count, info.access, info.value.integer.min,
		    info.value.integer.max);
		return -1;
	}
	if (read_control(s, c, &value) < 0) {
		say("mismatch: %s read: %s", c->name, strerror(errno));
		return -1;
	}
	if (value != want) {
		say("mismatch: %s reads %ld, expected %ld", c->name, value, want);
		return -1;
	}
	return 0;
}

static int inspect(struct session *s, int trial)
{
	int i, bad = 0;

	if (identity(s) < 0 || pcm_topology(s) < 0 || list_check(s) < 0)
		return -1;
	for (i = 0; i < CONTROLS; i++) {
		const struct control *c = &s->controls[i];

		bad += check_control(s, c, trial ? c->trial : c->baseline) < 0;
	}
	return bad ? -1 : 0;
}

static int put(struct session *s, const struct control *c, long value)
{
	struct snd_ctl_elem_value v;

	memset(&v, 0, sizeof v);
	set_id(&v.id, c->name);
	v.value.integer.value[0] = value;
	s->writes++;
	if (ctl(s, SNDRV_CTL_IOCTL_ELEM_WRITE, &v) < 0) {
		say("write %s=%ld failed: %s", c->name, value, strerror(errno));
		return -1;
	}
	return 0;
}

static int trusted_exec(void)
{
	struct stat st;
	uid_t me = geteuid();

	if (stat(".", &st) < 0 || !S_ISDIR(st.st_mode) || st.st_uid != me || (st.st_mode & 077)) {
		say("refused: the working directory is not private to this user");
		return -1;
	}
	if (lstat(CHILD_PATH, &st) < 0 || !S_ISREG(st.st_mode) || st.st_uid != me ||
	    (st.st_mode & 06022) || !(st.st_mode & 0100) || st.st_nlink != 1 ||
	    access(CHILD_PATH, X_OK) < 0) {
		say("refused: %s is not a private executable file", CHILD_PATH);
		return -1;
	}
	return 0;
}

static int setup_signals(struct session *s)
{
	sigset_t set;

	signal(SIGCHLD, SIG_DFL);
	sigemptyset(&set);
	sigaddset(&set, SIGHUP);
	sigaddset(&set, SIGINT);
	sigaddset(&set, SIGQUIT);
	sigaddset(&set, SIGTERM);
	sigaddset(&set, SIGCHLD);
	if (sigprocmask(SIG_BLOCK, &set, NULL) < 0)
		return -1;
	s->sfd = signalfd(-1, &set, SFD_CLOEXEC | SFD_NONBLOCK);
	return s->sfd < 0 ? -1 : 0;
}

static int poll_stop(struct session *s)
{
	struct signalfd_siginfo si;

	while (read(s->sfd, &si, sizeof si) == (ssize_t)sizeof si)
		if (si.ssi_signo != SIGCHLD)
			s->stopped = (int)si.ssi_signo;
	return s->stopped;
}

static int check_stdio(void)
{
	int fd;

	for (fd = 0; fd < 3; fd++)
		if (fcntl(fd, F_GETFD) < 0) {
			say("refused: descriptor %d is not open", fd);
			return -1;
		}
	return 0;
}

static int start(struct session *s, int trial)
{
	int bad;

	if (check_stdio() < 0)
		return -1;
	diag_open();
	if (trial && setup_signals(s) < 0) {
		say("refused: cannot set up signal handling");
		return -1;
	}
	if (trusted_exec() < 0)
		return -1;
	if (ul9_kmsg_open(&s->km)) {
		kmsg_note(s);
		return -1;
	}
	s->fd = s->be->ctl_open(CTL_PATH, O_CLOEXEC | (trial ? O_RDWR : O_RDONLY));
	if (s->fd < 0) {
		say("refused: cannot open %s: %s", CTL_PATH, strerror(errno));
		return -1;
	}
	if (trial && flock(s->fd, LOCK_EX | LOCK_NB) < 0) {
		say("refused: cannot lock %s: %s", CTL_PATH, strerror(errno));
		return -1;
	}
	init_controls(s);
	bad = inspect(s, 0) < 0;
	return kmsg_drain(s, UL9_KMSG_QUIET) < 0 || bad ? -1 : 0;
}

#ifdef UL9_ASSIST
static int channel_clear(struct session *s);
#endif

static int enable(struct session *s)
{
	long value;
	int i, bad;

	for (i = 0; i < STEPS; i++) {
		const struct control *c = &s->controls[s->steps[i]];

		if (poll_stop(s)) {
			say("stopped by signal %d before enabling %s", s->stopped, c->name);
			return -1;
		}
#ifdef UL9_ASSIST
		if (!channel_clear(s))
			return -1;
#endif
		s->attempted[s->attempts++] = s->steps[i];
		bad = put(s, c, c->trial) < 0;
		if (!bad && (read_control(s, c, &value) < 0 || value != c->trial)) {
			say("%s did not read back %ld", c->name, c->trial);
			bad = 1;
		}
		if (kmsg_drain(s, UL9_KMSG_QUIET) < 0 || bad)
			return -1;
	}
	return 0;
}

static int ready(struct session *s)
{
	int bad;

	if (poll_stop(s)) {
		say("stopped by signal %d before the child", s->stopped);
		return -1;
	}
	bad = inspect(s, 1) < 0;
#ifdef UL9_ASSIST
	if (!channel_clear(s))
		bad = 1;
#endif
	return kmsg_drain(s, UL9_KMSG_QUIET) < 0 || bad ? -1 : 0;
}

#ifdef UL9_ASSIST
static int run_child(struct session *s);
#else
static pid_t spawn(void)
{
	char *const argv[] = { CHILD_PATH, NULL };
	char *const envp[] = { NULL };
	const int reset[] = { SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGCHLD, SIGPIPE };
	pid_t parent = getpid();
	pid_t pid = fork();
	sigset_t none;
	size_t i;
	int null;

	if (pid != 0)
		return pid;
	for (i = 0; i < sizeof reset / sizeof reset[0]; i++)
		signal(reset[i], SIG_DFL);
	sigemptyset(&none);
	sigprocmask(SIG_SETMASK, &none, NULL);
	if (prctl(PR_SET_PDEATHSIG, SIGKILL) < 0 || getppid() != parent)
		_exit(127);
	null = open("/dev/null", O_RDONLY);
	if (null < 0 || dup2(null, 0) < 0)
		_exit(127);
	if (syscall(SYS_close_range, 3U, ~0U, 0U) < 0)
		_exit(127);
	execve(CHILD_PATH, argv, envp);
	_exit(127);
}

static int supervise(struct session *s, pid_t pid, int *status)
{
	struct pollfd fds[4] = { { s->sfd, POLLIN, 0 }, { 1, 0, 0 }, { 2, 0, 0 },
				 { ul9_kmsg_fd(&s->km), POLLIN, 0 } };
	long long limit = now_ms() + CHILD_LIMIT_MS;
	long long term_until = 0, kill_until = 0, next, now;
	pid_t r;
	int i;

	for (;;) {
		r = s->be->reap(pid, status);
		if (r == pid)
			return 0;
		if (r < 0 && errno == EINTR)
			continue;
		if (r < 0)
			return -1;
		now = now_ms();
		if (!term_until && (s->stopped || s->lost || ul9_kmsg_fault(&s->km) || now >= limit)) {
			s->timeout = !s->stopped && !s->lost && !ul9_kmsg_fault(&s->km);
			kill(pid, SIGTERM);
			term_until = now + TERM_GRACE_MS;
		}
		if (term_until && !kill_until && now >= term_until) {
			kill(pid, SIGKILL);
			kill_until = now + KILL_WAIT_MS;
		}
		if (kill_until && !s->unreaped && now >= kill_until) {
			s->unreaped = 1;
			say("child %d survived the kill for %d ms and is not reaped", (int)pid,
			    KILL_WAIT_MS);
			say("result=failed restore=unconfirmed writes=%d signal=%d", s->writes,
			    s->stopped);
		}
		next = kill_until ? kill_until : term_until ? term_until : limit;
		if (s->unreaped)
			next = now + REAP_POLL_MS;
		poll(fds, 4, next > now ? (int)(next - now) : 0);
		poll_stop(s);
		for (i = 1; i < 3; i++)
			if (fds[i].revents & (POLLERR | POLLHUP | POLLNVAL)) {
				s->lost = 1;
				fds[i].fd = -1;
			}
		if (fds[3].revents & (POLLERR | POLLHUP | POLLNVAL))
			kmsg_fail(s, UL9_KMSG_IO);
		kmsg_drain(s, UL9_KMSG_TRIAL);
		if (ul9_kmsg_fault(&s->km))
			fds[3].fd = -1;
	}
}

static int run_child(struct session *s)
{
	int status = 0;
	pid_t pid = spawn();

	if (pid < 0) {
		say("cannot start %s: %s", CHILD_PATH, strerror(errno));
		return -1;
	}
	if (supervise(s, pid, &status) < 0) {
		s->unknown = 1;
		say("child %d cannot be reaped: %s", (int)pid, strerror(errno));
		return -1;
	}
	if (s->unreaped)
		say("child %d was reaped after the kill", (int)pid);
	kmsg_drain(s, UL9_KMSG_TRIAL);
	if (s->stopped)
		say("stopped by signal %d, child ended", s->stopped);
	else if (s->lost)
		say("output disconnected, child ended");
	else if (ul9_kmsg_fault(&s->km))
		say("kernel log fault, child ended");
	else if (s->timeout)
		say("child exceeded %d ms", CHILD_LIMIT_MS);
	else if (WIFSIGNALED(status))
		say("child killed by signal %d", WTERMSIG(status));
	else if (WEXITSTATUS(status))
		say("child exited with status %d", WEXITSTATUS(status));
	else
		return 0;
	return -1;
}

#endif

static int rollback(struct session *s)
{
	int errors = 0, i;

	for (i = s->attempts; i-- > 0;) {
		const struct control *c = &s->controls[s->attempted[i]];

		errors += put(s, c, c->baseline) < 0;
		kmsg_drain(s, UL9_KMSG_QUIET);
	}
	if (inspect(s, 0) < 0) {
		say("restore verification failed");
		errors++;
	}
	kmsg_drain(s, UL9_KMSG_QUIET);
	return errors;
}

static int run_trial(struct session *s)
{
	int failed = 0, restore_errors = 0, unconfirmed;
	const char *restore;

#ifdef UL9_ASSIST
	if (run_child(s) < 0)
#else
	if (enable(s) < 0 || ready(s) < 0 || run_child(s) < 0)
#endif
		failed = 1;
	if (s->attempts && !s->unknown)
		restore_errors = rollback(s);
	if (poll_stop(s))
		failed = 1;
	if (!failed && !s->unknown && !restore_errors) {
		ul9_kmsg_verify(&s->km);
		kmsg_note(s);
	}
	unconfirmed = s->attempts && ul9_kmsg_fault(&s->km);
	restore = !s->attempts ? "not-needed" : s->unknown ? "unknown" :
		  restore_errors ? "FAILED" : unconfirmed ? "unconfirmed" : "verified";
	say("result=%s restore=%s writes=%d signal=%d",
	    failed || restore_errors || s->unknown || unconfirmed ? "failed" : "ok", restore,
	    s->writes, s->stopped);
	if (restore_errors || s->unknown || unconfirmed)
		return RC_RESTORE;
	return failed ? RC_FAILED : RC_OK;
}

int ul9_session_main(int argc, char **argv, const struct backend *be)
{
	struct session s;
	int trial, rc;

#ifdef UL9_ASSIST
	long long deadline = now_ms() + REQUEST_MS;
	if (argc != 4 || !valid_endpoint(argv[1], argv[2]) || !valid_name(argv[3]))
		return RC_USAGE;
#else
	if (argc != 2 || (strcmp(argv[1], "check") && strcmp(argv[1], "trial"))) {
		fprintf(stderr, "usage: ul9-session check | trial\n");
		return RC_USAGE;
	}
#endif
	memset(&s, 0, sizeof s);
	s.be = be;
	s.fd = -1;
	s.sfd = -1;
	ul9_kmsg_init(&s.km);
#ifdef UL9_ASSIST
	s.listen_arg = argv[1];
	s.mac_arg = argv[2];
	s.name_arg = argv[3];
	s.deadline = deadline;
	trial = 1;
#else
	trial = !strcmp(argv[1], "trial");
#endif
	signal(SIGPIPE, SIG_IGN);
	if (start(&s, trial) < 0) {
		say("result=refused writes=0");
		rc = RC_REFUSED;
	} else if (!trial) {
		say("result=check-passed writes=0 routes=%d", ROUTES);
		rc = RC_OK;
	} else {
		rc = run_trial(&s);
#ifdef UL9_ASSIST
		if (rc != RC_OK && s.granted)
			say("Home Assistant may have acted. Check the result before repeating the command.");
#endif
	}
	ul9_kmsg_close(&s.km);
	diag_close();
	if (s.fd >= 0)
		close(s.fd);
	return rc;
}

#ifndef UL9_SESSION_TEST
static int real_open(const char *path, int flags)
{
	return open(path, flags);
}

static int real_ioctl(int fd, unsigned long request, void *arg)
{
	return ioctl(fd, request, arg);
}

static int real_text(const char *path, char *out, size_t size)
{
	int fd = open(path, O_RDONLY | O_CLOEXEC);
	ssize_t n;

	if (fd < 0)
		return -1;
	n = read(fd, out, size - 1);
	close(fd);
	if (n < 0)
		return -1;
	while (n > 0 && out[n - 1] == '\n')
		n--;
	out[n] = 0;
	return 0;
}

static int real_link(const char *path, char *out, size_t size)
{
	ssize_t n = readlink(path, out, size - 1);

	if (n < 0)
		return -1;
	out[n] = 0;
	return 0;
}

static pid_t real_reap(pid_t pid, int *status)
{
	return waitpid(pid, status, WNOHANG);
}

static const struct backend real_backend = {
	real_open, real_ioctl, real_text, real_link, real_reap
};

int main(int argc, char **argv)
{
	return ul9_session_main(argc, argv, &real_backend);
}
#endif
