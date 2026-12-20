#include <linux/device.h>
#include <linux/init.h>
#include <linux/led-class-multicolor.h>

struct probe {
	struct led_classdev_mc mc;
	struct mc_subled rgb[3];
	unsigned int calls;
};

static struct probe probes[2];

static struct probe *from_led(struct led_classdev *led)
{
	return container_of(lcdev_to_mccdev(led), struct probe, mc);
}

static void record(struct led_classdev *led, enum led_brightness brightness)
{
	from_led(led)->calls++;
}

static ssize_t calls_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	return sysfs_emit(buf, "%u\n", from_led(dev_get_drvdata(dev))->calls);
}
static DEVICE_ATTR_RO(calls);

static void __init add_probe(struct device *parent, struct probe *probe,
			     const char *name, unsigned int max)
{
	struct led_classdev *led = &probe->mc.led_cdev;

	led->name = name;
	led->max_brightness = max;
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
	add_probe(parent, &probes[0], "probe255", 255);
	add_probe(parent, &probes[1], "probe31", 31);
	return 0;
}
late_initcall(register_probes);
