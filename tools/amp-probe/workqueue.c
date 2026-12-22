#include <linux/completion.h>
#include <linux/delay.h>
#include <linux/device.h>
#include <linux/devm-helpers.h>
#include <linux/init.h>
#include <linux/regmap.h>
#include <linux/regulator/consumer.h>
#include <linux/workqueue.h>
#include "max98396.h"

#define check(x) do { if (!(x)) panic("AMP-FAIL at line %d", __LINE__); } while (0)
#define of_machine_is_compatible(name) (!strcmp(name, "amazon,cannoli"))
static struct max98396_priv chip;
static struct device *device;
static DECLARE_COMPLETION(tripped);
static DECLARE_COMPLETION(reading);
static DECLARE_COMPLETION(release_read);
static DECLARE_COMPLETION(stopping);
static unsigned int global, samples, reads, trip_writes;
static bool reset_asserted, in_reset;
static enum { DRIFT, IO, STOP, STALE, DETACH } scenario;

static void await_event(struct completion *event)
{
	check(wait_for_completion_timeout(event, 5 * HZ));
}

static void gpiod_set_value_cansleep(struct gpio_desc *gpio, int level)
{
	check(level && chip.playback_failed && !chip.monitor_active);
	check(!reset_asserted && !trip_writes);
	reset_asserted = true;
	if (scenario == DRIFT) {
		in_reset = true;
		global = 0;
	}
	complete(&tripped);
}

static int bus_write(void *context, unsigned int reg, unsigned int value)
{
	check(reg == MAX98396_R210F_GLOBAL_EN && value <= 1);
	if (chip.playback_failed) {
		check(reset_asserted && !value && !chip.monitor_active);
		trip_writes++;
	}
	if (in_reset)
		return -ENXIO;
	global = value;
	return 0;
}

static int bus_read(void *context, unsigned int reg, unsigned int *value)
{
	check(mutex_is_locked(&chip.playback_lock));
	reads++;
	if (in_reset)
		return -ENXIO;
	switch (reg) {
	case MAX98396_R20AF_AMP_EN:
		if (chip.monitor_active) {
			samples++;
			if (scenario == STOP) {
				complete(&reading);
				await_event(&release_read);
			}
		}
		*value = 1;
		break;
	case MAX98396_R2090_AMP_VOL_CTRL:
		*value = scenario == DRIFT && samples == 2 ? 0 : 127;
		break;
	case MAX98396_R2091_AMP_PATH_GAIN:
		if (scenario == IO && samples == 2)
			return -EREMOTEIO;
		*value = 0;
		break;
	case MAX98396_R2092_AMP_DSP_CFG:
		*value = 0x38;
		break;
	case MAX98396_R210F_GLOBAL_EN:
		*value = global;
		break;
	case MAX98396_R2001_INT_RAW1 ... MAX98396_R2004_INT_RAW4:
		check(scenario == DRIFT && chip.monitor_active && !chip.playback_failed);
		*value = 17 * (reg - MAX98396_R2001_INT_RAW1 + 1);
		break;
	case MAX98396_R2006_INT_STATE1 ... MAX98396_R2009_INT_STATE4:
		check(scenario == DRIFT && chip.monitor_active && !chip.playback_failed);
		*value = 85 + 17 * (reg - MAX98396_R2006_INT_STATE1);
		break;
	default:
		panic("AMP-FAIL unexpected register");
	}
	return 0;
}

static bool is_volatile(struct device *dev, unsigned int reg)
{
	return reg == MAX98396_R210F_GLOBAL_EN;
}

static const struct reg_default defaults[] = {
	{ MAX98396_R2090_AMP_VOL_CTRL, 127 },
	{ MAX98396_R2091_AMP_PATH_GAIN, 0 },
	{ MAX98396_R2092_AMP_DSP_CFG, 0x38 },
	{ MAX98396_R20AF_AMP_EN, 1 },
};

static const struct regmap_config config = {
	.reg_bits = 16,
	.val_bits = 8,
	.max_register = MAX98396_R210F_GLOBAL_EN,
	.cache_type = REGCACHE_RBTREE,
	.reg_defaults = defaults,
	.num_reg_defaults = ARRAY_SIZE(defaults),
	.volatile_reg = is_volatile,
	.reg_read = bus_read,
	.reg_write = bus_write,
};

#include "monitor.inc"

static void stop_output(struct work_struct *work)
{
	check(!mutex_trylock(&chip.playback_lock));
	complete(&stopping);
	guard(mutex)(&chip.playback_lock);
	check(!max98396_global_enable_onoff(&chip, false));
}

static DECLARE_WORK(stop_work, stop_output);

static void exercise(void)
{
	void *group;
	unsigned int count, value;
	unsigned long deadline;

	memset(&chip, 0, sizeof(chip));
	chip.device_id = CODEC_TYPE_MAX98396;
	chip.regmap = regmap_init(device, NULL, NULL, &config);
	check(!IS_ERR(chip.regmap));
	group = devres_open_group(device, NULL, GFP_KERNEL);
	check(group);
	chip.reset_gpio = (struct gpio_desc *)&chip;
	mutex_init(&chip.playback_lock);
	global = samples = reads = trip_writes = 0;
	reset_asserted = in_reset = false;
	reinit_completion(&tripped);
	check(!max98396_init_monitor(device, &chip));
	check(chip.monitor_enabled);
	scoped_guard(mutex, &chip.playback_lock) {
		check(!max98396_global_enable_onoff(&chip, true));
		check(global && chip.monitor_active && delayed_work_pending(&chip.monitor_work));
		if (scenario == STALE) {
			deadline = jiffies + 5 * HZ;
			while (!(work_busy(&chip.monitor_work.work) & WORK_BUSY_RUNNING)) {
				check(time_before(jiffies, deadline));
				usleep_range(1000, 2000);
			}
			check(!max98396_global_enable_onoff(&chip, false));
		}
	}
	switch (scenario) {
	case DRIFT:
	case IO:
		await_event(&tripped);
		flush_delayed_work(&chip.monitor_work);
		check(samples == 2 && chip.playback_failed && !chip.monitor_active);
		check(reset_asserted && trip_writes == 1 && !global);
		count = reads;
		check(!regmap_read(chip.regmap, MAX98396_R2090_AMP_VOL_CTRL, &value));
		check(value == 127 && reads == count);
		check(regmap_read(chip.regmap, MAX98396_R210F_GLOBAL_EN, &value) == -EBUSY);
		break;
	case STOP:
		await_event(&reading);
		check(schedule_work(&stop_work));
		await_event(&stopping);
		complete(&release_read);
		flush_work(&stop_work);
		check(!global && !chip.monitor_active && !chip.playback_failed);
		check(samples == 1);
		break;
	case STALE:
		flush_work(&chip.monitor_work.work);
		check(!global && !samples && !chip.monitor_active && !chip.playback_failed);
		check(reads == 6);
		break;
	case DETACH:
		break;
	}
	check(devres_release_group(device, group) == 1);
	check(!work_busy(&chip.monitor_work.work) && !delayed_work_pending(&chip.monitor_work));
	count = reads;
	msleep(150);
	check(reads == count);
	regmap_exit(chip.regmap);
	mutex_destroy(&chip.playback_lock);
}

static int __init test_monitor(void)
{
	device = root_device_register("amp-lab");
	check(!IS_ERR(device));
	for (scenario = DRIFT; scenario <= DETACH; scenario++)
		exercise();
	root_device_unregister(device);
	pr_notice("AMP-PASS regcache=1 drift=1 io=1 stop=1 stale=1 detach=1\n");
	return 0;
}

late_initcall(test_monitor);
