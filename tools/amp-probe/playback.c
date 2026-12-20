#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdio.h>

struct regulator_bulk_data { int id; };
struct mutex { bool held; };
struct gpio_desc { int requests; };
#include "max98396.h"

struct regmap { unsigned int values[0x2300]; bool only, dirty; };
struct device { struct max98396_priv *priv; };
#define dev_get_drvdata(d) ((d)->priv)
#define regcache_cache_only(m, b) ((m)->only = (b))
#define regcache_mark_dirty(m) ((m)->dirty = true)
#define max98396_reset(m, d) transfer()
#define regcache_sync(m) transfer()
#define regulator_bulk_enable(n, p) transfer()
#define regulator_bulk_disable(n, p) transfer()
#define regulator_enable(r) transfer()
#define regulator_disable(r) transfer()
struct snd_soc_component { struct max98396_priv *priv; };
struct snd_soc_dai { struct snd_soc_component *component; };
struct snd_pcm_substream;
struct snd_pcm_hw_params { unsigned int rate; };
struct snd_soc_dapm_context { struct snd_soc_component *component; };
struct snd_soc_dapm_widget { struct snd_soc_dapm_context *dapm; };
struct soc_enum { unsigned int items, shift_l; };
struct snd_kcontrol { struct snd_soc_dapm_context *dapm; struct soc_enum *private_value; };
struct snd_ctl_elem_value { struct { struct { unsigned int item[1]; } enumerated; } value; };

#define SND_SOC_DAIFMT_INV_MASK 0xf00
#define SND_SOC_DAIFMT_NB_NF 0
#define SND_SOC_DAIFMT_NB_IF 0x200
#define SND_SOC_DAIFMT_IB_NF 0x300
#define SND_SOC_DAIFMT_IB_IF 0x400
#define SND_SOC_DAIFMT_FORMAT_MASK 15
#define SND_SOC_DAIFMT_I2S 1
#define SND_SOC_DAIFMT_LEFT_J 3
#define SND_SOC_DAIFMT_DSP_A 4
#define SND_SOC_DAIFMT_DSP_B 5
#define SND_SOC_DAPM_POST_PMU 2
#define SND_SOC_DAPM_PRE_PMD 4
#define dev_dbg(...) ((void)0)
#define dev_err(...) ((void)0)
#define ARRAY_SIZE(x) (sizeof(x) / sizeof((x)[0]))
#define params_rate(p) ((p)->rate)
#define params_channels(p) 2
#define params_format(p) 32
#define snd_pcm_format_width(x) (x)
#define snd_soc_component_get_drvdata(c) ((c)->priv)
#define snd_soc_dapm_to_component(d) ((d)->component)
#define snd_soc_dapm_kcontrol_component(k) ((k)->dapm->component)
#define snd_soc_dapm_kcontrol_dapm(k) ((k)->dapm)
#define snd_soc_enum_item_to_val(e, v) (v)

static struct max98396_priv chip;
static int calls, fail, mismatch, delays, updates, enables;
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
#define snd_soc_dapm_mux_update_power(d, k, v, e, p) do { \
	assert(!(d)->component->priv->playback_lock.held); updates++; \
} while (0)

static int transfer(void)
{
	assert(chip.playback_lock.held);
	calls++;
	return calls == fail || fail == -1 ? -EREMOTEIO : 0;
}

static void gpiod_set_value_cansleep(struct gpio_desc *gpio, int level)
{
	assert(level == 1 && chip.playback_lock.held && chip.playback_failed);
	gpio->requests++;
}

static void usleep_range(int min, int max)
{
	assert(min == 11000 && max == 12000 && chip.playback_lock.held);
	delays++;
}

static int regmap_read_bypassed(struct regmap *m, unsigned int reg, unsigned int *value)
{
	int ret = transfer();
	if (!ret)
		*value = m->values[reg] ^ (calls == mismatch);
	return ret;
}

static int regmap_read(struct regmap *m, unsigned int reg, int *value)
{
	int ret = transfer();
	if (!ret)
		*value = m->values[reg];
	return ret;
}

static int regmap_update_bits_check(struct regmap *m, unsigned int reg,
				    unsigned int mask, unsigned int value, bool *changed)
{
	int ret = transfer();
	if (!ret) {
		unsigned int old = m->values[reg];
		m->values[reg] = (old & ~mask) | (value & mask);
		*changed = old != m->values[reg];
		if (reg == MAX98396_R210F_GLOBAL_EN && value)
			enables++;
	}
	return ret;
}

static int regmap_update_bits(struct regmap *m, unsigned int reg,
			      unsigned int mask, unsigned int value)
{
	bool changed;
	return regmap_update_bits_check(m, reg, mask, value, &changed);
}

static int regmap_write(struct regmap *m, unsigned int reg, unsigned int value)
{
	return regmap_update_bits(m, reg, ~0U, value);
}

struct i2c_client { struct max98396_priv *priv; int irq; };
#define i2c_get_clientdata(c) ((c)->priv)
static int disabled;

static void disable_irq(int irq)
{
	assert(chip.playback_failed && !chip.playback_lock.held);
	assert(irq == 7 && !disabled);
	disabled++;
}

static int probes, probe_ret;

static int max98396_probe(struct snd_soc_component *component)
{
	assert(component->priv == &chip && chip.playback_lock.held);
	probes++;
	return probe_ret;
}

#include "playback.inc"

enum action { START, STOP, FORMAT, PARAMS, SLOTS, GET, PUT, PROBE, REMOVE };

static int run(enum action action)
{
	struct snd_soc_component component = { &chip };
	struct snd_soc_dai dai = { &component };
	struct snd_soc_dapm_context dapm = { &component };
	struct snd_soc_dapm_widget widget = { &dapm };
	struct snd_pcm_hw_params params = { 96000 };
	struct soc_enum e = { 3, 0 };
	struct snd_kcontrol control = { &dapm, &e };
	struct snd_ctl_elem_value value = {0};

	switch (action) {
	case START: return max98396_dac_event(&widget, NULL, SND_SOC_DAPM_POST_PMU);
	case STOP: return max98396_dac_event(&widget, NULL, SND_SOC_DAPM_PRE_PMD);
	case FORMAT: return max98396_dai_set_fmt(&dai, SND_SOC_DAIFMT_LEFT_J);
	case PARAMS: return max98396_dai_hw_params(NULL, &params, &dai);
	case SLOTS: return max98396_dai_tdm_slot(&dai, 3, 3, 2, 32);
	case GET: return max98396_mux_get(&control, &value);
	case PUT:
		value.value.enumerated.item[0] = 1;
		return max98396_mux_put(&control, &value);
	case PROBE: return max98396_component_probe(&component);
	case REMOVE: max98396_component_remove(&component); return 0;
	}
	return -EINVAL;
}

static void setup(int id, bool on)
{
	static struct gpio_desc gpio;
	static struct regmap bus;
	gpio.requests = 0;
	bus = (struct regmap){0};
	bus.values[MAX98396_R20AF_AMP_EN] = 1;
	bus.values[MAX98396_R210F_GLOBAL_EN] = on;
	chip = (struct max98396_priv){ .regmap = &bus, .reset_gpio = &gpio,
		.device_id = id, .interleave_mode = id != 0 };
	calls = fail = mismatch = delays = updates = enables = 0;
}

static void locked_out(void)
{
	int n = calls;
	struct device dev = { &chip };
	assert(chip.playback_failed && !chip.playback_lock.held);
	for (int i = 0; i < 2; i++) {
		assert(max98396_suspend(&dev) == 0);
		assert(max98396_resume(&dev) == 0);
	}
	assert(calls == n);
	for (int action = START; action <= PUT; action++)
		assert(run(action) == -EIO);
	if (!chip.reset_gpio)
		n++;
	else
		assert(chip.regmap->only && chip.regmap->dirty);
	assert(calls == n && !updates && !chip.playback_lock.held);
	if (chip.reset_gpio)
		assert(chip.reset_gpio->requests == 1);
}

static void teardown(int id, bool gpio, int irq, int fault, bool on)
{
	struct i2c_client client = { &chip, irq };

	setup(id, on);
	if (!gpio)
		chip.reset_gpio = NULL;
	disabled = 0;
	if (fault == 3)
		mismatch = 2;
	else
		fail = fault;
	if (irq < 0)
		max98396_stop(&client);
	else
		max98396_shutdown(&client);
	assert(disabled == (irq > 0));
	int expected = fail == 1 || fail == -1 ? 1 : 2;
	if (!gpio && fault)
		expected++;
	assert(calls == expected && !enables);
	assert(delays == (fail != 1 && fail != -1));
	assert(chip.regmap->values[MAX98396_R210F_GLOBAL_EN] ==
	       (on && (fail == -1 || (gpio && fail == 1))));
	fail = 0;
	max98396_stop(&client);
	assert(calls == expected + !gpio);
	if (!gpio)
		assert(!chip.regmap->values[MAX98396_R210F_GLOBAL_EN]);
	locked_out();
}

static void card_remove(int id, bool gpio, int fault, bool on)
{
	setup(id, on);
	if (!gpio)
		chip.reset_gpio = NULL;
	probes = probe_ret = 0;
	if (fault == 3)
		mismatch = 2;
	else
		fail = fault;

	assert(run(REMOVE) == 0);

	int expected = fail == 1 || fail == -1 ? 1 : 2;
	if (!gpio && fault)
		expected++;
	assert(calls == expected && !enables && !probes);
	assert(delays == (fail != 1 && fail != -1));
	assert(chip.regmap->values[MAX98396_R210F_GLOBAL_EN] ==
	       (on && (fail == -1 || (gpio && fail == 1))));
	assert(chip.playback_failed == (fault != 0) && !chip.playback_lock.held);
	if (gpio)
		assert(chip.reset_gpio->requests == (fault != 0));

	if (!fault) {
		int n = calls;
		assert(run(PROBE) == 0 && probes == 1 && calls == n);
		probe_ret = -EINVAL;
		assert(run(PROBE) == -EINVAL && probes == 2 && calls == n);
		assert(!chip.playback_failed && !chip.playback_lock.held);
	} else {
		int n = calls;
		assert(run(PROBE) == -EIO && !probes && calls == n);
		assert(!chip.playback_lock.held);
		fail = mismatch = 0;
		assert(run(REMOVE) == 0 && calls == n + !gpio && !probes);
		if (!gpio)
			assert(!chip.regmap->values[MAX98396_R210F_GLOBAL_EN]);
		assert(run(PROBE) == -EIO && !probes);
		locked_out();
	}
}

int main(void)
{
	int errors = 0, stops = 0;
	for (int id = 0; id <= 1; id++)
		for (int gpio = 0; gpio <= 1; gpio++)
			for (int i = 0; i < 3; i++)
				for (int fault = -1; fault <= 3; fault++) {
					int irq = (int[]){-1, 0, 7}[i];
					teardown(id, gpio, irq, fault, false);
					teardown(id, gpio, irq, fault, true);
					stops += 2;
				}
	assert(stops == 120);
	printf("PASS teardown cases=%d\n", stops);
	for (int id = 0; id <= 1; id++) {
		for (int action = START; action <= PUT; action++) {
			for (int on = 0; on <= 1; on++) {
				setup(id, on);
				assert(run(action) == (action == PUT));
				assert(!chip.playback_failed && !chip.playback_lock.held);
				assert(updates == (action == PUT));
				assert(chip.regmap->values[MAX98396_R210F_GLOBAL_EN] ==
				       (action == START || (action != STOP && on)));
				if (action <= STOP)
					assert(delays == 1 && calls == (action == START ? 3 : 2));
				if (on && action >= FORMAT && action <= SLOTS)
					assert(delays == 2 && enables == 1);
				int total = calls;
				for (int i = 1; i <= total; i++) {
					setup(id, on);
					fail = i;
					assert(run(action) == -EREMOTEIO && calls == i);
					locked_out();
					errors++;
				}
			}
		}
		for (int action = FORMAT; action <= SLOTS; action++) {
			for (int i = 0; i <= 1; i++) {
				setup(id, true);
				chip.regmap->values[MAX98396_R2041_PCM_MODE_CFG] =
					MAX98396_PCM_FORMAT_LJ | MAX98396_PCM_MODE_CFG_CHANSZ_32;
				chip.regmap->values[MAX98396_R2042_PCM_CLK_SETUP] = MAX98396_BSEL_64;
				chip.regmap->values[MAX98396_R2043_PCM_SR_SETUP] = MAX98396_PCM_SR_96000;
				if (i) {
					fail = 3;
					assert(run(action) == -EREMOTEIO && calls == 3);
					locked_out();
					errors++;
				} else {
					assert(run(action) == 0 && calls > 3 && !delays && !enables);
				}
			}
		}
		for (int i = 0; i < 3; i++) {
			setup(id, i == 2);
			mismatch = (int[]){1, 3, 2}[i];
			assert(run(i == 2 ? STOP : START) == -EIO);
			assert(calls == mismatch && enables == (i == 1));
			locked_out();
		}
		setup(id, true);
		chip.reset_gpio = NULL;
		fail = 1;
		assert(run(STOP) == -EREMOTEIO);
		assert(calls == 2 && !chip.regmap->values[MAX98396_R210F_GLOBAL_EN]);
		locked_out();
		setup(id, true);
		chip.reset_gpio = NULL;
		fail = -1;
		assert(run(STOP) == -EREMOTEIO && calls == 2);
		assert(chip.regmap->values[MAX98396_R210F_GLOBAL_EN] == 1);
		fail = 0;
		locked_out();
		assert(!chip.regmap->values[MAX98396_R210F_GLOBAL_EN]);
	}
	printf("PASS playback faults=%d mismatches=6 without_gpio=4\n", errors);
	int removals = 0, rebinds = 0, blocked = 0;
	for (int id = 0; id <= 1; id++)
		for (int gpio = 0; gpio <= 1; gpio++)
			for (int on = 0; on <= 1; on++)
				for (int fault = -1; fault <= 3; fault++) {
					card_remove(id, gpio != 0, fault, on != 0);
					removals++;
					if (fault)
						blocked++;
					else
						rebinds++;
				}
	assert(removals == 40 && rebinds == 8 && blocked == 32);
	printf("PASS card removal cases=%d rebinds=%d blocked=%d\n",
	       removals, rebinds, blocked);
	return 0;
}
