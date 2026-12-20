#include <assert.h>
#include <errno.h>
#include <limits.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef unsigned int u32;
struct regulator_bulk_data { int id; };
struct mutex { int held; };
#include "max98396.h"

#define BIT(n) (1U << (n))
#define ARRAY_SIZE(x) (sizeof(x) / sizeof((x)[0]))
#define fls(x) (32 - __builtin_clz(x))
#define unlikely(x) (x)
#define kzalloc(size, flags) calloc(1, size)
#define kfree free
#define __free(fn) __attribute__((cleanup(release)))
#define dev_err_probe(dev, error, ...) ((void)(dev), (error))
#define dev_info(...) ((void)0)
#define dev_err(...) ((void)0)
#define dev_warn_ratelimited(...) ((void)0)
#define SNDRV_CTL_ELEM_TYPE_INTEGER 2
#define SNDRV_CTL_ELEM_TYPE_BOOLEAN 1
#define snd_kcontrol_chip(k) ((k)->component)
#define snd_soc_volsw_is_stereo(mc) ((mc)->reg != (mc)->rreg || (mc)->shift != (mc)->rshift)
#define snd_soc_substream_to_rtd(s) (s)
#define snd_soc_card_get_drvdata(c) ((c)->priv)
#define snd_pcm_substream snd_soc_pcm_runtime

#include "profile.inc"

struct device_node {
	const char *names[5];
	u32 initial[5], max[5], regs[9];
	int size, words, enabled;
};
struct device { struct device_node *of_node; };
struct snd_soc_card { struct device *dev; struct mendocino_priv *priv; };
struct link { int id; };
struct snd_soc_pcm_runtime { struct snd_soc_card *card; struct link *dai_link; };
struct regmap { u32 cached[0x2200], chip[0x2200]; };
struct snd_soc_component { struct regmap *regmap; };
struct snd_ctl_elem_info {
	int type, count;
	struct { struct { long min, max; } integer; } value;
};
struct snd_ctl_elem_value { struct { struct { long value[2]; } integer; } value; };
struct soc_mixer_control { int reg, rreg, shift, rshift, min, max, platform_max, sign_bit, invert; };
struct snd_kcontrol {
	struct { const char *name; } id;
	struct snd_soc_component *component;
	struct soc_mixer_control *private_value;
	int (*info)(struct snd_kcontrol *, struct snd_ctl_elem_info *);
	int (*get)(struct snd_kcontrol *, struct snd_ctl_elem_value *);
	int (*put)(struct snd_kcontrol *, struct snd_ctl_elem_value *);
};

static void release(struct snd_ctl_elem_value **p) { free(*p); }
static struct snd_kcontrol controls[5];
static struct regmap bus;
static struct snd_soc_component amp = { &bus };
static struct device_node node;
static struct device device = { &node };
static struct mendocino_priv state;
static struct snd_soc_card card = { &device, &state };
static struct link link = { DAI_LINK_ETDM2_OUT };
static struct snd_soc_pcm_runtime stream = { &card, &link };
static int reads, writes, fail_read, fail_write, flip_read;

static struct snd_kcontrol *snd_soc_card_get_kcontrol(struct snd_soc_card *c, const char *name)
{
	for (int i = 0; i < 5; i++)
		if (!strcmp(controls[i].id.name, name))
			return &controls[i];
	return NULL;
}

static unsigned int snd_soc_component_read(struct snd_soc_component *c, unsigned int reg)
{
	return c->regmap->cached[reg];
}

static int snd_soc_component_update_bits(struct snd_soc_component *c, unsigned int reg,
					 unsigned int mask, unsigned int value)
{
	u32 old = c->regmap->cached[reg];
	u32 updated = (old & ~mask) | (value & mask);
	if (++writes == fail_write)
		return -EREMOTEIO;
	c->regmap->cached[reg] = c->regmap->chip[reg] = updated;
	return updated != old;
}

static int regmap_read_bypassed(struct regmap *map, u32 reg, u32 *value)
{
	assert(map == &bus && reg < ARRAY_SIZE(map->chip));
	if (++reads == fail_read)
		return -ETIMEDOUT;
	*value = map->chip[reg];
	if (reads == flip_read)
		*value ^= reg == 0x2092 ? 0x38 : 1;
	return 0;
}

#include "volume.inc"

static int of_property_count_strings(struct device_node *n, const char *key)
{
	assert(!strcmp(key, OPENDOT_CONTROL_NAMES));
	return n->size;
}

static int of_property_count_u32_elems(struct device_node *n, const char *key)
{
	return !strcmp(key, OPENDOT_AMP_REGISTERS) ? n->words : n->size;
}

static int of_property_read_string_index(struct device_node *n, const char *key, int i, const char **v)
{
	assert(i >= 0 && i < 5 && !strcmp(key, OPENDOT_CONTROL_NAMES));
	*v = n->names[i];
	return 0;
}

static int of_property_read_u32_index(struct device_node *n, const char *key, int i, u32 *v)
{
	assert(i >= 0 && i < of_property_count_u32_elems(n, key));
	if (!strcmp(key, OPENDOT_AMP_REGISTERS))
		*v = n->regs[i];
	else if (!strcmp(key, OPENDOT_CONTROL_INITIAL))
		*v = n->initial[i];
	else {
		assert(!strcmp(key, OPENDOT_CONTROL_MAX));
		*v = n->max[i];
	}
	return 0;
}

static bool of_property_read_bool(struct device_node *n, const char *key)
{
	assert(!strcmp(key, OPENDOT_PLAYBACK_ENABLED));
	return n->enabled >= 0;
}

static bool of_find_property(struct device_node *n, const char *key, int *len)
{
	*len = n->enabled;
	return of_property_read_bool(n, key);
}

#include "limits.inc"

#define SOC_SINGLE(name, reg, shift, max, invert) \
	{ {name}, &amp, &(struct soc_mixer_control){reg, reg, shift, shift, 0, max, 0, 0, invert}, \
	  snd_soc_info_volsw, snd_soc_get_volsw, snd_soc_put_volsw }
#define SOC_SINGLE_TLV(name, reg, shift, max, invert, tlv) SOC_SINGLE(name, reg, shift, max, invert)
static const struct snd_kcontrol original[] = {
#include "controls.inc"
};
_Static_assert(ARRAY_SIZE(original) == 5, "unexpected codec controls");

static void setup(void)
{
	static struct soc_mixer_control values[5];
	for (int i = 0; i < 5; i++) {
		controls[i] = original[i];
		values[i] = *original[i].private_value;
		controls[i].private_value = &values[i];
	}
	node = (struct device_node){
		.names = {"Digital Volume", "Speaker Volume", "Safe Mode Switch",
			  "Ramp Up Switch", "Ramp Down Switch"},
		.initial = {0, 0, 1, 1, 1}, .max = {67, 1, 1, 1, 1},
		.regs = {0x21ff, 255, 0x41, 0x20af, 1, 0, 0x210f, 1, 0},
		.size = 5, .words = 9, .enabled = -1,
	};
	memset(&bus, 0, sizeof(bus));
	bus.chip[0x2091] = bus.cached[0x2091] = 11;
	bus.chip[0x2092] = bus.cached[0x2092] = 0x61;
	bus.chip[0x21ff] = 0x41;
	state = (struct mendocino_priv){ .playback_enabled = true };
	reads = writes = fail_read = fail_write = flip_read = 0;
}

static int refused;
static void reject(int error, bool untouched)
{
	assert(mendocino_late_probe(&card) == error);
	assert(!untouched || writes == 0);
	assert(mendocino_etdm_startup(&stream) == -EPERM);
	assert(mendocino_etdm_prepare(&stream) == -EPERM);
	refused++;
}

int main(void)
{
	setup();
	assert(mendocino_late_probe(&card) == 0);
	assert(bus.chip[0x2090] == 127 && bus.chip[0x2091] == 0 && bus.chip[0x2092] == 0x79);
	assert(reads == 11 && writes == 10);
	assert(mendocino_etdm_startup(&stream) == -EPERM && mendocino_etdm_prepare(&stream) == -EPERM);
	link.id = DAI_LINK_ETDM1_IN;
	assert(!mendocino_etdm_startup(&stream) && !mendocino_etdm_prepare(&stream));
	link.id = DAI_LINK_ETDM2_OUT;
	for (int i = 0; i < 5; i++) {
		setup(); node.names[i] = node.names[(i + 1) % 5]; reject(-EINVAL, true);
		setup(); node.initial[i] ^= 1; reject(-EINVAL, true);
		setup(); node.max[i]++; reject(-EINVAL, true);
		setup(); controls[i].private_value->reg++; reject(-EINVAL, true);
		setup(); controls[i].private_value->invert ^= 1; reject(-EINVAL, true);
		setup(); controls[i].id.name = "missing"; reject(-ENOENT, true);
	}
	for (int i = 0; i < 9; i++) {
		setup(); node.regs[i] ^= 1; reject(-EINVAL, true);
	}
	setup(); node.size = 4; reject(-EINVAL, true);
	setup(); node.words = 6; reject(-EINVAL, true);
	setup(); node.enabled = 4; reject(-EINVAL, true);
	for (int i = 1; i <= 11; i++) {
		setup(); fail_read = i; reject(-ETIMEDOUT, i <= 3);
		setup(); flip_read = i; reject(-EIO, i <= 3);
	}
	for (int i = 1; i <= 10; i++) {
		setup(); fail_write = i; reject(-EREMOTEIO, false);
	}
	setup();
	node.enabled = 0;
	assert(!mendocino_late_probe(&card));
	assert(!mendocino_etdm_startup(&stream));
	for (int i = 0; i < 5; i++) {
		struct snd_kcontrol *k = state.limits[i].kctl;
		assert(mendocino_control_put(k, node.max[i] + 1) == -EINVAL);
		assert(mendocino_control_put(k, node.max[i]) >= 0);
		assert(!mendocino_etdm_prepare(&stream));
		if (i >= 2) {
			assert(mendocino_control_put(k, 0) > 0);
			assert(mendocino_etdm_prepare(&stream) == -EIO);
			assert(mendocino_control_put(k, 1) > 0);
		}
	}
	bus.chip[0x2090] = 0;
	assert(mendocino_etdm_prepare(&stream) == -EIO);
	node.size = 0;
	reject(-EINVAL, false);
	printf("PASS speaker profile refusals=%d controls=5\n", refused);
	return 0;
}
