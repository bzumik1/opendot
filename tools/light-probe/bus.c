#include <linux/device.h>
#include <linux/i2c.h>
#include <linux/init.h>
#include <linux/mutex.h>

static DEFINE_MUTEX(bus_lock);
static unsigned int fault;
static unsigned int step;
static u8 registers[256];

static ssize_t fail_store(struct device *dev, struct device_attribute *attr,
			  const char *buf, size_t count)
{
	unsigned int n;

	if (kstrtouint(buf, 10, &n) || !n || n > 10)
		return -EINVAL;
	guard(mutex)(&bus_lock);
	if (fault)
		return -EBUSY;
	fault = n;
	return count;
}

static DEVICE_ATTR_WO(fail);

static ssize_t settings_show(struct device *dev, struct device_attribute *attr, char *buf)
{
	guard(mutex)(&bus_lock);
	return sysfs_emit(buf, "%u %u %u\n", registers[0x90], registers[0x9f], registers[0x81]);
}

static DEVICE_ATTR_RO(settings);

static struct attribute *light_attrs[] = {
	&dev_attr_fail.attr,
	&dev_attr_settings.attr,
	NULL,
};
ATTRIBUTE_GROUPS(light);

static int write_byte(u8 reg, u8 value)
{
	static const u8 sequence[] = { 0x80, 0xdd, 0x81, 0x8d, 0x90, 0x9f, 0x80, 0x80 };

	if (reg == 0x80 && !value)
		step = 0;
	if (step >= ARRAY_SIZE(sequence) || reg != sequence[step])
		return -EPROTO;
	step++;
	registers[reg] = value;
	if (fault && fault <= 8 && !--fault)
		return -EREMOTEIO;
	return 0;
}

static int transfer(struct i2c_adapter *adapter, u16 addr, unsigned short flags,
		    char rw, u8 reg, int size, union i2c_smbus_data *data)
{
	if (addr != 0x39 || flags)
		return -ENXIO;
	guard(mutex)(&bus_lock);
	if (size == I2C_SMBUS_BYTE_DATA) {
		if (rw == I2C_SMBUS_WRITE)
			return write_byte(reg, data->byte);
		data->byte = registers[reg];
		return 0;
	}
	if (size != I2C_SMBUS_WORD_DATA || rw != I2C_SMBUS_READ ||
	    (reg != 0x94 && reg != 0x96))
		return -EOPNOTSUPP;
	if (fault == (reg == 0x94 ? 9 : 10)) {
		fault = 0;
		return -EREMOTEIO;
	}
	if (step != 8 || registers[0x80] != 3 || registers[0xdd] ||
	    registers[0x8d] != 0x80)
		return -EPROTO;
	data->word = reg == 0x94 ? 1234 : 5678;
	return 0;
}

static u32 functionality(struct i2c_adapter *adapter)
{
	return I2C_FUNC_SMBUS_BYTE_DATA | I2C_FUNC_SMBUS_WORD_DATA;
}

static const struct i2c_algorithm algorithm = {
	.smbus_xfer = transfer,
	.functionality = functionality,
};

static struct i2c_adapter adapter = {
	.name = "light-lab",
	.algo = &algorithm,
};

static int __init light_lab_init(void)
{
	struct i2c_board_info info = { I2C_BOARD_INFO("tsl2540", 0x39) };
	struct device *root;
	struct i2c_client *client;
	int ret;

	root = root_device_register("light-lab");
	if (IS_ERR(root))
		return PTR_ERR(root);
	adapter.dev.parent = root;
	ret = i2c_add_adapter(&adapter);
	if (ret)
		goto unregister;
	registers[0x92] = 0xe4;
	registers[0x91] = 0x61;
	registers[0x9e] = 1;
	client = i2c_new_client_device(&adapter, &info);
	ret = IS_ERR(client) ? PTR_ERR(client) : device_add_groups(root, light_groups);
	if (!ret)
		return 0;
	i2c_del_adapter(&adapter);
unregister:
	root_device_unregister(root);
	return ret;
}

late_initcall(light_lab_init);
