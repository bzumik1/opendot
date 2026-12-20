#include <linux/device.h>
#include <linux/init.h>
#include <linux/led-class-multicolor.h>

struct probe {
	struct led_classdev_mc mc;
	struct mc_subled rgb[3];
	unsigned int calls;
};

static struct probe probes[4];

static struct probe *from_led(struct led_classdev *led)
{
	return container_of(lcdev_to_mccdev(led), struct probe, mc);
}

static void record(struct led_classdev *led, enum led_brightness brightness)
{
	from_led(led)->calls++;
}

static int transfer(struct led_classdev *led, enum led_brightness brightness)
{
	struct probe *probe = from_led(led);
	unsigned int n = ++probe->calls;
	unsigned int expected = n <= 4 ? 7 : 0;

	if (!mutex_is_locked(&led->led_access) || n > 8 ||
	    brightness != (n >= 3 && n <= 6 ? 19 : 0) ||
	    probe->rgb[0].intensity != expected ||
	    probe->rgb[1].intensity != expected * 2 ||
	    probe->rgb[2].intensity != expected * 3)
		panic("LED-FAIL transfer %u", n);
	if (n % 2)
		return n == 1 || n == 5 ? -EREMOTEIO : -EIO;
	return 0;
}

static ssize_t calls_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	return sysfs_emit(buf, "%u\n", from_led(dev_get_drvdata(dev))->calls);
}
static DEVICE_ATTR_RO(calls);

static void __init add_probe(struct device *parent, struct probe *probe,
			     const char *name, unsigned int max, int flags)
{
	struct led_classdev *led = &probe->mc.led_cdev;

	led->name = name;
	led->max_brightness = max;
	led->flags = flags;
	if (flags & LED_SYSFS_SYNC)
		led->brightness_set_blocking = transfer;
	else
		led->brightness_set = record;
	probe->rgb[0].color_index = LED_COLOR_ID_RED;
	probe->rgb[1].color_index = LED_COLOR_ID_GREEN;
	probe->rgb[2].color_index = LED_COLOR_ID_BLUE;
	probe->mc.num_colors = ARRAY_SIZE(probe->rgb);
	probe->mc.subled_info = probe->rgb;
	if (led_classdev_multicolor_register(parent, &probe->mc) ||
	    device_create_file(led->dev, &dev_attr_calls))
		panic("LED-FAIL register %s", name);
}

static int __init register_probes(void)
{
	struct device *parent = root_device_register("led-lab");

	if (IS_ERR(parent))
		panic("LED-FAIL parent");
	add_probe(parent, &probes[0], "probe255", 255, 0);
	add_probe(parent, &probes[1], "probe31", 31, 0);
	add_probe(parent, &probes[2], "sync", 255, LED_SYSFS_SYNC);
	add_probe(parent, &probes[3], "suspended", 255, LED_SYSFS_SYNC | LED_SUSPENDED);
	return 0;
}
late_initcall(register_probes);
