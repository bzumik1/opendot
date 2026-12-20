#include <linux/device.h>
#include <linux/init.h>
#include <linux/moduleparam.h>
#include <linux/platform_device.h>
#include <linux/led-class-multicolor.h>

struct module_probe {
	struct led_classdev_mc mc;
	struct mc_subled rgb[3];
	char name[40];
	unsigned int applied[4];
	unsigned int calls;
	unsigned int errors;
	unsigned int fail;
};

static struct module_probe modules[3][12];
static bool issi_panel;
module_param(issi_panel, bool, 0);

static struct module_probe *probe(struct led_classdev *led)
{
	return container_of(lcdev_to_mccdev(led), struct module_probe, mc);
}

static int transfer(struct led_classdev *led, enum led_brightness level)
{
	struct module_probe *p = probe(led);

	lockdep_assert_held(&led->led_access);
	p->calls++;
	if (p->fail) {
		p->fail--;
		p->errors++;
		return -EREMOTEIO;
	}
	p->applied[0] = level;
	for (int i = 0; i < 3; i++)
		p->applied[i + 1] = p->rgb[i].intensity;
	return 0;
}

static ssize_t applied_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	struct led_classdev *led = dev_get_drvdata(dev);
	struct module_probe *p = probe(led);

	guard(mutex)(&led->led_access);
	return sysfs_emit(buf, "%u %u %u %u %u %u\n",
			  p->applied[0], p->applied[1], p->applied[2],
			  p->applied[3], p->calls, p->errors);
}
static DEVICE_ATTR_RO(applied);

static ssize_t fail_next_store(struct device *dev, struct device_attribute *attr,
			       const char *buf, size_t count)
{
	struct led_classdev *led = dev_get_drvdata(dev);
	unsigned int n;

	if (kstrtouint(buf, 10, &n) || n > 10)
		return -EINVAL;
	guard(mutex)(&led->led_access);
	probe(led)->fail = n;
	return count;
}
static DEVICE_ATTR_WO(fail_next);

static void register_bank(struct device *parent, int bank)
{
	bool chip = bank == 1 || (bank == 2 && issi_panel);

	for (int i = 0; i < 12; i++) {
		struct module_probe *p = &modules[bank][i];
		struct led_classdev *led = &p->mc.led_cdev;

		snprintf(p->name, sizeof(p->name), "%s%s:ledmod_%d",
			 bank == 2 ? "" : "lab-",
			 chip ? "is31fl3246" : "lp5036", i);
		led->name = p->name;
		led->max_brightness = 255;
		led->brightness = chip ? 255 : 0;
		p->applied[0] = led->brightness;
		led->flags = LED_SYSFS_SYNC;
		led->brightness_set_blocking = transfer;
		p->rgb[chip ? 0 : 1].color_index = LED_COLOR_ID_RED;
		p->rgb[chip ? 1 : 0].color_index = LED_COLOR_ID_GREEN;
		p->rgb[2].color_index = LED_COLOR_ID_BLUE;
		p->mc.num_colors = ARRAY_SIZE(p->rgb);
		p->mc.subled_info = p->rgb;
		if (led_classdev_multicolor_register(parent, &p->mc) ||
		    device_create_file(led->dev, &dev_attr_applied) ||
		    device_create_file(led->dev, &dev_attr_fail_next))
			panic("LED-FAIL register %s", p->name);
	}
}

static int panel_probe(struct platform_device *pdev)
{
	register_bank(&pdev->dev, 2);
	return 0;
}

static struct platform_driver panel_driver = {
	.probe = panel_probe,
	.driver.name = "lp50xx",
};

static int __init register_rings(void)
{
	struct device *parent = root_device_register("ring-lab");

	if (IS_ERR(parent))
		panic("LED-FAIL ring parent");
	register_bank(parent, 0);
	register_bank(parent, 1);
	if (issi_panel)
		panel_driver.driver.name = "is31fl3246_led";
	if (platform_driver_register(&panel_driver) ||
	    IS_ERR(platform_device_register_simple(panel_driver.driver.name, -1, NULL, 0)))
		panic("LED-FAIL panel");
	return 0;
}
late_initcall(register_rings);
