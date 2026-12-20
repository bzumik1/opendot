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
};

static int transmit(void *context, const void *data, size_t count)
{
	struct bus *bus = context;
	unsigned int pos = bus->pos;
	u8 red = bus->step < 2 ? 7 : 0;
	u8 level = bus->step == 1 || bus->step == 2 ? 19 : 0;
	u8 lp[][2] = { { 11, level }, { 29, red }, { 30, 2 * red }, { 31, 3 * red } };
	u8 is[][4] = { { 0x52, 2 * red, red, 3 * red }, { 7, bus->step ? level : 255 }, { 0x6d, 0 } };
	bool ti = bus->width == 4;

	if (!ti && bus->step == 1) {
		is[0][1] = 11;
		is[0][2] = 7;
		is[0][3] = 17;
	}
	if (!mutex_is_locked(&bus->led->led_access) || bus->step >= 4 ||
	    count != (!ti && !pos ? 4 : 2) ||
	    memcmp(data, ti ? lp[pos] : is[pos], count))
		panic("LED-FAIL bus %u step %u pos %u", bus->width, bus->step, pos);
	if (pos == bus->fail) {
		bus->fail++;
		bus->pos = 0;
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
		if (bus->step == 4)
			pr_notice("LED-BUS width=%u complete\n", bus->width);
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
