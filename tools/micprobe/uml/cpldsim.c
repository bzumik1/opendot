// SPDX-License-Identifier: GPL-2.0-only
#include <linux/delay.h>
#include <linux/i2c.h>
#include <linux/irq.h>
#include <linux/irq_sim.h>
#include <linux/irqdomain.h>
#include <linux/kallsyms.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>
#include <linux/spinlock.h>
#include <linux/stacktrace.h>
#include <linux/wait.h>

#define SIM_ADDR	0x08
#define REG_MUTE	0xf1
#define REG_CONTROL	0xf4
#define REG_STATUS	0xf5
#define MUTE_LEVEL	BIT(5)
#define STATUS_DELTA	BIT(0)
#define CONTROL_CLEAR	BIT(0)
#define TRANSFER_US	200
#define HOLD_TIMEOUT	(60 * HZ)

enum origin { DIAG, DRIVER, KEYS, OTHER, ORIGINS };
static const char * const origin_names[ORIGINS] = { "diag", "driver", "keys", "other" };

static const struct {
	const char *function;
	enum origin origin;
} callers[] = {
	{ "mute_diag_show", DIAG },
	{ "gpio_keys_gpio_work_func", KEYS },
	{ "gpio_keys_open", KEYS },
	{ "gpio_keys_probe", KEYS },
	{ "amzncpld_irq_work_func", DRIVER },
	{ "amzncpld_probe", DRIVER },
};

enum hold { HOLD_NONE, HOLD_STATUS, HOLD_SET, HOLD_REREAD, HOLD_DIAG };
static const char * const hold_names[] = { "none", "status", "set", "reread", "diag" };

struct sim {
	struct i2c_adapter adap;
	struct irq_domain *dom;
	spinlock_t lock;
	wait_queue_head_t wait;
	u8 reg[256];
	unsigned int reads[ORIGINS], writes[ORIGINS], mute_reads[ORIGINS];
	unsigned int inside[ORIGINS];
	unsigned int opened, closed, alien, dropped, masked, expired;
	unsigned int diag_delay_us;
	int fail_errno[ORIGINS], fail_after[ORIGINS], fail_count[ORIGINS];
	enum hold hold;
	bool in_window, held, clear_masks;
	struct task_struct *parked;
};

static enum origin sim_origin(void)
{
	unsigned long entries[48];
	char name[KSYM_SYMBOL_LEN];
	unsigned int n, i, c;

	n = stack_trace_save(entries, ARRAY_SIZE(entries), 0);
	for (i = 0; i < n; i++) {
		sprint_symbol_no_offset(name, entries[i]);
		for (c = 0; c < ARRAY_SIZE(callers); c++)
			if (!strcmp(name, callers[c].function))
				return callers[c].origin;
	}
	pr_err("cpldsim: transfer from an unknown caller\n");
	dump_stack();
	return OTHER;
}

static enum hold sim_point(struct sim *s, enum origin from, char rw, u8 cmd, u8 value)
{
	if (from == DIAG && cmd == REG_MUTE)
		return HOLD_DIAG;
	if (from != DRIVER)
		return HOLD_NONE;
	if (rw == I2C_SMBUS_READ && cmd == REG_STATUS)
		return HOLD_STATUS;
	if (!s->in_window || cmd != REG_CONTROL || !(value & CONTROL_CLEAR))
		return HOLD_NONE;
	return rw == I2C_SMBUS_WRITE ? HOLD_SET : HOLD_REREAD;
}

static s32 sim_xfer(struct i2c_adapter *a, u16 addr, unsigned short flags,
		    char rw, u8 cmd, int size, union i2c_smbus_data *d)
{
	struct sim *s = i2c_get_adapdata(a);
	enum origin from = sim_origin();
	unsigned int us = TRANSFER_US;
	enum hold point;

	spin_lock(&s->lock);
	if (addr != SIM_ADDR || size != I2C_SMBUS_BYTE_DATA) {
		s->alien++;
		spin_unlock(&s->lock);
		return -ENXIO;
	}
	if (rw == I2C_SMBUS_READ)
		s->reads[from]++;
	else
		s->writes[from]++;
	if (rw == I2C_SMBUS_READ && cmd == REG_MUTE)
		s->mute_reads[from]++;
	if (s->in_window && cmd == REG_MUTE)
		s->inside[from]++;
	if (from == DIAG)
		us += s->diag_delay_us;
	if (s->fail_after[from]) {
		s->fail_after[from]--;
	} else if (s->fail_count[from]) {
		int error = s->fail_errno[from];

		s->fail_count[from]--;
		if (from == DRIVER)
			s->in_window = false;
		spin_unlock(&s->lock);
		return -error;
	}
	spin_unlock(&s->lock);

	usleep_range(us, us + 20);

	spin_lock(&s->lock);
	if (rw == I2C_SMBUS_READ) {
		d->byte = s->reg[cmd];
		if (cmd == REG_STATUS) {
			s->in_window = true;
			s->opened++;
		}
	} else {
		if (cmd == REG_CONTROL && (d->byte & CONTROL_CLEAR)) {
			s->reg[REG_STATUS] = 0;
		} else if (cmd == REG_CONTROL && (s->reg[cmd] & CONTROL_CLEAR)) {
			s->in_window = false;
			s->closed++;
		}
		s->reg[cmd] = d->byte;
	}
	point = sim_point(s, from, rw, cmd, d->byte);
	if (point != HOLD_NONE && point == s->hold) {
		s->hold = HOLD_NONE;
		s->held = true;
		s->parked = current;
	}
	spin_unlock(&s->lock);
	return 0;
}

static u32 sim_func(struct i2c_adapter *a)
{
	return I2C_FUNC_SMBUS_BYTE_DATA;
}

static const struct i2c_algorithm sim_algo = {
	.smbus_xfer = sim_xfer,
	.functionality = sim_func,
};

static void sim_lock_bus(struct i2c_adapter *a, unsigned int flags)
{
	rt_mutex_lock_nested(&a->bus_lock, i2c_adapter_depth(a));
}

static int sim_trylock_bus(struct i2c_adapter *a, unsigned int flags)
{
	return rt_mutex_trylock(&a->bus_lock);
}

static void sim_unlock_bus(struct i2c_adapter *a, unsigned int flags)
{
	struct sim *s = i2c_get_adapdata(a);
	bool park = s->parked == current;

	if (park)
		s->parked = NULL;
	rt_mutex_unlock(&a->bus_lock);
	if (park && !wait_event_timeout(s->wait, !s->held, HOLD_TIMEOUT)) {
		s->held = false;
		s->expired++;
	}
}

static const struct i2c_lock_operations sim_lock_ops = {
	.lock_bus = sim_lock_bus,
	.trylock_bus = sim_trylock_bus,
	.unlock_bus = sim_unlock_bus,
};

static void sim_fire(struct sim *s, u8 status)
{
	spin_lock(&s->lock);
	if (s->clear_masks && (s->reg[REG_CONTROL] & CONTROL_CLEAR)) {
		s->masked++;
		spin_unlock(&s->lock);
		return;
	}
	if (s->in_window)
		s->dropped++;
	s->reg[REG_STATUS] |= status;
	spin_unlock(&s->lock);
	irq_set_irqchip_state(irq_find_mapping(s->dom, 0), IRQCHIP_STATE_PENDING, true);
}

static ssize_t ctl_show(struct device *dev, struct device_attribute *at, char *buf)
{
	struct sim *s = dev_get_drvdata(dev);
	int i, n = 0;

	spin_lock(&s->lock);
	for (i = 0; i < ORIGINS; i++)
		n += sysfs_emit_at(buf, n, "%s_reads=%u %s_mute_reads=%u %s_inside=%u %s_writes=%u ",
				   origin_names[i], s->reads[i],
				   origin_names[i], s->mute_reads[i],
				   origin_names[i], s->inside[i],
				   origin_names[i], s->writes[i]);
	n += sysfs_emit_at(buf, n, "opened=%u closed=%u alien=%u dropped=%u masked=%u expired=%u held=%u ",
			   s->opened, s->closed, s->alien, s->dropped, s->masked,
			   s->expired, s->held);
	n += sysfs_emit_at(buf, n, "regs=%*phN\n", 16, &s->reg[0xf0]);
	spin_unlock(&s->lock);
	return n;
}

static void sim_level(struct sim *s, int level)
{
	spin_lock(&s->lock);
	s->reg[REG_MUTE] = level ? MUTE_LEVEL : 0;
	spin_unlock(&s->lock);
}

static ssize_t ctl_store(struct device *dev, struct device_attribute *at,
			 const char *buf, size_t n)
{
	struct sim *s = dev_get_drvdata(dev);
	char word[16];
	int v, after, count, i;

	if (sscanf(buf, "level %d", &v) == 1) {
		sim_level(s, v);
		sim_fire(s, STATUS_DELTA);
	} else if (sscanf(buf, "silent %d", &v) == 1) {
		sim_level(s, v);
	} else if (sscanf(buf, "irq %d", &v) == 1) {
		sim_fire(s, v);
	} else if (sscanf(buf, "clear-masks %d", &v) == 1) {
		s->clear_masks = v;
	} else if (sscanf(buf, "fail %15s %d %d %d", word, &v, &after, &count) == 4) {
		i = match_string(origin_names, ORIGINS, word);
		if (i < 0 || v < 0 || after < 0 || count < 0)
			return -EINVAL;
		spin_lock(&s->lock);
		s->fail_errno[i] = v;
		s->fail_after[i] = after;
		s->fail_count[i] = count;
		spin_unlock(&s->lock);
	} else if (sscanf(buf, "delay %d", &v) == 1 && v >= 0) {
		s->diag_delay_us = v;
	} else if (sscanf(buf, "hold %15s", word) == 1) {
		i = match_string(hold_names, ARRAY_SIZE(hold_names), word);
		if (i < 0)
			return -EINVAL;
		spin_lock(&s->lock);
		s->hold = i;
		spin_unlock(&s->lock);
	} else if (sysfs_streq(buf, "release")) {
		s->held = false;
		wake_up_all(&s->wait);
	} else {
		return -EINVAL;
	}
	return n;
}
static DEVICE_ATTR_RW(ctl);

static struct attribute *sim_attrs[] = { &dev_attr_ctl.attr, NULL };
ATTRIBUTE_GROUPS(sim);

static int sim_probe(struct platform_device *pdev)
{
	struct sim *s = devm_kzalloc(&pdev->dev, sizeof(*s), GFP_KERNEL);

	if (!s)
		return -ENOMEM;
	platform_set_drvdata(pdev, s);
	spin_lock_init(&s->lock);
	init_waitqueue_head(&s->wait);
	s->reg[0xf0] = 0x5e;
	s->reg[REG_MUTE] = MUTE_LEVEL;
	s->dom = devm_irq_domain_create_sim(&pdev->dev, of_fwnode_handle(pdev->dev.of_node), 1);
	if (IS_ERR(s->dom))
		return PTR_ERR(s->dom);
	s->adap.owner = THIS_MODULE;
	s->adap.algo = &sim_algo;
	s->adap.lock_ops = &sim_lock_ops;
	s->adap.dev.parent = &pdev->dev;
	s->adap.dev.of_node = pdev->dev.of_node;
	strscpy(s->adap.name, "cpldsim", sizeof(s->adap.name));
	i2c_set_adapdata(&s->adap, s);
	return i2c_add_adapter(&s->adap);
}

static const struct of_device_id sim_of[] = {
	{ .compatible = "opendot,cpldsim" },
	{ }
};

static struct platform_driver sim_driver = {
	.driver = {
		.name = "cpldsim",
		.of_match_table = sim_of,
		.dev_groups = sim_groups,
		.suppress_bind_attrs = true,
	},
	.probe = sim_probe,
};
builtin_platform_driver(sim_driver);

MODULE_DESCRIPTION("Simulated I2C bus with the Echo button and mute CPLD");
MODULE_LICENSE("GPL");
