#include <assert.h>
#include <errno.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stddef.h>
#include <string.h>
#include <sys/types.h>

struct regulator_bulk_data { int id; };
struct mutex { bool held; };
struct gpio_desc { int id; };
struct work_struct { int id; };
struct delayed_work { struct work_struct work; bool pending; };
#include "max98396.h"

typedef unsigned short umode_t;
struct regmap { unsigned int values[0x2300]; bool only, dirty; };
struct device { struct max98396_priv *priv; };
struct kobject { struct device *dev; };
struct attribute { const char *name; umode_t mode; };
struct device_attribute {
	struct attribute attr;
	ssize_t (*show)(struct device *, struct device_attribute *, char *);
	ssize_t (*store)(struct device *, struct device_attribute *, const char *, size_t);
};
struct attribute_group {
	umode_t (*is_visible)(struct kobject *, struct attribute *, int);
	struct attribute **attrs;
};
struct snd_soc_component { struct max98396_priv *priv; };

#define DEVICE_ATTR_RO(n) struct device_attribute dev_attr_##n = \
	{ { #n, 0444 }, n##_show, NULL }
#define DEVICE_ATTR_WO(n) struct device_attribute dev_attr_##n = \
	{ { #n, 0200 }, NULL, n##_store }
#define __ATTRIBUTE_GROUPS(n) static const struct attribute_group *n##_groups[] = \
	{ &n##_group, NULL }
#define kobj_to_dev(k) ((k)->dev)
#define dev_get_drvdata(d) ((d)->priv)
#define snd_soc_component_get_drvdata(c) ((c)->priv)
#define sysfs_emit(buf, ...) snprintf(buf, 4096, __VA_ARGS__)
#define container_of(p, type, field) ((type *)((char *)(p) - offsetof(type, field)))
#define to_delayed_work(w) container_of(w, struct delayed_work, work)
#define msecs_to_jiffies(ms) (ms)
#define regcache_cache_only(m, b) ((m)->only = (b))
#define regcache_mark_dirty(m) ((m)->dirty = true)
#define regmap_get_device(m) ((struct device *)NULL)
#define ARRAY_SIZE(x) (sizeof(x) / sizeof((x)[0]))

static char loglines[8][200];
static char loglevels[8];
static int nlog;

static void record_log(char level, const char *fmt, ...)
{
	va_list ap;

	assert(nlog < 8);
	va_start(ap, fmt);
	vsnprintf(loglines[nlog], sizeof(loglines[nlog]), fmt, ap);
	va_end(ap);
	loglevels[nlog++] = level;
}

#define dev_err(dev, ...) record_log('E', __VA_ARGS__)
#define dev_info(dev, ...) record_log('I', __VA_ARGS__)

static struct max98396_priv chip;
static struct regmap bus;
static struct gpio_desc gpio;
static int fail_code, reset_works, in_reset, ignore_enable, traffic, bus_down, fail_reg, fail_last, gpio_read, probe_ret, adc_ret;
static int probes, cancels, queued;
static int events[32], nevents;
enum { EV_READ = 0x10000, EV_GPIO = 0x20000, EV_PROBE = 0x30000, EV_ADC = 0x40000,
       EV_WRITE = 0x50000, EV_CACHED = 0x60000 };

static struct mutex *lock(struct mutex *m)
{
	assert(m == &chip.playback_lock && !m->held);
	m->held = true;
	return m;
}

static void unlock(struct mutex **m)
{
	assert((*m)->held);
	(*m)->held = false;
}

#define guard(kind) struct mutex *held __attribute__((cleanup(unlock))) = lock
#define scoped_guard(kind, m) for (guard(kind)(m), *once = held; once; once = NULL)

static void event(int value)
{
	assert(nevents < 32);
	events[nevents++] = value;
}

static bool sysfs_streq(const char *s1, const char *s2)
{
	while (*s1 && *s1 == *s2) {
		s1++;
		s2++;
	}
	if (*s1 == *s2)
		return true;
	if (!*s1 && *s2 == '\n' && !s2[1])
		return true;
	if (*s1 == '\n' && !s1[1] && !*s2)
		return true;
	return false;
}

static void usleep_range(int min, int max)
{
	assert(min == 11000 && max == 12000 && chip.playback_lock.held);
}

static void gpiod_set_value_cansleep(struct gpio_desc *desc, int level)
{
	assert(desc == &gpio && level == 1 && chip.playback_lock.held && chip.playback_failed);
	event(EV_GPIO | level);
	gpio_read = level;
	if (reset_works) {
		in_reset = 1;
		bus.values[MAX98396_R210F_GLOBAL_EN] = 0;
	}
}

static int transfer(unsigned int reg)
{
	assert(chip.playback_lock.held);
	traffic++;
	if (bus_down)
		return fail_code;
	if (in_reset)
		return -ENXIO;
	if ((fail_reg && reg >= (unsigned int)fail_reg && reg <= (unsigned int)fail_last))
		return fail_code;
	return 0;
}

static int regmap_read_bypassed(struct regmap *m, unsigned int reg, unsigned int *value)
{
	if (m->only)
		return -EBUSY;
	event(EV_READ | reg);
	int ret = transfer(reg);
	if (!ret)
		*value = m->values[reg];
	return ret;
}

static int regmap_update_bits(struct regmap *m, unsigned int reg,
			      unsigned int mask, unsigned int value)
{
	int ret;

	if (reg == MAX98396_R210F_GLOBAL_EN && ignore_enable && (value & 1))
		mask = 0;
	if (m->only) {
		event(EV_CACHED | reg);
		return 0;
	}
	if (reg == MAX98396_R210F_GLOBAL_EN)
		event(EV_WRITE | reg);
	ret = adc_ret ?: transfer(reg);
	if (reg == MAX98396_R20C7_ADC_CFG)
		event(EV_ADC | mask << 8 | value);
	if (!ret)
		m->values[reg] = (m->values[reg] & ~mask) | (value & mask);
	return ret;
}

static int regmap_write(struct regmap *m, unsigned int reg, unsigned int value)
{
	return regmap_update_bits(m, reg, ~0U, value);
}

static void schedule_delayed_work(struct delayed_work *job, int ms)
{
	assert(chip.playback_lock.held && ms == 100 && job == &chip.monitor_work);
	job->pending = true;
	queued++;
}

static void cancel_delayed_work(struct delayed_work *job)
{
	assert(chip.playback_lock.held && !chip.monitor_active && job == &chip.monitor_work);
	job->pending = false;
	cancels++;
}

static int max98396_probe(struct snd_soc_component *component)
{
	assert(component->priv == &chip && chip.playback_lock.held);
	probes++;
	event(EV_PROBE);
	return probe_ret;
}

#include "fault.inc"

static void setup(bool monitor, bool active)
{
	memset(&bus, 0, sizeof(bus));
	memset(&gpio, 0, sizeof(gpio));
	memset(events, 0, sizeof(events));
	memset(loglines, 0, sizeof(loglines));
	memset(loglevels, 0, sizeof(loglevels));
	nlog = 0;
	chip = (struct max98396_priv){ .regmap = &bus, .reset_gpio = &gpio,
		.monitor_enabled = monitor, .monitor_active = active };
	chip.monitor_work.pending = active;
	fail_code = -EREMOTEIO;
	reset_works = 1;
	in_reset = ignore_enable = traffic = bus_down = fail_reg = fail_last = gpio_read = probe_ret = adc_ret = 0;
	probes = cancels = queued = nevents = 0;
	bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 60;
	bus.values[MAX98396_R2091_AMP_PATH_GAIN] = 1;
	bus.values[MAX98396_R2092_AMP_DSP_CFG] = 0x38;
	bus.values[MAX98396_R20AF_AMP_EN] = 1;
	bus.values[MAX98396_R210F_GLOBAL_EN] = active;
	bus.values[MAX98396_R2001_INT_RAW1] = 17;
	bus.values[MAX98396_R2002_INT_RAW2] = 34;
	bus.values[MAX98396_R2003_INT_RAW3] = 51;
	bus.values[MAX98396_R2004_INT_RAW4] = 68;
	bus.values[MAX98396_R2006_INT_STATE1] = 85;
	bus.values[MAX98396_R2007_INT_STATE2] = 102;
	bus.values[MAX98396_R2008_INT_STATE3] = 119;
	bus.values[MAX98396_R2009_INT_STATE4] = 136;
}

static struct device dev = { &chip };
static char out[4096];

static ssize_t show(struct device_attribute *attr)
{
	memset(out, 0, sizeof(out));
	ssize_t ret = attr->show(&dev, attr, out);
	assert(!chip.playback_lock.held);
	return ret;
}

static ssize_t store(struct device_attribute *attr, const char *text)
{
	ssize_t ret = attr->store(&dev, attr, text, strlen(text));
	assert(!chip.playback_lock.held);
	return ret;
}

static void faults(void)
{
	setup(true, false);
	assert(show(&dev_attr_speaker_fault) == 2 && !strcmp(out, "0\n"));
	chip.playback_failed = true;
	assert(show(&dev_attr_speaker_fault) == 2 && !strcmp(out, "1\n"));
	assert(!traffic);
	printf("PASS fault file\n");
}

static void latch_text(char *text, size_t size, int ret, char *level)
{
	*level = 'E';
	if (!ret) {
		snprintf(text, size, "reset line has no effect, amplifier disabled over I2C\n");
	} else if (ret == -ENXIO) {
		*level = 'I';
		snprintf(text, size, "amplifier does not answer after reset\n");
	} else {
		snprintf(text, size, "amplifier state after reset unknown: %d\n", ret);
	}
}

static void expect_log(int line, int ret)
{
	char text[200], level;

	latch_text(text, sizeof(text), ret, &level);
	assert(nlog > line && loglevels[line] == level && !strcmp(loglines[line], text));
}

static void expect_latched(int ret, int latches)
{
	assert(chip.playback_failed && !chip.monitor_active && !chip.monitor_work.pending);
	assert(bus.only && bus.dirty && gpio_read == 1);
	assert(nevents >= 2 && events[nevents - 2] == (EV_GPIO | 1));
	assert(events[nevents - 1] == (EV_WRITE | MAX98396_R210F_GLOBAL_EN));
	assert(nlog == latches);
	expect_log(latches - 1, ret);
	if (!ret)
		assert(bus.values[MAX98396_R210F_GLOBAL_EN] == 0);
}

static const struct {
	const char *name;
	int works, down, code, ret;
} outcomes[] = {
	{ "reset", 1, 0, 0, -ENXIO },
	{ "dead line", 0, 0, 0, 0 },
	{ "dead line nack", 0, 1, -ENXIO, -ENXIO },
	{ "down", 1, 1, -EREMOTEIO, -EREMOTEIO },
	{ "down dead line", 0, 1, -ETIMEDOUT, -ETIMEDOUT },
	{ "down eio", 1, 1, -EIO, -EIO },
};

static void silence(void)
{
	static const char *const accepted[] = { "1", "1\n" };
	static const char *const refused[] = { "0", "0\n", "", "\n", "11", "10", "01", " 1",
					       "1 ", "x", "true", "1\n\n", "1x" };
	int writes = 0, bad = 0;

	for (size_t o = 0; o < ARRAY_SIZE(outcomes); o++) {
		for (size_t i = 0; i < ARRAY_SIZE(accepted); i++) {
			for (int active = 0; active < 2; active++) {
				ssize_t want = outcomes[o].ret && outcomes[o].ret != -ENXIO ? -EIO :
					       (ssize_t)strlen(accepted[i]);

				setup(true, active);
				reset_works = outcomes[o].works;
				bus_down = outcomes[o].down;
				fail_code = outcomes[o].code;
				assert(store(&dev_attr_speaker_silence, accepted[i]) == want);
				expect_latched(outcomes[o].ret, 1);
				assert(traffic == 1 && cancels == active && nevents == 2);
				assert(show(&dev_attr_speaker_fault) == 2 && !strcmp(out, "1\n"));
				assert(store(&dev_attr_speaker_silence, accepted[i]) == want);
				expect_latched(outcomes[o].ret, 2);
				assert(traffic == 2 && cancels == active && nevents == 4);
				assert(events[0] == (EV_GPIO | 1) && events[2] == (EV_GPIO | 1));
				expect_log(0, outcomes[o].ret);
				scoped_guard(mutex, &chip.playback_lock) {
					assert(max98396_global_enable_onoff(&chip, true) == -EIO);
					assert(max98396_global_enable_onoff(&chip, false) == -EIO);
				}
				assert(traffic == 2 && !chip.monitor_active && !chip.monitor_work.pending && !queued);
				assert(bus.only && bus.dirty && nlog == 2);
				assert(max98396_component_probe(&(struct snd_soc_component){ &chip }) == -EIO);
				assert(!probes && traffic == 2 && bus.only);
				writes++;
			}
		}
	}

	for (size_t i = 0; i < ARRAY_SIZE(refused); i++) {
		setup(true, true);
		assert(store(&dev_attr_speaker_silence, refused[i]) == -EINVAL);
		assert(!chip.playback_failed && chip.monitor_active && chip.monitor_work.pending);
		assert(!bus.only && !bus.dirty && !nevents && !traffic && !cancels && !nlog);
		bad++;
	}

	printf("PASS silence writes=%d refused=%d\n", writes, bad);
}

static void latch_paths(void)
{
	int cases = 0;

	for (int works = 0; works < 2; works++) {
		for (int path = 0; path < 4; path++) {
			int err, before, want_trip = -EIO, want_latch = works ? -ENXIO : 0;

			setup(true, path != 2);
			reset_works = works;
			if (path == 0)
				bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
			if (path == 1) {
				fail_reg = fail_last = MAX98396_R210F_GLOBAL_EN;
				want_trip = -EREMOTEIO;
				want_latch = works ? -ENXIO : -EREMOTEIO;
			}
			if (path == 2)
				ignore_enable = 1;
			if (path == 3) {
				fail_reg = fail_last = MAX98396_R210F_GLOBAL_EN;
				want_trip = -EREMOTEIO;
				want_latch = works ? -ENXIO : -EREMOTEIO;
			}
			scoped_guard(mutex, &chip.playback_lock) {
				err = max98396_global_enable_onoff(&chip, path != 3);
			}
			assert(err == want_trip);
			expect_latched(want_latch, 1);
			assert(bus.only && bus.dirty && !chip.monitor_active && !queued);
			if (!works && !want_latch)
				assert(bus.values[MAX98396_R210F_GLOBAL_EN] == 0);
			cases++;

			before = nevents;
			scoped_guard(mutex, &chip.playback_lock) {
				assert(max98396_global_enable_onoff(&chip, true) == -EIO);
				assert(max98396_global_enable_onoff(&chip, false) == -EIO);
			}
			assert(bus.only && bus.dirty && nlog == 1 && !queued && !chip.monitor_active);
			assert(nevents == before);
		}
	}

	for (int path = 0; path < 2; path++) {
		int err;

		setup(true, true);
		chip.reset_gpio = NULL;
		if (path)
			fail_reg = fail_last = MAX98396_R210F_GLOBAL_EN;
		else
			bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
		scoped_guard(mutex, &chip.playback_lock) {
			err = max98396_global_enable_onoff(&chip, true);
		}
		assert(err == (path ? -EREMOTEIO : -EIO));
		assert(chip.playback_failed && !chip.monitor_active && !nlog);
		assert(!bus.only && !bus.dirty && !gpio_read);
		assert(nevents >= 1 && events[nevents - 1] == (EV_WRITE | MAX98396_R210F_GLOBAL_EN));
		for (int i = 0; i < nevents; i++)
			assert(events[i] != (EV_GPIO | 1));
		assert(bus.values[MAX98396_R210F_GLOBAL_EN] == (path ? 1 : 0));
		cases++;
	}
	printf("PASS latch paths cases=%d\n", cases);
}

static void supplies(void)
{
	static const struct {
		struct device_attribute *attr;
		unsigned int reg;
		int zero, mid, full;
	} files[] = {
		{ &dev_attr_speaker_pvdd_mv, MAX98396_R20B6_ADC_PVDD_READBACK_MSB, 2500, 12249, 21923 },
		{ &dev_attr_speaker_vbat_mv, MAX98396_R20B8_ADC_VBAT_READBACK_MSB, 1250, 6124, 10960 },
		{ &dev_attr_speaker_temp_mc, MAX98396_R20BA_ADC_TEMP_READBACK_MSB, -208000, 48000, 302000 },
	};
	static const unsigned int msb[] = { 0x00, 0x80, 0xff };
	char want[32];
	int checked = 0;

	for (size_t f = 0; f < ARRAY_SIZE(files); f++) {
		setup(true, false);
		assert(show(files[f].attr) == -ENODATA && !traffic);
		setup(false, false);
		assert(show(files[f].attr) == -ENODATA && !traffic);
		for (int c = 0; c < 3; c++) {
			setup(true, true);
			bus.values[files[f].reg] = msb[c];
			bus.values[files[f].reg + 1] = 0xff;
			int number = c == 0 ? files[f].zero : c == 1 ? files[f].mid : files[f].full;
			snprintf(want, sizeof(want), "%d\n", number);
			assert(show(files[f].attr) == (ssize_t)strlen(want) && !strcmp(out, want));
			assert(traffic == 1 && nevents == 1 && events[0] == (int)(EV_READ | files[f].reg));
			assert(chip.monitor_active && !chip.playback_failed && !cancels);
			checked++;
		}
		setup(true, true);
		fail_reg = fail_last = files[f].reg;
		assert(show(files[f].attr) == -EREMOTEIO);
		assert(chip.monitor_active && !chip.playback_failed && !bus.only && !bus.dirty);
		assert(traffic == 1 && !cancels && !queued);
		setup(true, true);
		assert(store(&dev_attr_speaker_silence, "1") == 1);
		assert(show(files[f].attr) == -ENODATA);
	}
	printf("PASS supply files checked=%d\n", checked);
}

static void adc_enable(void)
{
	struct snd_soc_component component = { &chip };

	for (int monitor = 0; monitor < 2; monitor++) {
		setup(monitor, false);
		bus.values[MAX98396_R20C7_ADC_CFG] = 0xa4;
		assert(max98396_component_probe(&component) == 0);
		assert(probes == 1 && bus.values[MAX98396_R20C7_ADC_CFG] == (monitor ? 0xa7 : 0xa4));
		assert(nevents == 1 + monitor && events[0] == EV_PROBE);
		assert(!monitor || events[1] == (EV_ADC | 3 << 8 | 3));
		assert(!traffic == !monitor && !chip.playback_lock.held);
	}
	setup(true, false);
	adc_ret = -EREMOTEIO;
	assert(max98396_component_probe(&component) == -EREMOTEIO);
	assert(probes == 1 && !chip.playback_failed);
	setup(true, false);
	probe_ret = -EINVAL;
	assert(max98396_component_probe(&component) == -EINVAL);
	assert(probes == 1 && !traffic && !bus.values[MAX98396_R20C7_ADC_CFG]);
	setup(true, false);
	chip.playback_failed = true;
	assert(max98396_component_probe(&component) == -EIO);
	assert(!probes && !traffic);
	printf("PASS adc enable\n");
}

static void sample(void)
{
	assert(chip.monitor_work.pending);
	chip.monitor_work.pending = false;
	max98396_monitor(&chip.monitor_work.work);
	assert(!chip.playback_lock.held);
}

static const unsigned int status_regs[8] = {
	MAX98396_R2001_INT_RAW1, MAX98396_R2002_INT_RAW2,
	MAX98396_R2003_INT_RAW3, MAX98396_R2004_INT_RAW4,
	MAX98396_R2006_INT_STATE1, MAX98396_R2007_INT_STATE2,
	MAX98396_R2008_INT_STATE3, MAX98396_R2009_INT_STATE4,
};

static void check_trip(int code, int nreads, int stored_count, int latch)
{
	char text[200];
	int seen[8], status_reads = 0;
	const int stored[8] = { 17, 34, 51, 68, 85, 102, 119, 136 };

	assert(!chip.monitor_active && chip.playback_failed && !chip.monitor_work.pending);
	assert(bus.only && bus.dirty && !queued && gpio_read == 1);
	assert(nevents >= 2 + nreads);
	assert(events[nevents - 2] == (EV_GPIO | 1));
	assert(events[nevents - 1] == (EV_WRITE | MAX98396_R210F_GLOBAL_EN));
	for (int i = 0; i < nevents; i++) {
		assert(i == nevents - 2 || events[i] != (EV_GPIO | 1));
		for (int j = 0; j < 8; j++)
			if (events[i] == (int)(EV_READ | status_regs[j]))
				status_reads++;
	}
	assert(status_reads == nreads);
	for (int i = 0; i < nreads; i++)
		assert(events[nevents - 2 - nreads + i] == (int)(EV_READ | status_regs[i]));
	for (int i = 0; i < 8; i++)
		seen[i] = i < stored_count ? stored[i] : -1;
	snprintf(text, sizeof(text),
		 "speaker monitor failed, reset requested: %d, raw %d %d %d %d, state %d %d %d %d\n",
		 code, seen[0], seen[1], seen[2], seen[3], seen[4], seen[5], seen[6], seen[7]);
	assert(nlog == 2 && loglevels[1] == 'E' && !strcmp(loglines[1], text));
	expect_log(0, latch);
}

static void raw_status(void)
{
	int trips = 0;

	setup(true, true);
	sample();
	assert(chip.monitor_active && !chip.playback_failed && queued == 1 && !nlog && !cancels);
	for (int i = 0; i < nevents; i++)
		for (int j = 0; j < 8; j++)
			assert(events[i] != (int)(EV_READ | status_regs[j]));

	setup(true, true);
	bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
	sample();
	check_trip(-5, 8, 8, -ENXIO);
	trips++;

	setup(true, true);
	bus.values[MAX98396_R210F_GLOBAL_EN] = 0;
	sample();
	check_trip(-5, 8, 8, -ENXIO);
	trips++;

	setup(true, true);
	fail_code = -EIO;
	fail_reg = fail_last = MAX98396_R2091_AMP_PATH_GAIN;
	sample();
	check_trip(-5, 8, 8, -ENXIO);
	trips++;

	setup(true, true);
	reset_works = 0;
	bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
	sample();
	check_trip(-5, 8, 8, 0);
	assert(bus.values[MAX98396_R210F_GLOBAL_EN] == 0);
	trips++;

	for (int slot = 0; slot < 8; slot++) {
		setup(true, true);
		bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
		fail_reg = fail_last = status_regs[slot];
		sample();
		check_trip(-5, slot + 1, slot, -ENXIO);
		trips++;
	}

	setup(true, true);
	fail_reg = MAX98396_R2001_INT_RAW1;
	fail_last = MAX98396_R2009_INT_STATE4;
	bus.values[MAX98396_R2090_AMP_VOL_CTRL] = 0;
	sample();
	check_trip(-5, 1, 0, -ENXIO);
	trips++;

	for (int code = 0; code < 2; code++) {
		for (int reg = 0; reg < 2; reg++) {
			setup(true, true);
			fail_code = code ? -ETIMEDOUT : -EREMOTEIO;
			fail_reg = fail_last = reg ? MAX98396_R210F_GLOBAL_EN : MAX98396_R2091_AMP_PATH_GAIN;
			sample();
			check_trip(fail_code, 0, 0, -ENXIO);
			trips++;
		}
	}

	setup(true, true);
	bus_down = 1;
	sample();
	check_trip(-121, 0, 0, -121);
	trips++;

	setup(true, true);
	bus_down = 1;
	fail_code = -ETIMEDOUT;
	reset_works = 0;
	sample();
	check_trip(-110, 0, 0, -110);
	trips++;
	printf("PASS raw status trips=%d\n", trips);
}

static void visible(void)
{
	static const struct { const char *name; umode_t mode; } files[] = {
		{ "speaker_fault", 0444 }, { "speaker_silence", 0200 }, { "speaker_pvdd_mv", 0444 },
		{ "speaker_vbat_mv", 0444 }, { "speaker_temp_mc", 0444 },
	};
	const struct attribute_group *group = max98396_speaker_groups[0];
	struct kobject kobj = { &dev };
	int n = 0;

	assert(group == &max98396_speaker_group && !max98396_speaker_groups[1]);
	for (; group->attrs[n]; n++) {
		assert((size_t)n < ARRAY_SIZE(files));
		assert(!strcmp(group->attrs[n]->name, files[n].name) && group->attrs[n]->mode == files[n].mode);
		setup(true, false);
		assert(group->is_visible(&kobj, group->attrs[n], n) == files[n].mode);
		setup(false, false);
		assert(group->is_visible(&kobj, group->attrs[n], n) == 0);
	}
	assert(n == 5);
	printf("PASS visibility files=%d\n", n);
}

int main(void)
{
	faults();
	silence();
	latch_paths();
	supplies();
	adc_enable();
	raw_status();
	visible();
	return 0;
}
