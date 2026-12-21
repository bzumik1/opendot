// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#define UL9_SESSION_TEST
#define CHILD_LIMIT_MS 600
#define TERM_GRACE_MS 300
#define KILL_WAIT_MS 1500
#ifdef UL9_MUTE_TRACE
#define CHILD_FILE "ul9-mute-trace"
#else
#define CHILD_FILE "ul9-energy"
#endif

#include <sys/types.h>

struct stat;

static int fake_kmsg_open(const char *path, int flags);
static int fake_kmsg_fstat(int fd, struct stat *st);
static off_t fake_kmsg_seek_end(int fd);
static ssize_t fake_kmsg_read(int fd, void *buf, size_t len);
static int fake_kmsg_close(int fd);

#define UL9_KMSG_OPEN(path, flags) fake_kmsg_open(path, flags)
#define UL9_KMSG_FSTAT(fd, st) fake_kmsg_fstat(fd, st)
#define UL9_KMSG_SEEK_END(fd) fake_kmsg_seek_end(fd)
#define UL9_KMSG_READ(fd, buf, len) fake_kmsg_read(fd, buf, len)
#define UL9_KMSG_CLOSE(fd) fake_kmsg_close(fd)

#ifndef UL9_ASSIST
#include <unistd.h>
static int fail_close_range;
#define syscall(nr, ...) (fail_close_range && (nr) == SYS_close_range ? -1L : syscall(nr, __VA_ARGS__))
#endif

#include "ul9-session.c"

#ifndef UL9_ASSIST
#undef syscall
#endif

#include <dirent.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/un.h>

#define FAKE_MAX 256
#define PCM_MAX 32
#define TEXT_MAX 16384

static const char *const want_steps[STEPS] = {
	"CH1_ASI_EN Switch", "CH2_ASI_EN Switch", "CH3_ASI_EN Switch", "CH4_ASI_EN Switch",
	"O26 I42 Switch", "O27 I43 Switch", "O28 I44 Switch", "O29 I45 Switch",
};

struct fake_control {
	struct snd_ctl_elem_id id;
	int type;
	unsigned int count;
	unsigned int access;
	long min;
	long max;
	long value;
	long initial;
	int required;
};

struct fake_pcm {
	int device;
	int stream;
	unsigned int count;
	unsigned int avail;
	int error;
	char id[64];
};

static struct {
	struct fake_control c[FAKE_MAX];
	int n;
	int card;
	char card_id[16];
	char card_name[32];
	char card_link[96];
	char adc_name[64];
	char adc_link[96];
	struct fake_pcm pcm[PCM_MAX];
	int npcm;
	int opens;
	int open_flags;
	int writes;
	int reads;
	int read_failures;
} fk;

static struct {
	int fail_write;
	int fail_count;
	int fail_errno;
	int applied;
	int ignore_write;
	int side_write;
	const char *side_name;
	int signal_write;
	int signal;
	int chmod_write;
	int fail_read_after;
	int fail_read_limit;
	const char *fail_read_name;
	int list_short;
	int pcm_scan_error;
	int pcm_next_force;
	int pcm_next_value;
	int pcm_card;
	int pcm_target;
	int pcm_open_write;
	int pcm_close_write;
	int reap_eintr;
	int reap_hold_ms;
	int reap_error;
	int reap_error_after;
	long long reap_first;
	int kopen_err;
	int kfstat_err;
	int kseek_err;
	int kdev;
	int kpipe;
	int khup_reap;
	int kpre[8];
	int kpre_n;
	int kinject;
	int kinject_write;
	int kinject_read;
	int kreap_on;
	int kreap;
	const char *kscript;
	const char *kterm;
} ft;

struct opts {
	int pipe_out;
	int pipe_err;
	int close_stdout;
	int on_ready;
	int signal;
	int close_out;
	int close_err;
	int leak;
	int ign;
	int close_stdin;
	int close_stderr;
	int fill_err;
	int hup_err;
};

struct result {
	int rc;
	int child_alive;
	long long ms;
	char out[2048];
	char err[TEXT_MAX];
	char ev[TEXT_MAX];
};

static const struct opts plain;
static int passed, failed;

static void checkf(int ok, const char *fmt, ...)
{
	char line[1024];
	va_list ap;

	if (ok) {
		passed++;
		return;
	}
	failed++;
	va_start(ap, fmt);
	vsnprintf(line, sizeof line, fmt, ap);
	va_end(ap);
	printf("FAIL: %s\n", line);
}

static void section(const char *name, int before)
{
	static int failed_before;

	printf("%s: %s (%d checks)\n", failed == failed_before ? "ok" : "FAILED", name, passed - before);
	failed_before = failed;
}

static void event(const char *fmt, ...)
{
	char line[300];
	va_list ap;
	size_t n;
	int fd;

	va_start(ap, fmt);
	vsnprintf(line, sizeof line - 1, fmt, ap);
	va_end(ap);
	n = strlen(line);
	line[n++] = '\n';
	fd = open("events", O_WRONLY | O_CREAT | O_APPEND, 0600);
	if (fd >= 0) {
		if (write(fd, line, n) < 0)
			n = 0;
		close(fd);
	}
}

#define T_DEV "mt8519-afe-pcm 10610000.audio-controller: "
#define T_DICT " SUBSYSTEM=platform\n DEVICE=+platform:10610000.audio-controller\n"
#define KMSG_SOCK "kmsg.sock"
#define RAWMARK "RAWMARK"

enum { KM_RECORD, KM_RAW, KM_ERROR };

struct kmsg_msg {
	int kind;
	unsigned int pri;
	unsigned int skip;
	int error;
	size_t len;
	char text[256];
	char dict[128];
};

struct knoise {
	const char *label;
	int kind;
	unsigned int pri;
	unsigned int skip;
	int error;
	const char *text;
	size_t len;
	const char *dict;
	int fault;
};

enum {
	KN_E0, KN_E1, KN_E2, KN_E3, KN_E1_GAP,
	KN_DAPM_ERROR, KN_DAPM_INFO, KN_WARNING, KN_EMERGENCY, KN_UNRELATED, KN_NOTICE,
	KN_WRONG_DAI, KN_ETDM2, KN_WRONG_CMD, KN_I2C, KN_IRQ, KN_REGMAP, KN_CODEC,
	KN_NO_NEWLINE, KN_BAD_HEADER, KN_NUL, KN_EMPTY, KN_EPIPE, KN_EIO, KN_EINVAL, KN_EINTR,
	KN_COUNT
};

#define KN_FIRST_NOISE KN_DAPM_ERROR

#define KREC(label, pri, text, dict, fault) { label, KM_RECORD, pri, 0, 0, text, 0, dict, fault }
#define KRAW(label, text) { label, KM_RAW, 0, 0, 0, text, sizeof(text) - 1, "", UL9_KMSG_MALFORMED }
#define KERR(label, err) { label, KM_ERROR, 0, 0, err, "", 0, "", UL9_KMSG_IO }

static const struct knoise kn[KN_COUNT] = {
	[KN_E0] = KREC("event 0", 6, T_DEV "mt8519_afe_enable_etdm, etdm_set 0 active 0 ", T_DICT, 0),
	[KN_E1] = KREC("event 1", 6, T_DEV "mt8519_afe_fe_trigger 10 cmd 1", T_DICT, 0),
	[KN_E2] = KREC("event 2", 6, T_DEV "mt8519_afe_fe_trigger 10 cmd 0", T_DICT, 0),
	[KN_E3] = KREC("event 3", 6, T_DEV "mt8519_afe_disable_etdm, etdm_set 0 active 1", T_DICT, 0),
	[KN_E1_GAP] = { "event 1 after a gap", KM_RECORD, 6, 3, 0,
			T_DEV "mt8519_afe_fe_trigger 10 cmd 1", 0, T_DICT, 0 },
	[KN_DAPM_ERROR] = KREC("dapm error", 3, "ASoC: " RAWMARK " DAPM failed to power up O26 I42",
			       "", UL9_KMSG_WARNING),
	[KN_DAPM_INFO] = KREC("dapm info", 6, "ASoC: " RAWMARK " dapm path updated", "", UL9_KMSG_HARDWARE),
	[KN_WARNING] = KREC("warning", 4, RAWMARK " odd state", "", UL9_KMSG_WARNING),
	[KN_EMERGENCY] = KREC("emergency", 0, RAWMARK " panic", "", UL9_KMSG_WARNING),
	[KN_UNRELATED] = KREC("unrelated", 6, "usb 1-1: " RAWMARK " new device", "", UL9_KMSG_UNEXPECTED),
	[KN_NOTICE] = KREC("notice", 5, RAWMARK " hello", "", UL9_KMSG_UNEXPECTED),
	[KN_WRONG_DAI] = KREC("wrong dai", 6, T_DEV "mt8519_afe_fe_trigger 9 cmd 1", T_DICT, UL9_KMSG_MISMATCH),
	[KN_ETDM2] = KREC("etdm 2", 6, T_DEV "mt8519_afe_enable_etdm, etdm_set 1 active 0 ", T_DICT,
			  UL9_KMSG_MISMATCH),
	[KN_WRONG_CMD] = KREC("wrong command", 6, T_DEV "mt8519_afe_fe_trigger 10 cmd 3", T_DICT,
			      UL9_KMSG_MISMATCH),
	[KN_I2C] = KREC("i2c", 6, "i2c i2c-1: " RAWMARK " transfer timed out", "", UL9_KMSG_HARDWARE),
	[KN_IRQ] = KREC("irq", 6, "irq 52: " RAWMARK " nobody cared", "", UL9_KMSG_HARDWARE),
	[KN_REGMAP] = KREC("regmap", 6, "regmap: " RAWMARK " cache sync", "", UL9_KMSG_HARDWARE),
	[KN_CODEC] = KREC("codec", 6, "codec " RAWMARK " reset", "", UL9_KMSG_HARDWARE),
	[KN_NO_NEWLINE] = KRAW("no newline", "6,1,1,-;" RAWMARK),
	[KN_BAD_HEADER] = KRAW("bad header", "x,y,z;" RAWMARK "\n"),
	[KN_NUL] = KRAW("embedded nul", "6,1,1,-;" RAWMARK "\0" RAWMARK "\n"),
	[KN_EMPTY] = KRAW("empty read", ""),
	[KN_EPIPE] = KERR("epipe", EPIPE),
	[KN_EIO] = KERR("eio", EIO),
	[KN_EINVAL] = KERR("einval", EINVAL),
	[KN_EINTR] = KERR("eintr", EINTR),
};

static const struct {
	mode_t mode;
	unsigned int major;
	unsigned int minor;
} kdevs[] = {
	{ S_IFCHR, 1, 11 }, { S_IFREG, 0, 0 }, { S_IFDIR, 0, 0 }, { S_IFIFO, 0, 0 },
	{ S_IFSOCK, 0, 0 }, { S_IFLNK, 1, 11 }, { S_IFBLK, 1, 11 }, { S_IFCHR, 1, 3 },
	{ S_IFCHR, 1, 12 }, { S_IFCHR, 2, 11 }, { S_IFCHR, 0, 0 }, { S_IFCHR, 11, 1 },
};

#define KDEVS ((int)(sizeof kdevs / sizeof kdevs[0]))

static struct {
	int opens;
	int closes;
	int seeks;
	int reads;
	int tick;
	int t_open;
	int t_seek;
	int t_ctl;
	int t_ioctl;
	int first_set;
	int first_reads;
	int first_writes;
	int fd;
	int wfd;
	int seeked;
	int reap_calls;
	unsigned long long seq;
} fm;

static void fm_reset(void)
{
	memset(&fm, 0, sizeof fm);
	fm.fd = -1;
	fm.wfd = -1;
}

static void kmsg_post(int idx)
{
	const struct knoise *n = &kn[idx];
	struct kmsg_msg m;
	struct sockaddr_un addr;
	int fd;

	memset(&m, 0, sizeof m);
	m.kind = n->kind;
	m.pri = n->pri;
	m.skip = n->skip;
	m.error = n->error;
	m.len = n->len;
	memcpy(m.text, n->text, n->kind == KM_RAW ? n->len : strlen(n->text));
	snprintf(m.dict, sizeof m.dict, "%s", n->dict);
	memset(&addr, 0, sizeof addr);
	addr.sun_family = AF_UNIX;
	snprintf(addr.sun_path, sizeof addr.sun_path, "%s", KMSG_SOCK);
	fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC, 0);
	if (fd < 0)
		return;
	(void)!sendto(fd, &m, sizeof m, MSG_DONTWAIT, (struct sockaddr *)&addr, sizeof addr);
	close(fd);
}

static void kmsg_script(const char *s)
{
	char *end;
	long v;

	while (*s) {
		if (*s == '@' || isdigit((unsigned char)*s)) {
			v = strtol(s + (*s == '@'), &end, 10);
			if (*s == '@')
				usleep((useconds_t)v * 1000);
			else
				kmsg_post((int)v);
			s = end;
		} else {
			s++;
		}
	}
}

static int fake_kmsg_open(const char *path, int flags)
{
	struct sockaddr_un addr;
	int fd, p[2];

	fm.t_open = ++fm.tick;
	event("kmsg opened %s", path);
	if (strcmp(path, UL9_KMSG_PATH) || flags != (O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW))
		event("violation kmsg open %s 0x%x", path, (unsigned int)flags);
	if (ft.kopen_err) {
		errno = ft.kopen_err;
		return -1;
	}
	if (ft.kpipe) {
		if (pipe2(p, O_NONBLOCK | O_CLOEXEC) < 0)
			return -1;
		fd = p[0];
		fm.wfd = p[1];
		if (ft.kpipe == 2) {
			close(fm.wfd);
			fm.wfd = -1;
		}
	} else {
		fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
		memset(&addr, 0, sizeof addr);
		addr.sun_family = AF_UNIX;
		snprintf(addr.sun_path, sizeof addr.sun_path, "%s", KMSG_SOCK);
		unlink(KMSG_SOCK);
		if (fd < 0 || bind(fd, (struct sockaddr *)&addr, sizeof addr) < 0)
			return -1;
	}
	fm.opens++;
	fm.fd = fd;
	fm.seq = 1000;
	return fd;
}

static int fake_kmsg_fstat(int fd, struct stat *st)
{
	if (fd != fm.fd)
		event("violation kmsg fstat fd %d", fd);
	if (ft.kfstat_err) {
		errno = ft.kfstat_err;
		return -1;
	}
	memset(st, 0, sizeof *st);
	st->st_mode = kdevs[ft.kdev].mode;
	st->st_rdev = makedev(kdevs[ft.kdev].major, kdevs[ft.kdev].minor);
	return 0;
}

static off_t fake_kmsg_seek_end(int fd)
{
	int i;

	if (fd != fm.fd)
		event("violation kmsg seek fd %d", fd);
	fm.t_seek = ++fm.tick;
	fm.seeks++;
	event("kmsg seek");
	if (ft.kseek_err) {
		errno = ft.kseek_err;
		return -1;
	}
	fm.seeked = 1;
	for (i = 0; i < ft.kpre_n; i++)
		kmsg_post(ft.kpre[i]);
	return 0;
}

static ssize_t fake_kmsg_read(int fd, void *buf, size_t len)
{
	struct kmsg_msg m;
	const char *tag = "data";
	ssize_t n;
	int err = 0;

	if (!fm.first_set) {
		fm.first_set = 1;
		fm.first_reads = fk.reads;
		fm.first_writes = fk.writes;
	}
	if (fd != fm.fd || !fm.seeked || len < UL9_KMSG_RECORD_MAX)
		event("violation kmsg read fd %d seeked %d len %zu", fd, fm.seeked, len);
	fm.reads++;
	if (ft.kpipe) {
		n = read(fd, buf, len);
		err = errno;
		tag = n < 0 ? "eagain" : "eof";
	} else {
		n = recv(fd, &m, sizeof m, MSG_DONTWAIT);
		err = errno;
		if (n < 0) {
			tag = "eagain";
		} else if (m.kind == KM_ERROR) {
			n = -1;
			err = m.error;
			tag = "error";
		} else if (m.kind == KM_RAW) {
			n = (ssize_t)m.len;
			memcpy(buf, m.text, m.len);
		} else {
			fm.seq += 1 + m.skip;
			n = snprintf(buf, len, "%u,%llu,%llu,-;%s\n%s", m.pri, fm.seq, fm.seq * 1000 + 7,
				     m.text, m.dict);
		}
	}
	event("kmsg read r=%d w=%d %s", fk.reads, fk.writes, tag);
	errno = err;
	return n;
}

static int fake_kmsg_close(int fd)
{
	if (fd != fm.fd)
		event("violation kmsg close fd %d", fd);
	fm.closes++;
	event("kmsg closed");
	close(fd);
	if (fm.wfd >= 0)
		close(fm.wfd);
	fm.wfd = -1;
	fm.fd = -1;
	unlink(KMSG_SOCK);
	return 0;
}

static int child_alive(void)
{
	FILE *f = fopen("pid", "r");
	int pid = 0;

	if (!f)
		return 0;
	if (fscanf(f, "%d", &pid) != 1)
		pid = 0;
	fclose(f);
	return pid > 0 && kill(pid, 0) == 0;
}

static struct fake_control *fk_find(const char *name)
{
	int i;

	for (i = 0; i < fk.n; i++)
		if (!strcmp((const char *)fk.c[i].id.name, name))
			return &fk.c[i];
	return NULL;
}

static struct fake_control *fk_lookup(const struct snd_ctl_elem_id *id)
{
	int i;

	for (i = 0; i < fk.n; i++) {
		struct fake_control *c = &fk.c[i];

		if (id->numid ? id->numid == c->id.numid :
		    id->iface == c->id.iface && id->device == c->id.device &&
		    id->subdevice == c->id.subdevice && id->index == c->id.index &&
		    !strncmp((const char *)id->name, (const char *)c->id.name, sizeof id->name))
			return c;
	}
	errno = ENOENT;
	return NULL;
}

static int fake_card(struct snd_ctl_card_info *ci)
{
	memset(ci, 0, sizeof *ci);
	ci->card = fk.card;
	memcpy(ci->id, fk.card_id, sizeof ci->id);
	memcpy(ci->name, fk.card_name, sizeof ci->name);
	return 0;
}

static int fake_list(struct snd_ctl_elem_list *l)
{
	unsigned int n = 0;

	l->count = (unsigned int)fk.n;
	l->used = 0;
	if (!l->space)
		return 0;
	for (; n < l->space && n + l->offset < (unsigned int)fk.n; n++)
		l->pids[n] = fk.c[n + l->offset].id;
	l->used = n;
	if (ft.list_short > 0 && n > 0) {
		ft.list_short--;
		l->used = n - 1;
	}
	return 0;
}

static int fake_info(struct snd_ctl_elem_info *info)
{
	struct fake_control *c = fk_lookup(&info->id);

	if (!c)
		return -1;
	memset(info, 0, sizeof *info);
	info->id = c->id;
	info->type = c->type;
	info->access = c->access;
	info->count = c->count;
	info->value.integer.min = c->min;
	info->value.integer.max = c->max;
	return 0;
}

static int fake_read(struct snd_ctl_elem_value *v)
{
	struct fake_control *c = fk_lookup(&v->id);

	fk.reads++;
	if (ft.kinject_read && fk.reads == ft.kinject_read)
		kmsg_post(ft.kinject);
	if (!c)
		return -1;
	if (ft.fail_read_name && !strcmp(ft.fail_read_name, (const char *)c->id.name) &&
	    fk.reads > ft.fail_read_after &&
	    (!ft.fail_read_limit || fk.read_failures < ft.fail_read_limit)) {
		fk.read_failures++;
		errno = EIO;
		return -1;
	}
	v->value.integer.value[0] = c->value;
	return 0;
}

static int fake_write(struct snd_ctl_elem_value *v)
{
	struct fake_control *c = fk_lookup(&v->id);
	int n = ++fk.writes, failing, changed;

	if (!c)
		return -1;
	event("W %s=%ld", c->id.name, v->value.integer.value[0]);
	if (ft.kinject_write == n)
		kmsg_post(ft.kinject);
	if (child_alive())
		event("violation write while child alive");
	if (ft.signal_write == n)
		raise(ft.signal);
	if (ft.chmod_write == n && chmod(CHILD_FILE, 0600) < 0)
		event("violation chmod failed");
	failing = ft.fail_write && n >= ft.fail_write && n < ft.fail_write + ft.fail_count;
	changed = c->value != v->value.integer.value[0];
	if ((!failing || ft.applied) && ft.ignore_write != n)
		c->value = v->value.integer.value[0];
	if (ft.side_write == n && fk_find(ft.side_name))
		fk_find(ft.side_name)->value = 1;
	if (ft.pcm_open_write == n)
		fk.pcm[ft.pcm_target].avail = 0;
	if (ft.pcm_close_write == n)
		fk.pcm[ft.pcm_target].avail = 1;
	if (failing) {
		errno = ft.fail_errno;
		return -1;
	}
	return changed;
}

static int fake_next(int *device)
{
	int i, best = -1;

	if (ft.pcm_scan_error) {
		errno = EIO;
		return -1;
	}
	if (ft.pcm_next_force) {
		*device = ft.pcm_next_value;
		return 0;
	}
	for (i = 0; i < fk.npcm; i++)
		if (fk.pcm[i].device > *device && (best < 0 || fk.pcm[i].device < best))
			best = fk.pcm[i].device;
	*device = best;
	return 0;
}

static int fake_pcm_info(struct snd_pcm_info *info)
{
	unsigned int device = info->device, subdevice = info->subdevice;
	int i, stream = info->stream, known = 0;
	const struct fake_pcm *p = NULL;

	if (stream < 0 || stream > 1) {
		errno = EINVAL;
		return -1;
	}
	for (i = 0; i < fk.npcm; i++) {
		if (fk.pcm[i].device != (int)device)
			continue;
		known = 1;
		if (fk.pcm[i].stream == stream)
			p = &fk.pcm[i];
	}
	if (!known) {
		errno = ENXIO;
		return -1;
	}
	if (!p || !p->count) {
		errno = ENOENT;
		return -1;
	}
	if (subdevice >= p->count) {
		errno = ENXIO;
		return -1;
	}
	if (p->error) {
		errno = p->error;
		return -1;
	}
	memset(info, 0, sizeof *info);
	info->card = ft.pcm_card ? ft.pcm_card : fk.card;
	info->device = device;
	info->stream = stream;
	info->subdevice = subdevice;
	snprintf((char *)info->id, sizeof info->id, "%s", p->id);
	info->subdevices_count = p->count;
	info->subdevices_avail = p->avail;
	return 0;
}

static int fake_ioctl(int fd, unsigned long req, void *arg)
{
	(void)fd;
	if (!fm.t_ioctl)
		fm.t_ioctl = ++fm.tick;
	switch (req) {
	case SNDRV_CTL_IOCTL_CARD_INFO:
		return fake_card(arg);
	case SNDRV_CTL_IOCTL_ELEM_LIST:
		return fake_list(arg);
	case SNDRV_CTL_IOCTL_ELEM_INFO:
		return fake_info(arg);
	case SNDRV_CTL_IOCTL_ELEM_READ:
		return fake_read(arg);
	case SNDRV_CTL_IOCTL_ELEM_WRITE:
		return fake_write(arg);
	case SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE:
		return fake_next(arg);
	case SNDRV_CTL_IOCTL_PCM_INFO:
		return fake_pcm_info(arg);
	}
	event("violation unexpected ioctl 0x%lx", req);
	errno = ENOTTY;
	return -1;
}

static int fake_open(const char *path, int flags)
{
	fk.opens++;
	fk.open_flags = flags;
	fm.t_ctl = ++fm.tick;
	event("open %s %s %s", path, (flags & O_ACCMODE) == O_RDWR ? "RDWR" : "RDONLY",
	      flags & O_CLOEXEC ? "CLOEXEC" : "inheritable");
	if (strcmp(path, CTL_PATH)) {
		errno = ENOENT;
		return -1;
	}
	return open("ctl", flags | O_CREAT, 0600);
}

static int fake_text(const char *path, char *out, size_t size)
{
	if (strcmp(path, ADC_NAME_FILE) || !fk.adc_name[0]) {
		errno = ENOENT;
		return -1;
	}
	snprintf(out, size, "%s", fk.adc_name);
	return 0;
}

static int fake_link(const char *path, char *out, size_t size)
{
	const char *target = !strcmp(path, CARD_DRIVER_LINK) ? fk.card_link :
			     !strcmp(path, ADC_DRIVER_LINK) ? fk.adc_link : "";

	if (!target[0]) {
		errno = ENOENT;
		return -1;
	}
	snprintf(out, size, "%s", target);
	return 0;
}

static pid_t fake_reap(pid_t pid, int *status)
{
	long long now = now_ms();
	pid_t r;

	if (!ft.reap_first) {
		ft.reap_first = now;
		event("reap first");
	}
	if (ft.khup_reap && ++fm.reap_calls == ft.khup_reap && fm.wfd >= 0) {
		close(fm.wfd);
		fm.wfd = -1;
	}
	if (ft.reap_eintr > 0) {
		ft.reap_eintr--;
		errno = EINTR;
		return -1;
	}
	if (ft.reap_error && now - ft.reap_first >= ft.reap_error_after) {
		errno = ft.reap_error;
		return -1;
	}
	if (now - ft.reap_first < ft.reap_hold_ms)
		return 0;
	r = waitpid(pid, status, WNOHANG);
	if (r == pid && ft.kreap_on)
		kmsg_post(ft.kreap);
	return r;
}

static const struct backend fake_backend = { fake_open, fake_ioctl, fake_text, fake_link, fake_reap };

static void fake_add(const char *name, int type, unsigned int access, long min, long max,
		     long value, int required)
{
	struct fake_control *c = &fk.c[fk.n];

	memset(c, 0, sizeof *c);
	c->id.numid = (unsigned int)fk.n + 1;
	c->id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	snprintf((char *)c->id.name, sizeof c->id.name, "%s", name);
	c->type = type;
	c->count = 1;
	c->access = access;
	c->min = min;
	c->max = max;
	c->value = value;
	c->initial = value;
	c->required = required;
	fk.n++;
}

static void fake_pcm_add(int device, int stream, const char *id)
{
	struct fake_pcm *p = &fk.pcm[fk.npcm++];

	p->device = device;
	p->stream = stream;
	p->count = 1;
	p->avail = 1;
	p->error = 0;
	snprintf(p->id, sizeof p->id, "%s", id);
}

static const char *const pcm_ids[PCMS] = {
	"DLM Playback (*)", "DL2 Playback (*)", "DL3 Playback (*)", "DL6 Playback (*)",
	"UL2 Capture (*)", "UL3 Capture (*)", "UL4 Capture (*)", "UL5 Capture (*)",
	"UL8 Capture (*)", "UL9 Capture (*)", "UL10 Capture (*)", "UL1 Capture (*)",
};

static void fake_reset(void)
{
	char name[48];
	int i, ch;

	memset(&fk, 0, sizeof fk);
	memset(&ft, 0, sizeof ft);
	fm_reset();
	for (i = 0; i < ROUTES; i++)
		fake_add(route_names[i], SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 0, 1);
	fake_add("O06 I24 Switch", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 0, 0);
	fake_add("O12 I18 Switch", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 1, 0);
	fake_add("Digital Volume", SNDRV_CTL_ELEM_TYPE_INTEGER, 0x13, 0, 67, 30, 0);
	fake_add("CH5_ASI_EN Switch", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 0, 0);
	fake_add("Digital CH5 Out Volume", SNDRV_CTL_ELEM_TYPE_INTEGER, 0x13, 0, 255, 201, 0);
	for (ch = 1; ch <= 4; ch++) {
		snprintf(name, sizeof name, "CH%d_ASI_EN Switch", ch);
		fake_add(name, SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 0, 1);
		snprintf(name, sizeof name, "Digital CH%d Out Volume", ch);
		fake_add(name, SNDRV_CTL_ELEM_TYPE_INTEGER, 0x13, 0, 255, 201, 1);
		snprintf(name, sizeof name, "Analog CH%d Mic Gain Volume", ch);
		fake_add(name, SNDRV_CTL_ELEM_TYPE_INTEGER, 0x13, 0, 42, 0, 1);
	}
	snprintf(fk.card_id, sizeof fk.card_id, "mtsndcard");
	snprintf(fk.card_name, sizeof fk.card_name, "mt-snd-card");
	snprintf(fk.card_link, sizeof fk.card_link, "../../../bus/platform/drivers/mt8519-mendocino");
	snprintf(fk.adc_name, sizeof fk.adc_name, "tlv320adc5140");
	snprintf(fk.adc_link, sizeof fk.adc_link, "../../../../bus/i2c/drivers/tlv320adcx140-codec");
	for (i = 0; i < PCMS; i++)
		fake_pcm_add(i, i < PLAYBACK_PCMS ? SNDRV_PCM_STREAM_PLAYBACK : SNDRV_PCM_STREAM_CAPTURE,
			     pcm_ids[i]);
}

static void slurp(const char *path, char *buf, size_t size)
{
	int fd = open(path, O_RDONLY);
	ssize_t n = fd < 0 ? 0 : read(fd, buf, size - 1);

	if (fd >= 0)
		close(fd);
	buf[n > 0 ? n : 0] = 0;
}

static void touch(const char *path)
{
	int fd = open(path, O_WRONLY | O_CREAT, 0600);

	if (fd >= 0)
		close(fd);
}

static char child_term[256];

static void child_on_term(int sig)
{
	(void)sig;
	kmsg_script(child_term);
	_exit(143);
}

static void child_script(char *start, char *term)
{
	FILE *f = fopen("kscript", "r");

	start[0] = term[0] = 0;
	if (!f)
		return;
	if (fgets(start, 256, f))
		start[strcspn(start, "\n")] = 0;
	if (fgets(term, 256, f))
		term[strcspn(term, "\n")] = 0;
	fclose(f);
}

static int fake_child(void)
{
	char mode[32] = "", script[256];
	FILE *f = fopen("mode", "r");
	struct sigaction sa;
	sigset_t cur;
	static const int watched[] = { SIGPIPE, SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGCHLD };
	int fds = 0, blocked, defaults, lock, busy;
	size_t k;
	DIR *dir;
	struct dirent *e;
	char c;

	if (f) {
		if (!fgets(mode, sizeof mode, f))
			mode[0] = 0;
		fclose(f);
	}
	f = fopen("pid", "w");
	if (f) {
		fprintf(f, "%d\n", (int)getpid());
		fclose(f);
	}
	child_script(script, child_term);
	event("child start");
	kmsg_script(script);
	if (!strcmp(mode, "ok")) {
		puts("aggregates ok");
	} else if (!strcmp(mode, "selfcheck")) {
		dir = opendir("/proc/self/fd");
		while (dir && (e = readdir(dir)))
			if (e->d_name[0] != '.' && atoi(e->d_name) > 2 && atoi(e->d_name) != dirfd(dir))
				fds++;
		if (dir)
			closedir(dir);
		sigprocmask(SIG_BLOCK, NULL, &cur);
		blocked = sigismember(&cur, SIGHUP) + sigismember(&cur, SIGINT) +
			  sigismember(&cur, SIGQUIT) + sigismember(&cur, SIGTERM) +
			  sigismember(&cur, SIGCHLD);
		defaults = 1;
		for (k = 0; k < sizeof watched / sizeof watched[0]; k++) {
			sigaction(watched[k], NULL, &sa);
			defaults &= sa.sa_handler == SIG_DFL;
		}
		lock = open("ctl", O_RDWR);
		busy = lock >= 0 && flock(lock, LOCK_EX | LOCK_NB) < 0 && errno == EWOULDBLOCK;
		if (lock >= 0)
			close(lock);
		printf("self argc=1 env=%d fds=%d blocked=%d default=%d lock=%s stdin=%s\n",
		       environ[0] != NULL, fds, blocked, defaults, busy ? "busy" : "free",
		       read(0, &c, 1) == 0 ? "eof" : "data");
	} else if (!strcmp(mode, "fail")) {
		return 3;
	} else if (!strcmp(mode, "abort")) {
		abort();
	} else if (!strcmp(mode, "wait") || !strcmp(mode, "stubborn") || !strcmp(mode, "spam")) {
		if (!strcmp(mode, "stubborn"))
			signal(SIGTERM, SIG_IGN);
		else
			signal(SIGTERM, child_on_term);
		touch("ready");
		for (;;) {
			if (!strcmp(mode, "spam"))
				(void)!write(1, "x", 1);
			else
				sleep(1);
		}
	}
	event("child end");
	return 0;
}

static void remove_runtime_files(void)
{
	static const char *const files[] = {
		"mode", "pid", "ready", "events", "out", "err", "kscript", "kmsg.sock"
	};
	size_t i;

	for (i = 0; i < sizeof files / sizeof files[0]; i++)
		unlink(files[i]);
}

static void redirect(int target, int fd)
{
	if (fd >= 0 && fd != target) {
		dup2(fd, target);
		close(fd);
	}
}

static void dump_final(void)
{
	int i;

	for (i = 0; i < fk.n; i++)
		if (fk.c[i].value != fk.c[i].initial)
			event("final %s=%ld", fk.c[i].id.name, fk.c[i].value);
}

static const char filler[4096];

static void fill_pipe(int fd)
{
	int flags = fcntl(fd, F_GETFL);

	fcntl(fd, F_SETFL, flags | O_NONBLOCK);
	while (write(fd, filler, sizeof filler) > 0)
		;
	fcntl(fd, F_SETFL, flags);
}

static void write_kscript(const char *mode)
{
	const char *start = ft.kscript, *term = ft.kterm;
	FILE *f;

	if (!start)
		start = !strcmp(mode, "ok") || !strcmp(mode, "selfcheck") ? "0 1 2 3" : "0 1";
	if (!term)
		term = !strcmp(mode, "wait") || !strcmp(mode, "spam") ? "2 3" : "";
	f = fopen("kscript", "w");
	fprintf(f, "%s\n%s\n", start, term);
	fclose(f);
}

static void run(struct result *r, const char *arg, const char *mode, const struct opts *o)
{
	char *av[] = { "ul9-session", (char *)arg, NULL };
	int outp[2] = { -1, -1 }, errp[2] = { -1, -1 }, status = 0, leak = -1, i, rc;
	long long start, deadline;
	pid_t pid, w = 0;
	FILE *f;

	remove_runtime_files();
	f = fopen("mode", "w");
	fputs(mode, f);
	fclose(f);
	write_kscript(mode);
	if ((o->pipe_out && pipe(outp) < 0) || (o->pipe_err && pipe(errp) < 0))
		exit(2);
	if (o->fill_err && o->pipe_err)
		fill_pipe(errp[1]);
	if (o->leak)
		leak = open("/dev/null", O_RDONLY);
	start = now_ms();
	pid = fork();
	if (pid == 0) {
		if (o->pipe_out)
			close(outp[0]);
		if (o->pipe_err)
			close(errp[0]);
		redirect(0, open("mode", O_RDONLY));
		redirect(1, o->pipe_out ? outp[1] : open("out", O_WRONLY | O_CREAT | O_TRUNC, 0600));
		redirect(2, o->pipe_err ? errp[1] : open("err", O_WRONLY | O_CREAT | O_TRUNC, 0600));
		if (o->close_stdout)
			close(1);
		if (o->close_stdin)
			close(0);
		if (o->close_stderr)
			close(2);
		if (o->ign) {
			signal(SIGCHLD, SIG_IGN);
			signal(SIGHUP, SIG_IGN);
			signal(SIGINT, SIG_IGN);
			signal(SIGQUIT, SIG_IGN);
			signal(SIGTERM, SIG_IGN);
		}
		rc = ul9_session_main(2, av, &fake_backend);
		dump_final();
		_exit(rc);
	}
	if (o->pipe_out)
		close(outp[1]);
	if (o->pipe_err)
		close(errp[1]);
	if (o->hup_err && o->pipe_err) {
		close(errp[0]);
		errp[0] = -1;
	}
	if (leak >= 0)
		close(leak);
	if (o->on_ready) {
		for (i = 0; i < 500 && access("ready", F_OK); i++)
			usleep(10000);
		if (o->signal)
			kill(pid, o->signal);
		if (o->close_out) {
			close(outp[0]);
			outp[0] = -1;
		}
		if (o->close_err) {
			close(errp[0]);
			errp[0] = -1;
		}
	}
	deadline = now_ms() + 15000;
	while ((w = waitpid(pid, &status, WNOHANG)) == 0 && now_ms() < deadline)
		usleep(5000);
	if (w == 0) {
		kill(pid, SIGKILL);
		waitpid(pid, &status, 0);
		r->rc = -1;
	} else {
		r->rc = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
	}
	r->ms = now_ms() - start;
	if (outp[0] >= 0)
		close(outp[0]);
	if (errp[0] >= 0)
		close(errp[0]);
	slurp("out", r->out, sizeof r->out);
	slurp("err", r->err, sizeof r->err);
	slurp("events", r->ev, sizeof r->ev);
	r->child_alive = child_alive();
}

static void writes_of(const char *ev, char *out)
{
	const char *p;
	size_t n;

	out[0] = 0;
	for (p = ev; *p; p += n + (p[n] ? 1 : 0)) {
		n = strcspn(p, "\n");
		if (!strncmp(p, "W ", 2)) {
			strncat(out, p + 2, n - 2);
			strcat(out, ";");
		}
	}
}

static int writes_before(const char *ev, const char *marker)
{
	const char *p;
	size_t n;
	int writes = 0;

	for (p = ev; *p; p += n + (p[n] ? 1 : 0)) {
		n = strcspn(p, "\n");
		if (strlen(marker) == n && !strncmp(p, marker, n))
			return writes;
		writes += !strncmp(p, "W ", 2);
	}
	return -1;
}

static int only_steps(const char *ev)
{
	const char *p;
	size_t n, i;
	int ok = 1, known;

	for (p = ev; *p; p += n + (p[n] ? 1 : 0)) {
		n = strcspn(p, "\n");
		if (strncmp(p, "W ", 2))
			continue;
		known = 0;
		for (i = 0; i < STEPS; i++)
			known |= !strncmp(p + 2, want_steps[i], strlen(want_steps[i])) &&
				 p[2 + strlen(want_steps[i])] == '=' &&
				 (p[3 + strlen(want_steps[i])] == '0' || p[3 + strlen(want_steps[i])] == '1');
		ok &= known;
	}
	return ok;
}

static void exp_writes(char *out, int attempted, int rolled_back)
{
	int i;

	out[0] = 0;
	for (i = 0; i < attempted; i++)
		sprintf(out + strlen(out), "%s=1;", want_steps[i]);
	for (i = attempted - 1; rolled_back && i >= 0; i--)
		sprintf(out + strlen(out), "%s=0;", want_steps[i]);
}

static void expect_trial(const char *name, const struct result *r, int rc, int attempted, int child)
{
	char got[2048], want[2048];

	writes_of(r->ev, got);
	exp_writes(want, attempted, 1);
	checkf(r->rc == rc, "%s: exit %d, expected %d: %s", name, r->rc, rc, r->err);
	checkf(!strcmp(got, want), "%s: writes %s, expected %s", name, got, want);
	checkf(only_steps(r->ev), "%s: a write left the eight allowed controls", name);
	checkf(child < 0 || !!strstr(r->ev, "child start") == child, "%s: child start mismatch", name);
	checkf(!strstr(r->ev, "violation"), "%s: %s", name, strstr(r->ev, "violation") ?: "");
	checkf(!r->child_alive, "%s: child still alive after the session", name);
	if (rc != RC_RESTORE)
		checkf(!strstr(r->ev, "final "), "%s: state not restored: %s", name,
		       strstr(r->ev, "final ") ?: "");
	if (child > 0 && attempted == STEPS && rc != RC_USAGE) {
		checkf(writes_before(r->ev, "child start") == STEPS,
		       "%s: child started before all eight enables", name);
	}
}

static void quiet(int on)
{
	static int saved = -1;

	if (on) {
		saved = dup(2);
		redirect(2, open("/dev/null", O_WRONLY));
	} else if (saved >= 0) {
		redirect(2, saved);
		saved = -1;
	}
}

static int quick(const char *arg)
{
	char *av[] = { "ul9-session", (char *)arg, NULL };

	fk.writes = fk.opens = fk.reads = 0;
	fm_reset();
	return ul9_session_main(arg ? 2 : 1, av, &fake_backend);
}

static void mutate(int idx, int m)
{
	struct fake_control *c = &fk.c[idx];

	switch (m) {
	case 0:
		memmove(c, c + 1, (size_t)(fk.n - idx - 1) * sizeof *c);
		fk.n--;
		break;
	case 1:
		fk.c[fk.n] = *c;
		fk.c[fk.n].id.index = 1;
		fk.c[fk.n].id.numid = (unsigned int)fk.n + 1;
		fk.n++;
		break;
	case 2:
		c->id.iface = SNDRV_CTL_ELEM_IFACE_CARD;
		break;
	case 3:
		c->id.index = 1;
		break;
	case 4:
		c->type = c->type == SNDRV_CTL_ELEM_TYPE_BOOLEAN ? SNDRV_CTL_ELEM_TYPE_INTEGER :
								   SNDRV_CTL_ELEM_TYPE_BOOLEAN;
		break;
	case 5:
		c->count = 2;
		break;
	case 6:
		c->access |= SNDRV_CTL_ELEM_ACCESS_LOCK;
		break;
	case 7:
		c->access &= ~(unsigned int)SNDRV_CTL_ELEM_ACCESS_WRITE;
		break;
	case 8:
		c->min += 1;
		break;
	case 9:
		c->max += 1;
		break;
	case 10:
		c->value += 1;
		break;
	case 11:
		ft.fail_read_name = (const char *)c->id.name;
		ft.fail_read_after = 0;
		break;
	}
}

#define MUTATIONS 12

static void test_tables(void)
{
	int before = passed, i, j, steps_in_table = 0;
	char mixer[3];

	checkf(PCMS == 12 && PLAYBACK_PCMS == 4 && UL9_DEVICE == 9 && !strcmp(UL9_PCM_ID, "UL9 Capture (*)"),
	       "pcm topology constants changed");
	checkf(sizeof route_names / sizeof route_names[0] == 112, "route table has %zu entries",
	       sizeof route_names / sizeof route_names[0]);
	for (i = 0; i < ROUTES; i++) {
		unsigned int out;

		checkf(target_route(route_names[i]), "%s is not a target route name", route_names[i]);
		memcpy(mixer, route_names[i] + 1, 2);
		mixer[2] = 0;
		out = (unsigned int)atoi(mixer);
		checkf(out == 4 || out == 5 || (out >= 26 && out <= 41), "%s outside O04, O05, O26..O41",
		       route_names[i]);
		for (j = i + 1; j < ROUTES; j++)
			checkf(strcmp(route_names[i], route_names[j]), "duplicate %s", route_names[i]);
	}
	for (i = 0; i < STEPS; i++) {
		checkf(!strcmp(step_names[i], want_steps[i]), "step %d is %s", i, step_names[i]);
		for (j = 0; j < ROUTES; j++)
			steps_in_table += !strcmp(step_names[i], route_names[j]);
		checkf(strncmp(step_names[i], "O30", 3) && strncmp(step_names[i], "O31", 3) &&
		       strncmp(step_names[i], "O04", 3) && strncmp(step_names[i], "O05", 3),
		       "step %s touches a forbidden output", step_names[i]);
	}
	checkf(steps_in_table == 4, "four route steps are in the route table, found %d", steps_in_table);
	for (j = 0; j < ROUTES; j++)
		checkf(strcmp(route_names[j], "O28 I40 Switch") && strcmp(route_names[j], "O29 I41 Switch"),
		       "never registered route %s is in the table", route_names[j]);
	fake_reset();
	for (i = 0, j = 0; i < fk.n; i++)
		j += fk.c[i].required;
	checkf(j == CONTROLS && CONTROLS == 124, "%d required controls", j);
	section("tables", before);
}

static void test_usage(void)
{
	int before = passed;
	char *none[] = { "ul9-session", NULL };
	char *two[] = { "ul9-session", "check", "extra", NULL };
	char *empty[] = { "ul9-session", "", NULL };
	char *upper[] = { "ul9-session", "TRIAL", NULL };
	char *flag[] = { "ul9-session", "--trial", NULL };
	char *padded[] = { "ul9-session", "check ", NULL };

	quiet(1);
	fake_reset();
	checkf(ul9_session_main(1, none, &fake_backend) == RC_USAGE, "no arguments");
	checkf(ul9_session_main(3, two, &fake_backend) == RC_USAGE, "extra argument");
	checkf(ul9_session_main(2, empty, &fake_backend) == RC_USAGE, "empty argument");
	checkf(ul9_session_main(2, upper, &fake_backend) == RC_USAGE, "upper-case argument");
	checkf(ul9_session_main(2, flag, &fake_backend) == RC_USAGE, "flag argument");
	checkf(ul9_session_main(2, padded, &fake_backend) == RC_USAGE, "padded argument");
	quiet(0);
	checkf(fk.opens == 0 && fk.writes == 0 && fk.reads == 0, "usage refusal touched the backend");
	section("usage", before);
}

static void test_check_ok(void)
{
	int before = passed;

	quiet(1);
	fake_reset();
	checkf(quick("check") == RC_OK, "check on the baseline");
	checkf(fk.writes == 0 && fk.opens == 1, "check wrote %d times, opened %d times", fk.writes, fk.opens);
	checkf((fk.open_flags & O_ACCMODE) == O_RDONLY && (fk.open_flags & O_CLOEXEC),
	       "check open flags 0x%x", fk.open_flags);
	fake_reset();
	ft.list_short = 1;
	checkf(quick("check") == RC_OK, "one short list is retried");
	fake_reset();
	ft.list_short = 3;
	checkf(quick("check") == RC_REFUSED && fk.writes == 0, "an unstable list is refused");
	fake_reset();
	fake_add("O06 I99 Switch", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 1, 0);
	fake_add("O42 I01 Switch", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 1, 0);
	fake_add("O26 I42 Switch ", SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 1, 0);
	checkf(quick("check") == RC_OK, "extra controls outside the target mixers are allowed");
	quiet(0);
	section("check ok", before);
}

static void test_unexpected_routes(void)
{
	static const char *const names[] = {
		"O28 I40 Switch", "O29 I41 Switch", "O04 I42 Switch", "O41 I99 Switch", "O35 I60 Switch",
	};
	size_t i;
	int before = passed;

	quiet(1);
	for (i = 0; i < sizeof names / sizeof names[0]; i++) {
		fake_reset();
		fake_add(names[i], SNDRV_CTL_ELEM_TYPE_BOOLEAN, 0x3, 0, 1, 0, 0);
		checkf(quick("check") == RC_REFUSED && fk.writes == 0, "unexpected route %s accepted", names[i]);
	}
	quiet(0);
	section("unexpected routes", before);
}

static void test_mutations(void)
{
	int before = passed, idx, m, base;

	quiet(1);
	fake_reset();
	base = fk.n;
	for (idx = 0; idx < base; idx++) {
		for (m = 0; m < MUTATIONS; m++) {
			fake_reset();
			if (!fk.c[idx].required)
				continue;
			mutate(idx, m);
			checkf(quick("check") == RC_REFUSED && fk.writes == 0, "control %d mutation %d accepted", idx, m);
		}
	}
	quiet(0);
	section("per-control mutations", before);
}

static void test_identity_and_pcm(void)
{
	static const char *const bad_ids[] = { "mt-snd-card", "MTSNDCARD", "mtsndcard_1", "mtsndcar", "" };
	static const char *const bad_names[] = { "mtsndcard", "mt-snd-card2", "MT-SND-CARD", "" };
	static const char *const bad_pcm_ids[] = {
		"UL9 Capture", "UL10 Capture (*)", "UL9 Capture (*) ", "ul9 capture (*)", "UL9 Playback (*)", ""
	};
	static const int extra[] = { 12, 13, 31 };
	int before = passed, i, j, stream;

	quiet(1);
	fake_reset();
	checkf(quick("check") == RC_OK, "baseline identity");
	fake_reset();
	fk.card = 1;
	checkf(quick("check") == RC_REFUSED, "card 1");
	for (i = 0; i < (int)(sizeof bad_ids / sizeof bad_ids[0]); i++) {
		fake_reset();
		snprintf(fk.card_id, sizeof fk.card_id, "%s", bad_ids[i]);
		checkf(quick("check") == RC_REFUSED, "card id %s", bad_ids[i]);
	}
	for (i = 0; i < (int)(sizeof bad_names / sizeof bad_names[0]); i++) {
		fake_reset();
		snprintf(fk.card_name, sizeof fk.card_name, "%s", bad_names[i]);
		checkf(quick("check") == RC_REFUSED, "card name %s", bad_names[i]);
	}
	fake_reset();
	snprintf(fk.card_link, sizeof fk.card_link, "../drivers/snd_aloop");
	checkf(quick("check") == RC_REFUSED, "card driver");
	fake_reset();
	fk.card_link[0] = 0;
	checkf(quick("check") == RC_REFUSED, "card driver link missing");
	fake_reset();
	snprintf(fk.adc_name, sizeof fk.adc_name, "tlv320adc5120");
	checkf(quick("check") == RC_REFUSED, "adc5120 is not adc5140");
	fake_reset();
	fk.adc_name[0] = 0;
	checkf(quick("check") == RC_REFUSED, "adc name missing");
	fake_reset();
	snprintf(fk.adc_link, sizeof fk.adc_link, "../drivers/ak5704");
	checkf(quick("check") == RC_REFUSED, "adc driver");
	fake_reset();
	fk.adc_link[0] = 0;
	checkf(quick("check") == RC_REFUSED, "adc driver link missing");
	for (i = 0; i < PCMS; i++) {
		stream = i < PLAYBACK_PCMS ? SNDRV_PCM_STREAM_CAPTURE : SNDRV_PCM_STREAM_PLAYBACK;
		fake_reset();
		checkf(fk.pcm[i].device == i && fk.pcm[i].stream != stream, "fake pcm %d layout", i);
		fk.pcm[i].avail = 0;
		checkf(quick("check") == RC_REFUSED, "open pcm %d", i);
		fake_reset();
		fk.pcm[i].error = EIO;
		checkf(quick("check") == RC_REFUSED, "pcm %d info error", i);
		fake_reset();
		fk.pcm[i].count = fk.pcm[i].avail = 2;
		checkf(quick("check") == RC_REFUSED, "pcm %d with two subdevices", i);
		fake_reset();
		fk.pcm[i].count = 2;
		checkf(quick("check") == RC_REFUSED, "pcm %d with one of two subdevices free", i);
		fake_reset();
		ft.pcm_card = 1;
		checkf(quick("check") == RC_REFUSED, "pcm %d reported by another card", i);
		fake_reset();
		fk.pcm[i].count = 0;
		checkf(quick("check") == RC_REFUSED, "pcm %d without subdevices", i);
		fake_reset();
		memmove(&fk.pcm[i], &fk.pcm[i + 1], (size_t)(fk.npcm - i - 1) * sizeof fk.pcm[0]);
		fk.npcm--;
		checkf(quick("check") == RC_REFUSED, "pcm %d missing", i);
		fake_reset();
		fake_pcm_add(i, stream, "extra");
		checkf(quick("check") == RC_REFUSED, "pcm %d with the other direction too", i);
	}
	for (i = 0; i < (int)(sizeof extra / sizeof extra[0]); i++)
		for (stream = 0; stream < 2; stream++) {
			fake_reset();
			fake_pcm_add(extra[i], stream, "extra");
			checkf(quick("check") == RC_REFUSED, "extra pcm %d stream %d", extra[i], stream);
		}
	for (i = 0; i < (int)(sizeof bad_pcm_ids / sizeof bad_pcm_ids[0]); i++) {
		fake_reset();
		snprintf(fk.pcm[UL9_DEVICE].id, sizeof fk.pcm[0].id, "%s", bad_pcm_ids[i]);
		checkf(quick("check") == RC_REFUSED, "ul9 identity %s", bad_pcm_ids[i]);
	}
	fake_reset();
	snprintf(fk.pcm[3].id, sizeof fk.pcm[3].id, "anything");
	checkf(quick("check") == RC_OK, "only the ul9 identity is compared");
	for (j = -2; j <= PCMS + 1; j++) {
		fake_reset();
		ft.pcm_next_force = 1;
		ft.pcm_next_value = j;
		checkf(quick("check") == RC_REFUSED, "pcm scan stuck on %d", j);
	}
	fake_reset();
	ft.pcm_scan_error = 1;
	checkf(quick("check") == RC_REFUSED, "pcm scan error");
	fake_reset();
	fk.npcm = 0;
	checkf(quick("check") == RC_REFUSED, "no pcm at all");
	checkf(fk.writes == 0, "identity refusals wrote");
	quiet(0);
	section("identity and pcm", before);
}

static void test_trusted_exec(void)
{
	int before = passed;
	static const mode_t bad[] = { 0770, 0777, 04700, 0600 };
	size_t i;

	quiet(1);
	fake_reset();
	checkf(chmod(".", 0750) == 0 && quick("check") == RC_REFUSED && fk.opens == 0, "group-readable cwd");
	checkf(chmod(".", 0755) == 0 && quick("check") == RC_REFUSED && fk.opens == 0, "world-readable cwd");
	checkf(chmod(".", 0700) == 0 && quick("check") == RC_OK, "private cwd");
	for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
		checkf(chmod(CHILD_FILE, bad[i]) == 0 && quick("check") == RC_REFUSED && fk.opens == 0,
		       "child mode %o", (unsigned int)bad[i]);
	}
	chmod(CHILD_FILE, 0700);
	checkf(link(CHILD_FILE, "hardlink") == 0 && quick("check") == RC_REFUSED && fk.opens == 0, "hard link");
	unlink("hardlink");
	checkf(rename(CHILD_FILE, "moved") == 0 && quick("check") == RC_REFUSED && fk.opens == 0, "missing child");
	checkf(symlink("moved", CHILD_FILE) == 0 && quick("check") == RC_REFUSED && fk.opens == 0, "symlinked child");
	unlink(CHILD_FILE);
	checkf(rename("moved", CHILD_FILE) == 0 && quick("check") == RC_OK, "restored child");
	quiet(0);
	section("trusted cwd and child", before);
}

static void test_trial_basics(void)
{
	struct result r;
	struct opts leak = { .leak = 1 };
	int before = passed;
	char want[256];

	fake_reset();
	run(&r, "trial", "ok", &plain);
	expect_trial("happy path", &r, RC_OK, STEPS, 1);
	checkf(!strcmp(r.out, "aggregates ok\n"), "child output %s", r.out);
	checkf(strstr(r.ev, "open /dev/snd/controlC0 RDWR CLOEXEC") != NULL, "trial open flags: %s", r.ev);
	checkf(strstr(r.err, "result=ok restore=verified writes=16 signal=0") != NULL, "summary: %s", r.err);
	checkf(writes_before(r.ev, "child end") == STEPS, "child ended before the rollback");

	fake_reset();
	run(&r, "trial", "selfcheck", &leak);
	snprintf(want, sizeof want, "self argc=1 env=0 fds=0 blocked=0 default=1 lock=busy stdin=eof\n");
	checkf(!strcmp(r.out, want), "child environment: %s", r.out);
	expect_trial("selfcheck", &r, RC_OK, STEPS, 1);

	fake_reset();
	fk.c[fk.n - 1].value = fk.c[fk.n - 1].initial = 1;
	run(&r, "trial", "ok", &plain);
	expect_trial("baseline mismatch", &r, RC_REFUSED, 0, 0);
	checkf(strstr(r.err, "result=refused writes=0") != NULL, "refusal summary: %s", r.err);

	fake_reset();
	chmod(".", 0755);
	run(&r, "trial", "ok", &plain);
	chmod(".", 0700);
	expect_trial("untrusted cwd", &r, RC_REFUSED, 0, 0);
	checkf(!strstr(r.ev, "open "), "device opened despite an untrusted cwd");

	fake_reset();
	run(&r, "trial", "ok", &(struct opts){ .close_stdout = 1 });
	expect_trial("closed stdout", &r, RC_REFUSED, 0, 0);
	checkf(!strstr(r.ev, "open "), "device opened with stdout closed");

	fake_reset();
	run(&r, "check", "ok", &plain);
	expect_trial("check mode", &r, RC_OK, 0, 0);
	checkf(strstr(r.ev, "open /dev/snd/controlC0 RDONLY CLOEXEC") != NULL, "check open flags: %s", r.ev);
	section("trial basics", before);
}

static void test_enable_failures(void)
{
	struct result r;
	int before = passed, k, applied;
	char name[64];

	for (k = 1; k <= STEPS; k++) {
		for (applied = 0; applied <= 1; applied++) {
			fake_reset();
			ft.fail_write = k;
			ft.fail_count = 1;
			ft.fail_errno = EIO;
			ft.applied = applied;
			run(&r, "trial", "ok", &plain);
			snprintf(name, sizeof name, "write %d fails, applied %d", k, applied);
			expect_trial(name, &r, RC_FAILED, k, 0);
		}
		fake_reset();
		ft.ignore_write = k;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "write %d ignored", k);
		expect_trial(name, &r, RC_FAILED, k, 0);
	}
	fake_reset();
	ft.fail_read_name = "CH1_ASI_EN Switch";
	ft.fail_read_after = CONTROLS;
	ft.fail_read_limit = 1;
	run(&r, "trial", "ok", &plain);
	expect_trial("one readback read fails", &r, RC_FAILED, 1, 0);
	fake_reset();
	ft.fail_read_name = "CH1_ASI_EN Switch";
	ft.fail_read_after = CONTROLS;
	run(&r, "trial", "ok", &plain);
	expect_trial("readback reads keep failing", &r, RC_RESTORE, 1, 0);
	fake_reset();
	ft.side_write = 5;
	ft.side_name = "O30 I40 Switch";
	run(&r, "trial", "ok", &plain);
	expect_trial("side effect on O30", &r, RC_RESTORE, STEPS, 0);
	checkf(strstr(r.ev, "final O30 I40 Switch=1") != NULL, "side effect not reported as left behind");
	fake_reset();
	ft.side_write = 2;
	ft.side_name = "Digital CH1 Out Volume";
	run(&r, "trial", "ok", &plain);
	expect_trial("side effect on a volume", &r, RC_RESTORE, STEPS, 0);
	section("enable failures", before);
}

static void restore_failed(const char *name, const struct result *r)
{
	checkf(strstr(r->err, "result=failed restore=FAILED") != NULL && !strstr(r->err, "result=ok"),
	       "%s: restore failure reported as: %s", name, r->err);
}

static void test_rollback_failures(void)
{
	struct result r;
	int before = passed, from;

	for (from = 9; from <= 16; from++) {
		fake_reset();
		ft.fail_write = from;
		ft.fail_count = 1;
		ft.fail_errno = EIO;
		run(&r, "trial", "ok", &plain);
		expect_trial("one rollback write fails", &r, RC_RESTORE, STEPS, 1);
		checkf(strstr(r.err, "restore=FAILED") != NULL, "restore failure not reported: %s", r.err);
		restore_failed("one rollback write fails", &r);
		fake_reset();
		ft.ignore_write = from;
		run(&r, "trial", "ok", &plain);
		expect_trial("one rollback write ignored", &r, RC_RESTORE, STEPS, 1);
		restore_failed("one rollback write ignored", &r);
	}
	fake_reset();
	ft.fail_write = 9;
	ft.fail_count = 8;
	ft.fail_errno = EIO;
	run(&r, "trial", "ok", &plain);
	expect_trial("every rollback write fails", &r, RC_RESTORE, STEPS, 1);
	restore_failed("every rollback write fails", &r);
	fake_reset();
	ft.fail_write = 9;
	ft.fail_count = 1;
	ft.fail_errno = EIO;
	ft.applied = 1;
	run(&r, "trial", "ok", &plain);
	expect_trial("rollback write applied but reported failed", &r, RC_RESTORE, STEPS, 1);
	restore_failed("rollback write applied but reported failed", &r);
	fake_reset();
	ft.fail_write = 9;
	ft.fail_count = 1;
	ft.fail_errno = EIO;
	run(&r, "trial", "fail", &plain);
	expect_trial("child fails and rollback fails", &r, RC_RESTORE, STEPS, 1);
	restore_failed("child fails and rollback fails", &r);
	fake_reset();
	ft.fail_read_name = "O26 I42 Switch";
	ft.fail_read_after = 2 * CONTROLS + STEPS;
	run(&r, "trial", "ok", &plain);
	expect_trial("rollback verification cannot read", &r, RC_RESTORE, STEPS, 1);
	restore_failed("rollback verification cannot read", &r);
	checkf(strstr(r.err, "restore verification failed") != NULL, "verification failure not named: %s", r.err);
	section("rollback failures", before);
}

static void test_child_outcomes(void)
{
	struct result r;
	int before = passed;

	fake_reset();
	run(&r, "trial", "fail", &plain);
	expect_trial("child exits 3", &r, RC_FAILED, STEPS, 1);
	checkf(strstr(r.err, "exited with status 3") != NULL, "child status: %s", r.err);
	fake_reset();
	run(&r, "trial", "abort", &plain);
	expect_trial("child aborts", &r, RC_FAILED, STEPS, 1);
	fake_reset();
	ft.chmod_write = STEPS;
	run(&r, "trial", "ok", &plain);
	expect_trial("child cannot be executed", &r, RC_FAILED, STEPS, 0);
	chmod(CHILD_FILE, 0700);
	fake_reset();
	run(&r, "trial", "wait", &plain);
	expect_trial("child runs past the limit", &r, RC_FAILED, STEPS, 1);
	checkf(strstr(r.err, "exceeded") != NULL && r.ms >= CHILD_LIMIT_MS, "limit message: %s", r.err);
	fake_reset();
	run(&r, "trial", "stubborn", &plain);
	expect_trial("child ignores SIGTERM", &r, RC_FAILED, STEPS, 1);
	checkf(r.ms >= CHILD_LIMIT_MS + TERM_GRACE_MS, "killed after %lld ms", r.ms);
	section("child outcomes", before);
}

static void test_signals(void)
{
	static const int sigs[] = { SIGHUP, SIGINT, SIGQUIT, SIGTERM };
	struct result r;
	struct opts o = { .on_ready = 1 };
	int before = passed, i;
	char name[64], text[64];

	for (i = 0; i < (int)(sizeof sigs / sizeof sigs[0]); i++) {
		fake_reset();
		o.signal = sigs[i];
		run(&r, "trial", "wait", &o);
		snprintf(name, sizeof name, "signal %d while the child runs", sigs[i]);
		expect_trial(name, &r, RC_FAILED, STEPS, 1);
		snprintf(text, sizeof text, "stopped by signal %d", sigs[i]);
		checkf(strstr(r.err, text) != NULL && !strstr(r.err, "exceeded") && r.ms < CHILD_LIMIT_MS,
		       "%s: %s", name, r.err);
		fake_reset();
		run(&r, "trial", "stubborn", &o);
		snprintf(name, sizeof name, "signal %d with a stubborn child", sigs[i]);
		expect_trial(name, &r, RC_FAILED, STEPS, 1);
	}
	fake_reset();
	ft.signal_write = 3;
	ft.signal = SIGINT;
	run(&r, "trial", "ok", &plain);
	expect_trial("signal during the enables", &r, RC_FAILED, 3, 0);
	fake_reset();
	ft.signal_write = 3;
	ft.signal = SIGQUIT;
	run(&r, "trial", "ok", &plain);
	expect_trial("quit during the enables", &r, RC_FAILED, 3, 0);
	checkf(strstr(r.err, "stopped by signal 3") != NULL, "quit not reported: %s", r.err);
	fake_reset();
	ft.signal_write = STEPS;
	ft.signal = SIGTERM;
	run(&r, "trial", "ok", &plain);
	expect_trial("signal after the last enable", &r, RC_FAILED, STEPS, 0);
	fake_reset();
	ft.signal_write = STEPS + 1;
	ft.signal = SIGHUP;
	run(&r, "trial", "ok", &plain);
	expect_trial("signal during the rollback", &r, RC_FAILED, STEPS, 1);
	checkf(strstr(r.err, "restore=verified") != NULL, "rollback was interrupted: %s", r.err);
	section("signals", before);
}

static void test_output_disconnect(void)
{
	struct result r;
	struct opts o = { .on_ready = 1, .pipe_out = 1, .close_out = 1 };
	int before = passed;

	fake_reset();
	run(&r, "trial", "wait", &o);
	expect_trial("stdout disconnects", &r, RC_FAILED, STEPS, 1);
	checkf(strstr(r.err, "output disconnected") != NULL, "disconnect message: %s", r.err);
	fake_reset();
	run(&r, "trial", "spam", &o);
	expect_trial("stdout disconnects while the child writes", &r, RC_FAILED, STEPS, 1);
	fake_reset();
	o = (struct opts){ .on_ready = 1, .pipe_err = 1, .close_err = 1 };
	run(&r, "trial", "wait", &o);
	expect_trial("stderr disconnects", &r, RC_FAILED, STEPS, 1);
	section("output disconnect", before);
}

static void test_parent_killed(void)
{
	struct result r;
	struct opts o = { .on_ready = 1, .signal = SIGKILL };
	char want[2048], got[2048];
	int before = passed, i;

	fake_reset();
	run(&r, "trial", "wait", &o);
	for (i = 0; i < 200 && child_alive(); i++)
		usleep(10000);
	checkf(r.rc == 128 + SIGKILL, "killed session exit %d", r.rc);
	checkf(!child_alive(), "child outlived its killed parent");
	writes_of(r.ev, got);
	exp_writes(want, STEPS, 0);
	checkf(!strcmp(got, want), "a killed session wrote %s", got);
	checkf(!strstr(r.ev, "violation"), "violation after SIGKILL");
	section("parent killed", before);
}

static int count_of(const char *text, const char *needle)
{
	int n = 0;

	for (; (text = strstr(text, needle)); text += strlen(needle))
		n++;
	return n;
}

static int pcm_query(struct snd_pcm_info *info, unsigned int device, int stream, unsigned int subdevice)
{
	memset(info, 0, sizeof *info);
	info->device = device;
	info->stream = stream;
	info->subdevice = subdevice;
	return fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_INFO, info);
}

static void test_fake_semantics(void)
{
	struct snd_pcm_info info;
	struct snd_ctl_elem_value v;
	int before = passed, device, i;

	fake_reset();
	device = -1;
	for (i = 0; i < PCMS; i++)
		checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &device) == 0 && device == i,
		       "next device %d, got %d", i, device);
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &device) == 0 && device == -1,
	       "next after the last is %d", device);
	device = 3;
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &device) == 0 && device == 4, "strictly greater");
	device = 100;
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &device) == 0 && device == -1, "past the end");
	device = -7;
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &device) == 0 && device == 0, "before the start");
	checkf(pcm_query(&info, UL9_DEVICE, SNDRV_PCM_STREAM_CAPTURE, 0) == 0 && info.card == 0 &&
	       info.device == UL9_DEVICE && info.stream == SNDRV_PCM_STREAM_CAPTURE && info.subdevice == 0 &&
	       info.subdevices_count == 1 && info.subdevices_avail == 1 &&
	       !strcmp((const char *)info.id, UL9_PCM_ID) && !info.name[0], "ul9 capture info");
	checkf(pcm_query(&info, UL9_DEVICE, SNDRV_PCM_STREAM_PLAYBACK, 0) < 0 && errno == ENOENT,
	       "missing stream is ENOENT");
	checkf(pcm_query(&info, 0, SNDRV_PCM_STREAM_CAPTURE, 0) < 0 && errno == ENOENT,
	       "playback-only device has no capture");
	checkf(pcm_query(&info, PCMS, SNDRV_PCM_STREAM_PLAYBACK, 0) < 0 && errno == ENXIO,
	       "missing device is ENXIO");
	checkf(pcm_query(&info, UL9_DEVICE, SNDRV_PCM_STREAM_CAPTURE, 1) < 0 && errno == ENXIO,
	       "missing subdevice is ENXIO");
	checkf(pcm_query(&info, UL9_DEVICE, 2, 0) < 0 && errno == EINVAL, "stream 2 is EINVAL");
	checkf(pcm_query(&info, UL9_DEVICE, -1, 0) < 0 && errno == EINVAL, "stream -1 is EINVAL");
	fk.pcm[UL9_DEVICE].avail = 0;
	checkf(pcm_query(&info, UL9_DEVICE, SNDRV_PCM_STREAM_CAPTURE, 0) == 0 && info.subdevices_avail == 0 &&
	       info.subdevices_count == 1, "an open stream reports no free subdevice");
	memset(&v, 0, sizeof v);
	set_id(&v.id, "O26 I42 Switch");
	v.value.integer.value[0] = 1;
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_ELEM_WRITE, &v) == 1, "a changing write returns 1");
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_ELEM_WRITE, &v) == 0, "an unchanged write returns 0");
	set_id(&v.id, "O99 I99 Switch");
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_ELEM_WRITE, &v) < 0 && errno == ENOENT, "write to a missing control");
	checkf(fake_ioctl(0, SNDRV_CTL_IOCTL_ELEM_READ, &v) < 0 && errno == ENOENT, "read of a missing control");
	remove_runtime_files();
	section("fake ioctl semantics", before);
}

static void test_pcm_recheck(void)
{
	struct result r;
	int before = passed, n;

	for (n = 1; n <= STEPS; n++) {
		fake_reset();
		ft.pcm_target = UL9_DEVICE;
		ft.pcm_open_write = n;
		ft.pcm_close_write = STEPS + 1;
		run(&r, "trial", "ok", &plain);
		expect_trial("pcm opened during the enables", &r, RC_FAILED, STEPS, 0);
		checkf(strstr(r.err, "restore=verified") != NULL, "pcm opened at write %d: %s", n, r.err);
	}
	fake_reset();
	ft.pcm_target = 0;
	ft.pcm_open_write = STEPS + 4;
	run(&r, "trial", "ok", &plain);
	expect_trial("pcm opened during the rollback", &r, RC_RESTORE, STEPS, 1);
	restore_failed("pcm opened during the rollback", &r);
	section("pcm rechecks", before);
}

static long long cpu_ms(void)
{
	struct rusage ru;

	getrusage(RUSAGE_CHILDREN, &ru);
	return (ru.ru_utime.tv_sec + ru.ru_stime.tv_sec) * 1000LL +
	       (ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) / 1000;
}

static void test_reaping(void)
{
	struct result r;
	char want[2048], got[2048];
	long long cpu;
	int before = passed, i, hold = CHILD_LIMIT_MS + TERM_GRACE_MS + KILL_WAIT_MS + 1200;

	fake_reset();
	ft.reap_eintr = 5;
	run(&r, "trial", "ok", &plain);
	expect_trial("interrupted waits are retried", &r, RC_OK, STEPS, 1);

	fake_reset();
	ft.reap_hold_ms = hold;
	cpu = cpu_ms();
	run(&r, "trial", "stubborn", &plain);
	cpu = cpu_ms() - cpu;
	expect_trial("late reap after the kill deadline", &r, RC_FAILED, STEPS, 1);
	checkf(r.ms >= hold, "rollback finished after %lld ms, before the child was reaped", r.ms);
	checkf(cpu < 400, "waiting for the reap used %lld ms of cpu", cpu);
	checkf(count_of(r.err, "result=") == 2 && strstr(r.err, "restore=unconfirmed") != NULL &&
	       strstr(r.err, "restore=verified") != NULL &&
	       strstr(r.err, "restore=unconfirmed") < strstr(r.err, "restore=verified") &&
	       !strstr(r.err, "result=ok"), "late reap report: %s", r.err);

	fake_reset();
	ft.reap_hold_ms = 100000;
	ft.reap_error = ECHILD;
	ft.reap_error_after = hold - 300;
	run(&r, "trial", "stubborn", &plain);
	writes_of(r.ev, got);
	exp_writes(want, STEPS, 0);
	checkf(r.rc == RC_RESTORE, "lost child after the kill deadline: exit %d", r.rc);
	checkf(!strcmp(got, want), "writes after a lost child: %s", got);
	checkf(count_of(r.err, "result=") == 2 && strstr(r.err, "restore=unconfirmed") != NULL &&
	       strstr(r.err, "restore=unknown") != NULL &&
	       strstr(r.err, "restore=unconfirmed") < strstr(r.err, "restore=unknown") &&
	       !strstr(r.err, "verified") && !strstr(r.err, "result=ok"), "lost child report: %s", r.err);
	checkf(!strstr(r.ev, "violation"), "violation: %s", strstr(r.ev, "violation") ?: "");
	for (i = 0; i < 200 && child_alive(); i++)
		usleep(10000);
	checkf(!child_alive(), "stubborn child outlived the lost session");

	fake_reset();
	ft.reap_error = ECHILD;
	run(&r, "trial", "wait", &plain);
	writes_of(r.ev, got);
	checkf(r.rc == RC_RESTORE, "immediately lost child: exit %d", r.rc);
	checkf(!strcmp(got, want), "writes after an immediately lost child: %s", got);
	checkf(strstr(r.err, "restore=unknown") != NULL && !strstr(r.err, "unconfirmed") &&
	       !strstr(r.err, "result=ok") && !strstr(r.err, "verified"), "report: %s", r.err);
	for (i = 0; i < 200 && child_alive(); i++)
		usleep(10000);
	checkf(!child_alive(), "child outlived the lost session");
	section("reaping", before);
}

static void test_lock(void)
{
	struct result r;
	int before = passed, fd, probe;

	fake_reset();
	fd = open("ctl", O_RDWR | O_CREAT, 0600);
	checkf(fd >= 0 && flock(fd, LOCK_EX | LOCK_NB) == 0, "test lock");
	run(&r, "trial", "ok", &plain);
	expect_trial("trial while another session holds the lock", &r, RC_REFUSED, 0, 0);
	checkf(strstr(r.err, "cannot lock") != NULL && strstr(r.err, "result=refused writes=0") != NULL,
	       "lock refusal: %s", r.err);
	run(&r, "check", "ok", &plain);
	expect_trial("check ignores the lock", &r, RC_OK, 0, 0);
	flock(fd, LOCK_UN);
	checkf(flock(fd, LOCK_SH | LOCK_NB) == 0, "test shared lock");
	run(&r, "trial", "ok", &plain);
	expect_trial("trial while a shared lock is held", &r, RC_REFUSED, 0, 0);
	close(fd);
	run(&r, "trial", "ok", &plain);
	expect_trial("trial after the lock is gone", &r, RC_OK, STEPS, 1);
	probe = open("ctl", O_RDWR);
	checkf(probe >= 0 && flock(probe, LOCK_EX | LOCK_NB) == 0, "lock still held after the session");
	if (probe >= 0)
		close(probe);
	section("lock", before);
}

static void test_inherited_state(void)
{
	static const int sigs[] = { SIGHUP, SIGINT, SIGQUIT, SIGTERM };
	struct result r;
	struct opts ign = { .ign = 1, .leak = 1 };
	struct opts stop = { .ign = 1, .on_ready = 1 };
	int before = passed, i;
	char text[64];

	fake_reset();
	run(&r, "trial", "selfcheck", &ign);
	expect_trial("selfcheck with ignored signals inherited", &r, RC_OK, STEPS, 1);
	checkf(!strcmp(r.out, "self argc=1 env=0 fds=0 blocked=0 default=1 lock=busy stdin=eof\n"),
	       "child environment: %s", r.out);
	fake_reset();
#ifndef UL9_ASSIST
	fail_close_range = 1;
	run(&r, "trial", "selfcheck", &ign);
	fail_close_range = 0;
	expect_trial("cannot close inherited descriptors", &r, RC_FAILED, STEPS, 0);
	checkf(strstr(r.err, "exited with status 127") != NULL && !r.out[0],
	       "child must not execute after close failure");
	fake_reset();
#endif
	run(&r, "trial", "fail", &ign);
	expect_trial("exit status with SIGCHLD ignored", &r, RC_FAILED, STEPS, 1);
	checkf(strstr(r.err, "exited with status 3") != NULL, "child status: %s", r.err);
	fake_reset();
	run(&r, "trial", "stubborn", &ign);
	expect_trial("kill path with SIGCHLD ignored", &r, RC_FAILED, STEPS, 1);
	for (i = 0; i < (int)(sizeof sigs / sizeof sigs[0]); i++) {
		fake_reset();
		stop.signal = sigs[i];
		run(&r, "trial", "wait", &stop);
		expect_trial("ignored signal still stops the session", &r, RC_FAILED, STEPS, 1);
		snprintf(text, sizeof text, "stopped by signal %d", sigs[i]);
		checkf(strstr(r.err, text) != NULL && r.ms < CHILD_LIMIT_MS, "signal %d: %s", sigs[i], r.err);
	}
	section("inherited signal state", before);
}

struct evlog {
	char text[TEXT_MAX];
	const char *line[1024];
	int n;
};

static struct evlog evl;

static void ev_parse(const char *ev)
{
	char *p;

	snprintf(evl.text, sizeof evl.text, "%s", ev);
	evl.n = 0;
	for (p = evl.text; *p && evl.n < 1024;) {
		evl.line[evl.n++] = p;
		p += strcspn(p, "\n");
		if (*p)
			*p++ = 0;
	}
}

static int ev_find(const char *prefix, int from)
{
	int i;

	for (i = from < 0 ? 0 : from; i < evl.n; i++)
		if (!strncmp(evl.line[i], prefix, strlen(prefix)))
			return i;
	return -1;
}

static int ev_nth(const char *prefix, int nth)
{
	int i = -1;

	while (nth-- >= 0 && (i = ev_find(prefix, i + 1)) >= 0)
		;
	return i;
}

static int ev_value(int i, char key)
{
	const char pat[3] = { key, '=', 0 };
	const char *p = i >= 0 ? strstr(evl.line[i], pat) : NULL;

	return p ? atoi(p + 2) : -1;
}

static void no_raw(const char *name, const struct result *r)
{
	static const char *const bad[] = { RAWMARK, "mt8519", "10610000", "SUBSYSTEM", "etdm", "afe_" };
	size_t i;

	for (i = 0; i < sizeof bad / sizeof bad[0]; i++)
		checkf(!strstr(r->err, bad[i]) && !strstr(r->out, bad[i]), "%s: kernel text %s printed", name,
		       bad[i]);
}

static void no_spawn(const char *name, const struct result *r)
{
	checkf(!strstr(r->ev, "reap first") && !strstr(r->ev, "child start"), "%s: a child was spawned", name);
}

static void reason_is(const char *name, const struct result *r, int idx)
{
	checkf(!kn[idx].fault || strstr(r->err, ul9_kmsg_reason(kn[idx].fault)) != NULL,
	       "%s: reason missing: %s", name, r->err);
}

static void unconfirmed(const char *name, const struct result *r, int writes)
{
	char want[96];

	snprintf(want, sizeof want, "result=failed restore=unconfirmed writes=%d signal=", writes);
	checkf(strstr(r->err, want) != NULL, "%s: summary: %s", name, r->err);
	checkf(!strstr(r->err, "restore=verified") && !strstr(r->err, "result=ok") &&
	       !strstr(r->err, "check-passed"), "%s: claims success: %s", name, r->err);
	checkf(strstr(r->err, "kernel log fault: ") != NULL, "%s: fault not named: %s", name, r->err);
	no_raw(name, r);
}

static const char *ks(const int *list)
{
	static char buf[4][128];
	static int turn;
	char *out = buf[turn++ % 4];
	int i;

	out[0] = 0;
	for (i = 0; list[i] >= 0; i++)
		sprintf(out + strlen(out), "%d ", list[i]);
	return out;
}

static void test_kmsg_fake(void)
{
	struct ul9_kmsg k;
	int before = passed, i, want;

	fake_reset();
	quiet(1);
	ul9_kmsg_init(&k);
	checkf(ul9_kmsg_open(&k) == UL9_KMSG_OK && fm.opens == 1 && fm.seeks == 1, "fake open");
	checkf(ul9_kmsg_drain(&k, UL9_KMSG_QUIET) == UL9_KMSG_OK, "idle drain");
	for (i = KN_E0; i <= KN_E3; i++)
		kmsg_post(i);
	checkf(ul9_kmsg_drain(&k, UL9_KMSG_TRIAL) == UL9_KMSG_OK && k.seen == 4, "four events");
	checkf(ul9_kmsg_verify(&k) == UL9_KMSG_OK, "verify");
	ul9_kmsg_close(&k);
	checkf(fm.closes == 1 && fm.fd == -1, "fake close");
	for (i = 0; i < KN_COUNT; i++) {
		fake_reset();
		ul9_kmsg_init(&k);
		checkf(ul9_kmsg_open(&k) == UL9_KMSG_OK, "open for %s", kn[i].label);
		kmsg_post(i);
		want = kn[i].fault ? kn[i].fault : UL9_KMSG_MISMATCH;
		checkf(ul9_kmsg_drain(&k, UL9_KMSG_QUIET) == want, "%s in quiet: %s", kn[i].label,
		       ul9_kmsg_reason(ul9_kmsg_fault(&k)));
		ul9_kmsg_close(&k);
		if (i >= KN_FIRST_NOISE) {
			fake_reset();
			ul9_kmsg_init(&k);
			checkf(ul9_kmsg_open(&k) == UL9_KMSG_OK, "open for %s", kn[i].label);
			kmsg_post(i);
			checkf(ul9_kmsg_drain(&k, UL9_KMSG_TRIAL) == want, "%s in trial: %s", kn[i].label,
			       ul9_kmsg_reason(ul9_kmsg_fault(&k)));
			ul9_kmsg_close(&k);
		}
		checkf(fm.opens == fm.closes, "%s leaked the fake descriptor", kn[i].label);
	}
	fake_reset();
	ul9_kmsg_init(&k);
	ul9_kmsg_open(&k);
	kmsg_post(KN_E0);
	kmsg_post(KN_E1_GAP);
	checkf(ul9_kmsg_drain(&k, UL9_KMSG_TRIAL) == UL9_KMSG_GAP, "gap after an event");
	ul9_kmsg_close(&k);
	quiet(0);
	remove_runtime_files();
	section("fake kernel log", before);
}

static void test_kmsg_open_refusals(void)
{
	static const int errors[] = { ENOENT, EACCES, EPERM, ELOOP, ENXIO, EMFILE };
	struct result r;
	int before = passed, i;
	char name[64];

	quiet(1);
	for (i = 0; i < (int)(sizeof errors / sizeof errors[0]) + 2 + KDEVS - 1; i++) {
		fake_reset();
		if (i < (int)(sizeof errors / sizeof errors[0]))
			ft.kopen_err = errors[i];
		else if (i == (int)(sizeof errors / sizeof errors[0]))
			ft.kfstat_err = EIO;
		else if (i == (int)(sizeof errors / sizeof errors[0]) + 1)
			ft.kseek_err = ESPIPE;
		else
			ft.kdev = i - (int)(sizeof errors / sizeof errors[0]) - 1;
		checkf(quick("check") == RC_REFUSED, "check with kernel log case %d", i);
		checkf(fk.opens == 0 && fk.writes == 0 && fk.reads == 0, "case %d touched the control device", i);
		checkf(fm.opens == fm.closes, "case %d leaked the kernel log descriptor", i);
	}
	quiet(0);
	for (i = 0; i < (int)(sizeof errors / sizeof errors[0]) + 2 + KDEVS - 1; i++) {
		fake_reset();
		if (i < (int)(sizeof errors / sizeof errors[0]))
			ft.kopen_err = errors[i];
		else if (i == (int)(sizeof errors / sizeof errors[0]))
			ft.kfstat_err = EIO;
		else if (i == (int)(sizeof errors / sizeof errors[0]) + 1)
			ft.kseek_err = ESPIPE;
		else
			ft.kdev = i - (int)(sizeof errors / sizeof errors[0]) - 1;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "trial with kernel log case %d", i);
		expect_trial(name, &r, RC_REFUSED, 0, 0);
		checkf(strstr(r.err, "kernel log fault: kmsg io") != NULL &&
		       strstr(r.err, "result=refused writes=0") != NULL, "%s: %s", name, r.err);
		checkf(!strstr(r.ev, "open /dev/snd"), "%s: control device opened", name);
	}
	section("kernel log open refusals", before);
}

static void test_kmsg_check(void)
{
	int before = passed, i, pos;
	static const int positions[] = { 1, 62, CONTROLS };

	quiet(1);
	fake_reset();
	checkf(quick("check") == RC_OK, "check without any kernel log record");
	checkf(fm.opens == 1 && fm.closes == 1 && fm.seeks == 1 && fm.reads == 1,
	       "kernel log use: %d opens %d closes %d seeks %d reads", fm.opens, fm.closes, fm.seeks, fm.reads);
	checkf(fm.t_open < fm.t_seek && fm.t_seek < fm.t_ctl && fm.t_ctl < fm.t_ioctl,
	       "order open %d seek %d control %d first ioctl %d", fm.t_open, fm.t_seek, fm.t_ctl, fm.t_ioctl);
	checkf(fm.first_reads == CONTROLS && fm.first_writes == 0,
	       "first drain after %d control reads and %d writes", fm.first_reads, fm.first_writes);
	for (i = 0; i < KN_COUNT; i++) {
		fake_reset();
		ft.kpre[0] = i;
		ft.kpre_n = 1;
		checkf(quick("check") == RC_REFUSED && fk.writes == 0 && fm.opens == fm.closes,
		       "check accepted preflight record %s", kn[i].label);
		for (pos = 0; pos < (int)(sizeof positions / sizeof positions[0]); pos++) {
			fake_reset();
			ft.kinject = i;
			ft.kinject_read = positions[pos];
			checkf(quick("check") == RC_REFUSED && fk.writes == 0 && fm.opens == fm.closes,
			       "check accepted %s at control read %d", kn[i].label, positions[pos]);
		}
	}
	quiet(0);
	section("kernel log check mode", before);
}

static void test_kmsg_order(void)
{
	struct result r;
	int before = passed, n, w, k, next, ko, ks_, co, fr, cs, ce, last;

	fake_reset();
	run(&r, "trial", "ok", &plain);
	expect_trial("ordered happy path", &r, RC_OK, STEPS, 1);
	no_raw("ordered happy path", &r);
	ev_parse(r.ev);
	ko = ev_find("kmsg opened", 0);
	ks_ = ev_find("kmsg seek", 0);
	co = ev_find("open /dev/snd/controlC0", 0);
	fr = ev_find("kmsg read", 0);
	cs = ev_find("child start", 0);
	ce = ev_find("child end", 0);
	checkf(ko >= 0 && ks_ > ko && co > ks_, "kernel log opened and sought before the control device");
	checkf(fr > co && ev_value(fr, 'r') == CONTROLS && ev_value(fr, 'w') == 0,
	       "first drain after the preflight: r=%d w=%d", ev_value(fr, 'r'), ev_value(fr, 'w'));
	for (n = 1; n <= 2 * STEPS; n++) {
		w = ev_nth("W ", n - 1);
		next = n < 2 * STEPS ? ev_nth("W ", n) : evl.n;
		k = ev_find("kmsg read", w);
		checkf(w >= 0 && k > w && k < next, "a drain follows write %d before the next step", n);
		checkf(ev_value(k, 'w') == n, "drain after write %d saw %d writes", n, ev_value(k, 'w'));
		if (n <= STEPS)
			checkf(ev_value(k, 'r') == CONTROLS + n, "drain after enable %d came before its readback: r=%d",
			       n, ev_value(k, 'r'));
		else
			checkf(ev_value(k, 'r') == 2 * CONTROLS + STEPS, "drain after restore %d: r=%d", n,
			       ev_value(k, 'r'));
	}
	last = -1;
	for (k = ev_nth("W ", STEPS - 1); k >= 0 && k < cs; k = ev_find("kmsg read", k + 1))
		last = k;
	checkf(last > 0 && ev_value(last, 'r') == 2 * CONTROLS + STEPS && ev_value(last, 'w') == STEPS,
	       "the last drain before the child follows its own preflight: r=%d", ev_value(last, 'r'));
	k = ev_find("kmsg read", ce);
	checkf(k > ce && k < ev_nth("W ", STEPS), "a drain follows the child before the first restore");
	last = -1;
	for (k = ev_nth("W ", 2 * STEPS - 1); k >= 0; k = ev_find("kmsg read", k + 1))
		last = k;
	checkf(last > 0 && ev_value(last, 'r') == 3 * CONTROLS + STEPS && ev_value(last, 'w') == 2 * STEPS,
	       "a drain follows the last restore verification: r=%d", ev_value(last, 'r'));
	checkf(ev_find("kmsg closed", 0) > last, "kernel log closed last");
	checkf(ev_find("violation", 0) < 0, "violation: %s", evl.n ? r.ev : "");
	section("kernel log ordering", before);
}

static void test_kmsg_preflight(void)
{
	static const int positions[] = { 1, 62, CONTROLS };
	struct result r;
	int before = passed, i, pos;
	char name[96];

	for (i = 0; i < KN_COUNT; i++) {
		fake_reset();
		ft.kpre[0] = i;
		ft.kpre_n = 1;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "preflight record %s", kn[i].label);
		expect_trial(name, &r, RC_REFUSED, 0, 0);
		no_spawn(name, &r);
		checkf(strstr(r.err, "result=refused writes=0") != NULL && !strstr(r.err, "restore="), "%s: %s",
		       name, r.err);
		reason_is(name, &r, i);
		no_raw(name, &r);
		for (pos = 0; pos < (int)(sizeof positions / sizeof positions[0]); pos++) {
			fake_reset();
			ft.kinject = i;
			ft.kinject_read = positions[pos];
			run(&r, "trial", "ok", &plain);
			snprintf(name, sizeof name, "%s at control read %d", kn[i].label, positions[pos]);
			expect_trial(name, &r, RC_REFUSED, 0, 0);
			checkf(strstr(r.err, "result=refused writes=0") != NULL, "%s: %s", name, r.err);
			no_raw(name, &r);
		}
	}
	section("kernel log preflight", before);
}

static void test_kmsg_enable(void)
{
	static const int writes[] = { 1, 4, 8 };
	struct result r;
	int before = passed, i, n, p;
	char name[96];

	for (n = 1; n <= STEPS; n++) {
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_write = n;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "dapm failure logged by enable %d", n);
		expect_trial(name, &r, RC_RESTORE, n, 0);
		unconfirmed(name, &r, 2 * n);
		reason_is(name, &r, KN_DAPM_ERROR);
		no_spawn(name, &r);
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_write = n;
		ft.fail_write = n;
		ft.fail_count = 1;
		ft.fail_errno = EIO;
		ft.applied = 1;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "dapm failure with a failing enable %d", n);
		expect_trial(name, &r, RC_RESTORE, n, 0);
		unconfirmed(name, &r, 2 * n);
		no_spawn(name, &r);
	}
	for (i = KN_E0; i < KN_COUNT; i++)
		for (p = 0; p < (int)(sizeof writes / sizeof writes[0]); p++) {
			fake_reset();
			ft.kinject = i;
			ft.kinject_write = writes[p];
			run(&r, "trial", "ok", &plain);
			snprintf(name, sizeof name, "%s logged by enable %d", kn[i].label, writes[p]);
			expect_trial(name, &r, RC_RESTORE, writes[p], 0);
			unconfirmed(name, &r, 2 * writes[p]);
			reason_is(name, &r, i);
			no_spawn(name, &r);
		}
	section("kernel log faults during the enables", before);
}

static void test_kmsg_ready(void)
{
	static const int reads[] = { CONTROLS + STEPS + 1, 200, 2 * CONTROLS + STEPS };
	struct result r;
	int before = passed, i, p;
	char name[96];

	for (i = KN_E0; i < KN_COUNT; i++)
		for (p = 0; p < (int)(sizeof reads / sizeof reads[0]); p++) {
			fake_reset();
			ft.kinject = i;
			ft.kinject_read = reads[p];
			run(&r, "trial", "ok", &plain);
			snprintf(name, sizeof name, "%s at control read %d before the child", kn[i].label, reads[p]);
			expect_trial(name, &r, RC_RESTORE, STEPS, 0);
			unconfirmed(name, &r, 2 * STEPS);
			reason_is(name, &r, i);
			no_spawn(name, &r);
		}
	section("kernel log faults before the child", before);
}

static void test_kmsg_rollback(void)
{
	static const int reads[] = { 2 * CONTROLS + STEPS + 1, 320, 3 * CONTROLS + STEPS };
	struct result r;
	int before = passed, n, p, i;
	char name[96];

	for (n = STEPS + 1; n <= 2 * STEPS; n++) {
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_write = n;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "dapm failure logged by restore %d", n);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		checkf(strstr(r.err, "result=failed restore=unconfirmed") != NULL, "%s: %s", name, r.err);
	}
	for (p = 0; p < (int)(sizeof reads / sizeof reads[0]); p++) {
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_read = reads[p];
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "dapm failure at restore control read %d", reads[p]);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_read = reads[p];
		run(&r, "trial", "fail", &plain);
		snprintf(name, sizeof name, "dapm failure at restore control read %d after a failed child", reads[p]);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
	}
	for (i = KN_E0; i <= KN_E3; i++) {
		fake_reset();
		ft.kscript = "";
		ft.kinject = i;
		ft.kinject_write = STEPS + 1;
		run(&r, "trial", "fail", &plain);
		snprintf(name, sizeof name, "%s logged by the first restore after a failed child", kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
	}
	for (i = KN_E0; i <= KN_E3; i++) {
		fake_reset();
		ft.kscript = "";
		ft.kinject = i;
		ft.kinject_read = 3 * CONTROLS + STEPS;
		run(&r, "trial", "fail", &plain);
		snprintf(name, sizeof name, "%s during the last restore verification after a failed child",
			 kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
	}
	for (i = KN_E0; i < KN_COUNT; i++) {
		fake_reset();
		ft.kinject = i;
		ft.kinject_write = STEPS + 3;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "%s logged by restore 3", kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		reason_is(name, &r, i);
	}
	fake_reset();
	ft.kinject = KN_DAPM_ERROR;
	ft.kinject_write = STEPS + 1;
	ft.fail_write = STEPS + 2;
	ft.fail_count = 1;
	ft.fail_errno = EIO;
	run(&r, "trial", "ok", &plain);
	expect_trial("fault and a failing restore", &r, RC_RESTORE, STEPS, 1);
	checkf(strstr(r.err, "result=failed restore=FAILED") != NULL && !strstr(r.err, "restore=unconfirmed"),
	       "restore failure outranks the log fault: %s", r.err);
	section("kernel log faults during the restore", before);
}

static void test_kmsg_child(void)
{
	struct result r;
	int before = passed, i;
	char name[96], script[64];

	for (i = KN_FIRST_NOISE; i < KN_COUNT; i++) {
		fake_reset();
		snprintf(script, sizeof script, "0 1 %d", i);
		ft.kscript = script;
		run(&r, "trial", "wait", &plain);
		snprintf(name, sizeof name, "%s while the child runs", kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		reason_is(name, &r, i);
		checkf(strstr(r.err, "kernel log fault, child ended") != NULL && !strstr(r.err, "exceeded") &&
		       r.ms < CHILD_LIMIT_MS, "%s: %lld ms: %s", name, r.ms, r.err);
		fake_reset();
		snprintf(script, sizeof script, "0 1 2 3 %d", i);
		ft.kscript = script;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "%s after a complete child", kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		fake_reset();
		snprintf(script, sizeof script, "%d 0 1 2 3", i);
		ft.kscript = script;
		run(&r, "trial", "ok", &plain);
		snprintf(name, sizeof name, "%s before the child events", kn[i].label);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		reason_is(name, &r, i);
	}
	fake_reset();
	ft.kscript = ks((int[]){ KN_E0, KN_E1_GAP, -1 });
	run(&r, "trial", "wait", &plain);
	expect_trial("sequence gap while the child runs", &r, RC_RESTORE, STEPS, 1);
	unconfirmed("sequence gap", &r, 2 * STEPS);
	checkf(strstr(r.err, "kmsg sequence gap") != NULL && r.ms < CHILD_LIMIT_MS, "gap: %s", r.err);
	fake_reset();
	ft.kscript = "0 1 @150 5";
	run(&r, "trial", "wait", &plain);
	expect_trial("late dapm failure aborts the running child", &r, RC_RESTORE, STEPS, 1);
	unconfirmed("late dapm failure", &r, 2 * STEPS);
	checkf(r.ms >= 150 && r.ms < CHILD_LIMIT_MS, "late failure noticed after %lld ms", r.ms);
	fake_reset();
	ft.kscript = "0 1 @150 5";
	run(&r, "trial", "stubborn", &plain);
	expect_trial("late dapm failure with a stubborn child", &r, RC_RESTORE, STEPS, 1);
	unconfirmed("late dapm failure with a stubborn child", &r, 2 * STEPS);
	checkf(r.ms >= 150 + TERM_GRACE_MS && r.ms < CHILD_LIMIT_MS + TERM_GRACE_MS, "stubborn child ended after %lld ms",
	       r.ms);
	fake_reset();
	ft.kscript = "0 @40 1 @40 2 @40 3";
	run(&r, "trial", "ok", &plain);
	expect_trial("events across several wakes", &r, RC_OK, STEPS, 1);
	section("kernel log faults while the child runs", before);
}

static void test_kmsg_events(void)
{
	static const struct {
		const char *label;
		int list[8];
		int rc_ok;
		int rc_fail;
		int fault;
	} sets[] = {
		{ "all four", { KN_E0, KN_E1, KN_E2, KN_E3, -1 }, RC_OK, RC_FAILED, 0 },
		{ "none", { -1 }, RC_RESTORE, RC_FAILED, UL9_KMSG_INCOMPLETE },
		{ "first only", { KN_E0, -1 }, RC_RESTORE, RC_FAILED, UL9_KMSG_INCOMPLETE },
		{ "first two", { KN_E0, KN_E1, -1 }, RC_RESTORE, RC_FAILED, UL9_KMSG_INCOMPLETE },
		{ "first three", { KN_E0, KN_E1, KN_E2, -1 }, RC_RESTORE, RC_FAILED, UL9_KMSG_INCOMPLETE },
		{ "extra last", { KN_E0, KN_E1, KN_E2, KN_E3, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "extra first", { KN_E0, KN_E0, KN_E1, KN_E2, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "extra start", { KN_E0, KN_E1, KN_E1, KN_E2, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "swapped middle", { KN_E0, KN_E2, KN_E1, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "swapped start", { KN_E1, KN_E0, KN_E2, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "stop events only", { KN_E2, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "last only", { KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "wrong dai", { KN_E0, KN_WRONG_DAI, KN_E2, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "second back end", { KN_E0, KN_E1, KN_E2, KN_ETDM2, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
		{ "wrong command", { KN_E0, KN_E1, KN_WRONG_CMD, KN_E3, -1 }, RC_RESTORE, RC_RESTORE, UL9_KMSG_MISMATCH },
	};
	struct result r;
	int before = passed, i, m;
	char name[96];
	static const char *const modes[2] = { "ok", "fail" };

	for (m = 0; m < 2; m++)
		for (i = 0; i < (int)(sizeof sets / sizeof sets[0]); i++) {
			int rc = m ? sets[i].rc_fail : sets[i].rc_ok;

			fake_reset();
			ft.kscript = ks(sets[i].list);
			run(&r, "trial", modes[m], &plain);
			snprintf(name, sizeof name, "%s events, child %s", sets[i].label, modes[m]);
			expect_trial(name, &r, rc, STEPS, 1);
			no_raw(name, &r);
			if (rc == RC_RESTORE) {
				unconfirmed(name, &r, 2 * STEPS);
				checkf(strstr(r.err, ul9_kmsg_reason(sets[i].fault)) != NULL, "%s: %s", name, r.err);
			} else {
				checkf(strstr(r.err, "restore=verified") != NULL && !strstr(r.err, "kernel log fault"),
				       "%s: %s", name, r.err);
			}
		}
	fake_reset();
	ft.kscript = "0 1 2";
	ft.kreap_on = 1;
	ft.kreap = KN_E3;
	run(&r, "trial", "ok", &plain);
	expect_trial("the last event arrives with the reap", &r, RC_OK, STEPS, 1);
	fake_reset();
	ft.kscript = "0 1 2 3";
	ft.kreap_on = 1;
	ft.kreap = KN_DAPM_ERROR;
	run(&r, "trial", "ok", &plain);
	expect_trial("a failure arrives with the reap", &r, RC_RESTORE, STEPS, 1);
	unconfirmed("a failure arrives with the reap", &r, 2 * STEPS);
	fake_reset();
	ft.kscript = "0 1 2 3";
	ft.kreap_on = 1;
	ft.kreap = KN_E3;
	run(&r, "trial", "ok", &plain);
	expect_trial("a fifth event arrives with the reap", &r, RC_RESTORE, STEPS, 1);
	unconfirmed("a fifth event arrives with the reap", &r, 2 * STEPS);
	section("kernel log events", before);
}

static void test_kmsg_interrupted(void)
{
	static const int sigs[] = { SIGHUP, SIGINT, SIGQUIT, SIGTERM };
	struct opts o = { .on_ready = 1 };
	struct result r;
	int before = passed, i;
	char name[96], term[16];

	for (i = 0; i < (int)(sizeof sigs / sizeof sigs[0]); i++) {
		o.signal = sigs[i];
		fake_reset();
		run(&r, "trial", "wait", &o);
		snprintf(name, sizeof name, "signal %d with a clean kernel log", sigs[i]);
		expect_trial(name, &r, RC_FAILED, STEPS, 1);
		checkf(strstr(r.err, "restore=verified") != NULL, "%s: %s", name, r.err);
		fake_reset();
		snprintf(term, sizeof term, "%d", KN_DAPM_ERROR);
		ft.kterm = term;
		run(&r, "trial", "wait", &o);
		snprintf(name, sizeof name, "signal %d with a failure logged by the dying child", sigs[i]);
		expect_trial(name, &r, RC_RESTORE, STEPS, 1);
		unconfirmed(name, &r, 2 * STEPS);
		fake_reset();
		ft.kscript = "0";
		ft.kterm = "";
		run(&r, "trial", "wait", &o);
		snprintf(name, sizeof name, "signal %d with a child that never closed", sigs[i]);
		expect_trial(name, &r, RC_FAILED, STEPS, 1);
	}
	section("interrupted child and the kernel log", before);
}

static void test_kmsg_sticky(void)
{
	struct result r;
	long long cpu;
	int before = passed;
	const char *flood = "0 1 5 5 5 5 5 5 5 5 5 5 5 5";

	fake_reset();
	ft.kscript = flood;
	ft.reap_hold_ms = 1200;
	cpu = cpu_ms();
	run(&r, "trial", "stubborn", &plain);
	cpu = cpu_ms() - cpu;
	expect_trial("sticky fault with queued records", &r, RC_RESTORE, STEPS, 1);
	checkf(cpu < 400, "a sticky fault used %lld ms of cpu", cpu);
	checkf(r.ms >= TERM_GRACE_MS, "ended after %lld ms", r.ms);
	fake_reset();
	ft.kpipe = 1;
	ft.khup_reap = 1;
	ft.reap_hold_ms = 1200;
	cpu = cpu_ms();
	run(&r, "trial", "stubborn", &plain);
	cpu = cpu_ms() - cpu;
	expect_trial("kernel log descriptor hangs up", &r, RC_RESTORE, STEPS, -1);
	unconfirmed("hangup", &r, 2 * STEPS);
	checkf(cpu < 400, "a hung up descriptor used %lld ms of cpu", cpu);
	fake_reset();
	ft.kpipe = 1;
	ft.khup_reap = 1;
	run(&r, "trial", "wait", &plain);
	expect_trial("hangup aborts a running child", &r, RC_RESTORE, STEPS, -1);
	checkf(r.ms < CHILD_LIMIT_MS && strstr(r.err, "kmsg io") != NULL, "hangup: %lld ms %s", r.ms, r.err);
	fake_reset();
	ft.kpipe = 2;
	run(&r, "check", "ok", &plain);
	expect_trial("end of file of the kernel log in check mode", &r, RC_REFUSED, 0, 0);
	section("sticky kernel log faults", before);
}

static void say_probe(int fill, int closed, int reopen, int *done)
{
	pid_t pid = fork();
	long long deadline = now_ms() + 3000;
	int p[2], status = 0;
	pid_t w;

	if (pid == 0) {
		signal(SIGPIPE, SIG_IGN);
		if (fill && pipe(p) == 0) {
			fill_pipe(p[1]);
			dup2(p[1], 2);
		}
		if (closed)
			close(2);
		if (reopen)
			diag_open();
		say("probe");
		say("probe %d", 2);
		diag_close();
		_exit(0);
	}
	while ((w = waitpid(pid, &status, WNOHANG)) == 0 && now_ms() < deadline)
		usleep(5000);
	if (w == 0) {
		kill(pid, SIGKILL);
		waitpid(pid, &status, 0);
		*done = 0;
	} else {
		*done = WIFEXITED(status) && WEXITSTATUS(status) == 0;
	}
}

static void test_diagnostics(void)
{
	struct result r;
	struct opts full = { .pipe_err = 1, .fill_err = 1 };
	struct opts gone = { .pipe_err = 1, .hup_err = 1 };
	int before = passed, done, fill, closed, reopen, n;
	char name[96];

	for (fill = 0; fill < 2; fill++)
		for (closed = 0; closed < 2; closed++)
			for (reopen = 0; reopen < 2; reopen++) {
				say_probe(fill, closed, reopen, &done);
				checkf(done, "diagnostic print hung: full %d closed %d reopened %d", fill, closed, reopen);
			}
	fake_reset();
	run(&r, "trial", "ok", &full);
	expect_trial("trial with a full stderr pipe", &r, RC_OK, STEPS, 1);
	checkf(r.ms < 3000, "full stderr pipe: %lld ms", r.ms);
	for (n = 1; n <= STEPS; n += 7) {
		fake_reset();
		ft.kinject = KN_DAPM_ERROR;
		ft.kinject_write = n;
		run(&r, "trial", "ok", &full);
		snprintf(name, sizeof name, "full stderr pipe and a log fault at enable %d", n);
		expect_trial(name, &r, RC_RESTORE, n, 0);
		checkf(r.ms < 3000, "%s: %lld ms", name, r.ms);
	}
	fake_reset();
	ft.fail_write = STEPS + 3;
	ft.fail_count = 1;
	ft.fail_errno = EIO;
	run(&r, "trial", "ok", &full);
	expect_trial("full stderr pipe and a failing restore", &r, RC_RESTORE, STEPS, 1);
	fake_reset();
	ft.ignore_write = 2;
	run(&r, "trial", "ok", &full);
	expect_trial("full stderr pipe and a failing enable", &r, RC_FAILED, 2, 0);
	fake_reset();
	run(&r, "trial", "ok", &gone);
	expect_trial("stderr pipe without a reader", &r, RC_FAILED, STEPS, -1);
	fake_reset();
	ft.kinject = KN_DAPM_ERROR;
	ft.kinject_write = 3;
	run(&r, "trial", "ok", &gone);
	expect_trial("stderr pipe without a reader and a log fault", &r, RC_RESTORE, 3, 0);
	section("diagnostics", before);
}

static int open_fds(void)
{
	DIR *dir = opendir("/proc/self/fd");
	struct dirent *e;
	int n = 0;

	while (dir && (e = readdir(dir)))
		n += e->d_name[0] != '.';
	if (dir)
		closedir(dir);
	return n;
}

static void test_descriptor_balance(void)
{
	char sink[4096];
	int before = passed, p[2], saved, a, b, i;

	checkf(pipe(p) == 0, "pipe");
	fcntl(p[0], F_SETFL, O_NONBLOCK);
	saved = dup(2);
	for (i = 0; i < 8; i++) {
		fake_reset();
		if (i == 1) {
			ft.kopen_err = ENOENT;
		} else if (i == 2) {
			ft.kseek_err = ESPIPE;
		} else if (i == 3) {
			ft.kdev = 1;
		} else if (i == 4) {
			ft.kpre[0] = KN_DAPM_ERROR;
			ft.kpre_n = 1;
		} else if (i == 5) {
			ft.kinject = KN_EPIPE;
			ft.kinject_read = 7;
		} else if (i == 6) {
			fk.card = 1;
		} else if (i == 7) {
			fk.c[3].value = 1;
		}
		dup2(p[1], 2);
		a = open_fds();
		quick("check");
		b = open_fds();
		dup2(saved, 2);
		checkf(a == b, "check case %d leaked %d descriptors", i, b - a);
		checkf(fm.opens == fm.closes, "check case %d left the kernel log open", i);
		while (read(p[0], sink, sizeof sink) > 0)
			;
	}
	close(saved);
	close(p[0]);
	close(p[1]);
	section("descriptor balance", before);
}

static void test_stdio(void)
{
	static const struct opts closed[5] = {
		{ .close_stdin = 1 }, { .close_stdout = 1 }, { .close_stderr = 1 },
		{ .close_stdin = 1, .pipe_err = 1 }, { .close_stdout = 1, .pipe_err = 1 },
	};
	static const char *const modes[2] = { "check", "trial" };
	struct result r;
	int before = passed, i, m;

	for (m = 0; m < 2; m++)
		for (i = 0; i < 5; i++) {
			fake_reset();
			run(&r, modes[m], "ok", &closed[i]);
			checkf(r.rc == RC_REFUSED, "%s with descriptor %d closed: exit %d", modes[m], i, r.rc);
			checkf(!strstr(r.ev, "kmsg") && !strstr(r.ev, "open ") && !strstr(r.ev, "W ") &&
			       !strstr(r.ev, "violation") && !r.child_alive, "%s with descriptor %d closed touched a device: %s",
			       modes[m], i, r.ev);
		}
	section("closed standard descriptors", before);
}

int main(int argc, char **argv)
{
	const char *base = strrchr(argv[0], '/');
	const char *tmp = getenv("TMPDIR");
	char dir[512], buf[65536];
	ssize_t n;
	int in, out, i;

	base = base ? base + 1 : argv[0];
	if (!strcmp(base, CHILD_FILE))
		return fake_child();
	if (argc == 2 && !strcmp(argv[1], "routes")) {
		for (i = 0; i < ROUTES; i++)
			puts(route_names[i]);
		return 0;
	}
	if (argc == 2 && !strcmp(argv[1], "pcms")) {
		for (i = 0; i < PCMS; i++)
			printf("%d %s\n", i, i < PLAYBACK_PCMS ? "playback" : "capture");
		printf("ul9 %d %s\n", UL9_DEVICE, UL9_PCM_ID);
		return 0;
	}
	if (argc != 1 || !tmp || !*tmp) {
		fprintf(stderr, "usage: TMPDIR=private-dir ul9-session-test | ul9-session-test routes | pcms\n");
		return 2;
	}
	alarm(300);
	umask(077);
	snprintf(dir, sizeof dir, "%s/ul9-session-test.XXXXXX", tmp);
	if (!mkdtemp(dir) || chdir(dir) < 0)
		return 2;
	in = open("/proc/self/exe", O_RDONLY);
	out = open(CHILD_FILE, O_WRONLY | O_CREAT | O_TRUNC, 0700);
	while (in >= 0 && out >= 0 && (n = read(in, buf, sizeof buf)) > 0)
		if (write(out, buf, (size_t)n) != n)
			return 2;
	close(in);
	close(out);
	test_tables();
	test_fake_semantics();
	test_usage();
	test_check_ok();
	test_unexpected_routes();
	test_mutations();
	test_identity_and_pcm();
	test_trusted_exec();
	test_trial_basics();
	test_enable_failures();
	test_rollback_failures();
	test_child_outcomes();
	test_pcm_recheck();
	test_reaping();
	test_lock();
	test_inherited_state();
	test_signals();
	test_output_disconnect();
	test_parent_killed();
	test_kmsg_fake();
	test_kmsg_open_refusals();
	test_kmsg_check();
	test_kmsg_order();
	test_kmsg_preflight();
	test_kmsg_enable();
	test_kmsg_ready();
	test_kmsg_rollback();
	test_kmsg_child();
	test_kmsg_events();
	test_kmsg_interrupted();
	test_kmsg_sticky();
	test_diagnostics();
	test_descriptor_balance();
	test_stdio();
	remove_runtime_files();
	unlink("ctl");
	unlink(CHILD_FILE);
	if (chdir("/") == 0)
		rmdir(dir);
	printf("ul9-session tests: %d passed, %d failed\n", passed, failed);
	return failed != 0;
}
