
static struct mtk_thermal lab_mt;
static u32 lab_registers[0x200 / sizeof(u32)];

static void lab_scan(unsigned int faults)
{
	static const u32 offsets[] = { 0x90, 0x94, 0x98, 0xb8, 0x190, 0x194 };
	unsigned int i;

	for (i = 0; i < ARRAY_SIZE(offsets); i++) {
		u32 raw = 3510 + i * 10;

		if (faults & BIT(i))
			raw = 0;
		else if (faults & BIT(i + 6))
			raw = 4095;
		else if (!i && (faults & BIT(12)))
			raw = 2950;
		writel(raw, lab_mt.thermal_base + offsets[i]);
	}
}

static ssize_t faults_store(struct device *dev, struct device_attribute *attr,
			    const char *buf, size_t count)
{
	unsigned int faults;

	if (kstrtouint(buf, 10, &faults) || faults > 8191)
		return -EINVAL;
	lab_scan(faults);
	return count;
}

static DEVICE_ATTR_WO(faults);

static int __init thermal_lab_init(void)
{
	struct thermal_zone_device *zone;
	struct mtk_thermal *mt = &lab_mt;
	int i, ret;

	mt->dev = root_device_register("thermal-lab");
	if (IS_ERR(mt->dev))
		return PTR_ERR(mt->dev);
	mt->thermal_base = (void __iomem *)lab_registers;
	mt->conf = &mt8519_thermal_data;
	mt->raw_to_mcelsius = raw_to_mcelsius_v1;
	mt->banks[0].mt = mt;
	mt->adc_ge = 512;
	mt->degc_cali = 40;
	for (i = 0; i < MT8519_NUM_SENSORS; i++)
		mt->vts[i] = 260 + i;
	lab_scan(0);
	zone = thermal_tripless_zone_device_register("cpu-thermal", mt, &mtk_thermal_ops, NULL);
	if (IS_ERR(zone)) {
		ret = PTR_ERR(zone);
		goto release;
	}
	ret = device_create_file(mt->dev, &dev_attr_faults);
	if (!ret)
		ret = mt8519_add_temperatures(mt, zone);
	if (!ret)
		return 0;
	thermal_zone_device_unregister(zone);
release:
	root_device_unregister(mt->dev);
	return ret;
}

late_initcall(thermal_lab_init);
