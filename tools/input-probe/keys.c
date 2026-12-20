#include <linux/module.h>
#include <linux/kernel.h>
#include <linux/init.h>
#include <linux/device.h>
#include <linux/err.h>
#include <linux/input.h>
#include <linux/mutex.h>
#include <linux/string.h>

static struct input_dev *key_lab_input;
static struct device *key_lab_root;
static DEFINE_MUTEX(key_lab_lock);
static bool key_lab_removed;

static int key_lab_register_input(void)
{
	int error;

	key_lab_input = input_allocate_device();
	if (!key_lab_input)
		return -ENOMEM;

	key_lab_input->dev.parent = key_lab_root;
	key_lab_input->name = "gpio-keys";
	key_lab_input->phys = "gpio-keys/input0";
	key_lab_input->id.bustype = BUS_HOST;
	key_lab_input->id.vendor = 0x0001;
	key_lab_input->id.product = 0x0001;
	key_lab_input->id.version = 0x0100;

	input_set_capability(key_lab_input, EV_KEY, KEY_MUTE);
	input_set_capability(key_lab_input, EV_KEY, KEY_VOLUMEDOWN);
	input_set_capability(key_lab_input, EV_KEY, KEY_VOLUMEUP);
	input_set_capability(key_lab_input, EV_KEY, KEY_HELP);
	input_set_capability(key_lab_input, EV_SW, SW_MUTE_DEVICE);

	error = input_register_device(key_lab_input);
	if (error) {
		input_free_device(key_lab_input);
		key_lab_input = NULL;
		return error;
	}

	return 0;
}

static ssize_t command_store(struct device *dev,
			     struct device_attribute *attr,
			     const char *buf, size_t count)
{
	ssize_t ret = count;
	int i;

	mutex_lock(&key_lab_lock);

	if (key_lab_removed) {
		mutex_unlock(&key_lab_lock);
		return -ENODEV;
	}

	if (sysfs_streq(buf, "mute-down") || sysfs_streq(buf, "mute-up")) {
		input_report_key(key_lab_input, KEY_MUTE, sysfs_streq(buf, "mute-down"));
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "mute-repeat")) {
		input_event(key_lab_input, EV_KEY, KEY_MUTE, 2);
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "mute")) {
		input_report_switch(key_lab_input, SW_MUTE_DEVICE, 1);
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "open")) {
		input_report_switch(key_lab_input, SW_MUTE_DEVICE, 0);
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "down")) {
		input_report_key(key_lab_input, KEY_HELP, 1);
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "up")) {
		input_report_key(key_lab_input, KEY_HELP, 0);
		input_sync(key_lab_input);
	} else if (sysfs_streq(buf, "flood")) {
		for (i = 0; i < 300; i++) {
			input_report_key(key_lab_input, KEY_VOLUMEUP, 1);
			input_sync(key_lab_input);
			input_report_key(key_lab_input, KEY_VOLUMEUP, 0);
			input_sync(key_lab_input);
		}
	} else if (sysfs_streq(buf, "remove")) {
		input_unregister_device(key_lab_input);
		key_lab_input = NULL;
		key_lab_removed = true;
	} else {
		ret = -EINVAL;
	}

	mutex_unlock(&key_lab_lock);
	return ret;
}
static DEVICE_ATTR_WO(command);

static int __init key_lab_init(void)
{
	int error;

	key_lab_root = root_device_register("key-lab");
	if (IS_ERR(key_lab_root))
		return PTR_ERR(key_lab_root);

	error = key_lab_register_input();
	if (error)
		goto err_input;

	error = device_create_file(key_lab_root, &dev_attr_command);
	if (error)
		goto err_attr;

	return 0;

err_attr:
	input_unregister_device(key_lab_input);
	key_lab_input = NULL;
err_input:
	root_device_unregister(key_lab_root);
	key_lab_root = NULL;
	return error;
}
late_initcall(key_lab_init);
