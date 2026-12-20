#include <linux/device.h>
#include <linux/init.h>
#include <linux/led-class-multicolor.h>
#include <linux/regmap.h>
#include "lp.inc"
#include "is.inc"

static struct is31fl3246 issi_chip;

struct bus {
	struct led_classdev *led;
	unsigned int width;
	unsigned int step;
	unsigned int fail;
	unsigned int pos;
	unsigned int reads;
	bool blank;
	unsigned int blanks;
	unsigned int blank_failed;
};

static int transmit(void *context, const void *data, size_t count)
{
	struct bus *bus = context;
	unsigned int pos = bus->pos;
	u8 red = bus->step < 2 ? 7 : 0;
	u8 level = bus->step == 1 || bus->step == 2 ? 19 : 0;
	u8 lp[][2] = { { 11, level }, { 29, red }, { 30, 2 * red }, { 31, 3 * red }, { 11, level } };
	u8 (*ti_seq)[2] = level ? lp + 1 : lp;
	static const u8 blank[2] = { 11, 0 };
	u8 is[][4] = { { 0x52, 2 * red, red, 3 * red }, { 7, bus->step ? level : 255 }, { 0x6d, 0 } };
	bool ti = bus->width == 4;

	if (!ti && bus->step == 1) {
		is[0][1] = 11;
		is[0][2] = 7;
		is[0][3] = 17;
	}
	if (!mutex_is_locked(&bus->led->led_access))
		panic("LED-FAIL bus %u step %u pos %u unlocked", bus->width, bus->step, pos);
	if (bus->blank) {
		bus->blank = false;
		if (count != sizeof(blank) || memcmp(data, blank, sizeof(blank)))
			panic("LED-FAIL blank step %u fail %u", bus->step, bus->fail);
		if (++bus->blanks % 2 == 0) {
			bus->blank_failed++;
			return -EIO;
		}
		return 0;
	}
	if (bus->step >= 4 || count != (!ti && !pos ? 4 : 2) ||
	    memcmp(data, ti ? ti_seq[pos] : is[pos], count))
		panic("LED-FAIL bus %u step %u pos %u", bus->width, bus->step, pos);
	if (pos == bus->fail) {
		bus->fail++;
		bus->pos = 0;
		bus->blank = ti;
		return -EREMOTEIO;
	}
	if (++bus->pos == bus->width) {
		bus->pos = 0;
		bus->fail = 0;
		bus->step++;
		if (!ti && bus->step == 1) {
			issi_chip.calib_enable = true;
			issi_chip.pwm_scaling[0] = 255;
			issi_chip.pwm_scaling[1] = 100;
			issi_chip.pwm_scaling[2] = 127;
			issi_chip.pwm_limit[0] = 255;
			issi_chip.pwm_limit[1] = 255;
			issi_chip.pwm_limit[2] = 17;
		}
		if (bus->step == 4) {
			if (ti && (bus->blanks != 16 || bus->blank_failed != 8))
				panic("LED-FAIL blank attempts %u failed %u",
				      bus->blanks, bus->blank_failed);
			pr_notice("LED-BUS width=%u complete\n", bus->width);
			if (ti)
				pr_notice("LED-BLANK attempts=16 failed=8\n");
		}
	}
	return 0;
}

static int receive(void *context, const void *reg, size_t size, void *val, size_t count)
{
	struct bus *bus = context;

	if (bus->width != 3 || size != 1 || count != 1 || *(const u8 *)reg != 7)
		panic("LED-FAIL unexpected bus read");
	switch (++bus->reads) {
	case 1:
		*(u8 *)val = 255;
		return 0;
	case 2:
		return -EREMOTEIO;
	case 3:
		*(u8 *)val = 0;
		return 0;
	default:
		panic("LED-FAIL extra bus read");
	}
}

static const struct regmap_bus synthetic = {
	.write = transmit,
	.read = receive,
};

static struct lp50xx ti_chip;
static struct lp50xx_led ti_led;
static struct mc_subled ti_rgb[3];
static struct is31fl3246_led issi_led;
static struct bus ti_bus = { .width = 4 };
static struct bus issi_bus = { .width = 3 };

static void __init attach(struct device *dev, struct bus *bus,
			  struct led_classdev_mc *mc, const char *name)
{
	bus->led = &mc->led_cdev;
	bus->led->name = name;
	bus->led->flags = LED_SYSFS_SYNC;
	mc->num_colors = 3;
	mc->subled_info[0].color_index = LED_COLOR_ID_RED;
	mc->subled_info[1].color_index = LED_COLOR_ID_GREEN;
	mc->subled_info[2].color_index = LED_COLOR_ID_BLUE;
	if (led_classdev_multicolor_register(dev, mc))
		panic("LED-FAIL bus registration");
}

static int __init test_bus(void)
{
	struct device *dev = root_device_register("led-bus");

	if (IS_ERR(dev))
		panic("LED-FAIL bus parent");
	ti_chip.dev = dev;
	ti_chip.chip_info = &lp50xx_chip_info_tbl[LP5036];
	mutex_init(&ti_chip.lock);
	ti_chip.regmap = regmap_init(dev, &synthetic, &ti_bus, &lp5036_regmap_config);
	if (IS_ERR(ti_chip.regmap))
		panic("LED-FAIL TI regmap");
	ti_led.led_number = 3;
	ti_led.priv = &ti_chip;
	ti_led.mc_cdev.subled_info = ti_rgb;
	ti_led.mc_cdev.led_cdev.brightness_set_blocking = lp50xx_brightness_set;
	attach(dev, &ti_bus, &ti_led.mc_cdev, "ti");

	mutex_init(&issi_chip.lock);
	issi_chip.regmap = regmap_init(dev, &synthetic, &issi_bus, &is31fl3246_uncached);
	if (IS_ERR(issi_chip.regmap))
		panic("LED-FAIL ISSI regmap");
	issi_led.module = 3;
	issi_led.priv = &issi_chip;
	issi_led.rgb_map[0] = 1;
	issi_led.rgb_map[1] = 0;
	issi_led.rgb_map[2] = 2;
	issi_led.mc_cdev.subled_info = issi_led.subled;
	issi_led.mc_cdev.led_cdev.brightness_set_blocking = is31fl3246_mc_set;
	issi_led.mc_cdev.led_cdev.brightness_get = is31fl3246_mc_get;
	attach(dev, &issi_bus, &issi_led.mc_cdev, "issi");
	return 0;
}
late_initcall(test_bus);

static struct is31fl3246 calib_chip;

static void __init check_calib(unsigned int color, unsigned int val, bool sync, unsigned int want)
{
	u8 got = is31fl3246_module_pwm(&calib_chip, color, val, sync);

	if (got != want)
		panic("LED-FAIL calib enable %u color %u val %u scale %u limit %u sync %u got %u want %u",
		      calib_chip.calib_enable, color, val, calib_chip.pwm_scaling[color],
		      calib_chip.pwm_limit[color], sync, got, want);
}

static int __init test_calib(void)
{
	static const u8 limits[] = { 0, 17, 255 };
	unsigned int color, val, scale, limit, scaled;

	mutex_init(&calib_chip.lock);
	guard(mutex)(&calib_chip.lock);

	calib_chip.calib_enable = false;
	for (color = 0; color < IS31FL3246_COLORS; color++) {
		calib_chip.pwm_scaling[color] = 0;
		calib_chip.pwm_limit[color] = 0;
		for (val = 0; val <= U8_MAX; val++) {
			check_calib(color, val, true, val);
			check_calib(color, val, false, val);
		}
	}

	calib_chip.calib_enable = true;
	for (color = 0; color < IS31FL3246_COLORS; color++) {
		for (scale = 0; scale <= U8_MAX; scale++) {
			calib_chip.pwm_scaling[color] = scale;
			for (limit = 0; limit < ARRAY_SIZE(limits); limit++) {
				calib_chip.pwm_limit[color] = limits[limit];
				for (val = 0; val <= U8_MAX; val++) {
					scaled = min(val * scale / 127,
						     (unsigned int)limits[limit]);
					check_calib(color, val, true, min(val, scaled));
					check_calib(color, val, false, scaled);
				}
			}
		}
	}

	pr_notice("LED-CALIB colors=%u levels=%u scales=%u limits=%zu\n",
		  IS31FL3246_COLORS, U8_MAX + 1, U8_MAX + 1, ARRAY_SIZE(limits));
	return 0;
}
late_initcall(test_calib);

struct module_probe {
	unsigned int index;
	unsigned int writes;
};

static int module_write(void *context, const void *data, size_t count)
{
	struct module_probe *probe = context;
	unsigned int module = probe->index;
	unsigned int level = 8 + module;
	unsigned int mix = 20 + 3 * module;
	u8 expected[][2] = {
		{ mix, 3 }, { mix + 1, 5 }, { mix + 2, 7 }, { level, 1 },
		{ level, 0 }, { mix, 3 }, { mix + 1, 5 }, { mix + 2, 7 },
	};

	if (probe->writes >= ARRAY_SIZE(expected) || count != 2 ||
	    memcmp(data, expected[probe->writes], count))
		panic("LED-FAIL module %u write %u", module, probe->writes);
	probe->writes++;
	return 0;
}

static int module_read(void *context, const void *reg, size_t size, void *val, size_t count)
{
	panic("LED-FAIL unexpected module read");
}

static const struct regmap_bus module_bus = {
	.write = module_write,
	.read = module_read,
};

static int __init test_modules(void)
{
	struct module_probe probe = {};
	static struct lp50xx chip;
	struct mc_subled rgb[] = { { .intensity = 3 }, { .intensity = 5 }, { .intensity = 7 } };
	struct lp50xx_led led = { .priv = &chip };
	struct led_classdev *cdev = &led.mc_cdev.led_cdev;

	mutex_init(&chip.lock);
	chip.chip_info = &lp50xx_chip_info_tbl[LP5036];
	led.mc_cdev.num_colors = 3;
	led.mc_cdev.subled_info = rgb;
	cdev->flags = LED_SYSFS_SYNC;
	chip.regmap = regmap_init(NULL, &module_bus, &probe, &lp5036_regmap_config);
	if (IS_ERR(chip.regmap))
		panic("LED-FAIL module regmap");
	for (probe.index = 0; probe.index < 12; probe.index++) {
		led.led_number = probe.index;
		probe.writes = 0;
		if (lp50xx_brightness_set(cdev, 1) || lp50xx_brightness_set(cdev, 0) ||
		    probe.writes != 8)
			panic("LED-FAIL module sequence %u", probe.index);
	}
	led.led_number = -1;
	if (lp50xx_brightness_set(cdev, 1) != -EINVAL)
		panic("LED-FAIL negative module");
	led.led_number = 12;
	if (lp50xx_brightness_set(cdev, 1) != -EINVAL)
		panic("LED-FAIL high module");
	led.led_number = 0;
	led.ctrl_bank_enabled = true;
	if (lp50xx_brightness_set(cdev, 1) != -EINVAL)
		panic("LED-FAIL bank");
	led.ctrl_bank_enabled = false;
	led.mc_cdev.num_colors = 2;
	if (lp50xx_brightness_set(cdev, 1) != -EINVAL)
		panic("LED-FAIL short module");
	regmap_exit(chip.regmap);

	pr_notice("LED-MODULES count=12 writes=96 refused=4\n");
	return 0;
}
late_initcall(test_modules);
