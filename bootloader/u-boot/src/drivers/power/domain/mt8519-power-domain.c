// SPDX-License-Identifier: GPL-2.0-only

#include <clk.h>
#include <dm.h>
#include <mapmem.h>
#include <power-domain-uclass.h>
#include <asm/io.h>
#include <dm/ofnode.h>
#include <linux/bitops.h>
#include <linux/errno.h>
#include <linux/iopoll.h>

#define MT8519_POWER_DOMAIN_SSUSBX 7

#define MT8519_PWR_STATUS 0xeec
#define MT8519_PWR_STATUS_2ND 0xef0
#define MT8519_SSUSBX_PWR_CON 0xe3c
#define MT8519_SSUSBX_STA BIT(11)
#define MT8519_SSUSBX_SRAM_PDN BIT(8)
#define MT8519_SSUSBX_SRAM_PDN_ACK BIT(12)

#define MT8519_PWR_RST_B BIT(0)
#define MT8519_PWR_ISO BIT(1)
#define MT8519_PWR_ON BIT(2)
#define MT8519_PWR_ON_2ND BIT(3)
#define MT8519_PWR_CLK_DIS BIT(4)

#define MT8519_TOP_AXI_PROT_EN_2_CLR 0x430
#define MT8519_TOP_AXI_PROT_EN_2_STA 0x428
#define MT8519_SSUSBX_PROT_STEP1 BIT(15)
#define MT8519_SSUSBX_PROT_STEP2 (BIT(12) | BIT(13))

#define MT8519_POLL_TIMEOUT_US 1000000

struct mt8519_power_priv {
	void __iomem *spm;
	void __iomem *infracfg;
	struct clk ssusbx_clk;
};

static int mt8519_ssusbx_is_on(void __iomem *spm)
{
	return (readl(spm + MT8519_PWR_STATUS) & MT8519_SSUSBX_STA) &&
	       (readl(spm + MT8519_PWR_STATUS_2ND) & MT8519_SSUSBX_STA);
}

static int mt8519_bus_unprotect(void __iomem *infracfg, u32 mask)
{
	u32 val;

	writel(mask, infracfg + MT8519_TOP_AXI_PROT_EN_2_CLR);

	return readl_poll_timeout(infracfg + MT8519_TOP_AXI_PROT_EN_2_STA, val,
				  !(val & mask), MT8519_POLL_TIMEOUT_US);
}

static int mt8519_power_request(struct power_domain *power_domain)
{
	return power_domain->id == MT8519_POWER_DOMAIN_SSUSBX ? 0 : -EINVAL;
}

static int mt8519_power_on(struct power_domain *power_domain)
{
	struct mt8519_power_priv *priv = dev_get_priv(power_domain->dev);
	void __iomem *con = priv->spm + MT8519_SSUSBX_PWR_CON;
	int on;
	u32 val;
	int ret;

	ret = clk_enable(&priv->ssusbx_clk);
	if (ret)
		return ret;

	setbits_le32(con, MT8519_PWR_ON);
	setbits_le32(con, MT8519_PWR_ON_2ND);

	ret = readx_poll_timeout(mt8519_ssusbx_is_on, priv->spm, on, on,
				 MT8519_POLL_TIMEOUT_US);
	if (ret)
		return ret;

	clrbits_le32(con, MT8519_PWR_CLK_DIS);
	clrbits_le32(con, MT8519_PWR_ISO);
	setbits_le32(con, MT8519_PWR_RST_B);

	clrbits_le32(con, MT8519_SSUSBX_SRAM_PDN);
	ret = readl_poll_timeout(con, val, !(val & MT8519_SSUSBX_SRAM_PDN_ACK),
				 MT8519_POLL_TIMEOUT_US);
	if (ret)
		return ret;

	ret = mt8519_bus_unprotect(priv->infracfg, MT8519_SSUSBX_PROT_STEP2);
	if (ret)
		return ret;

	return mt8519_bus_unprotect(priv->infracfg, MT8519_SSUSBX_PROT_STEP1);
}

static ofnode mt8519_power_domain_node(struct udevice *dev, u32 id)
{
	ofnode node;
	u32 reg;

	dev_for_each_subnode(node, dev)
		if (!ofnode_read_u32(node, "reg", &reg) && reg == id)
			return node;

	return ofnode_null();
}

static int mt8519_power_probe(struct udevice *dev)
{
	struct mt8519_power_priv *priv = dev_get_priv(dev);
	struct ofnode_phandle_args args;
	fdt_addr_t infracfg;
	ofnode node;
	int ret;

	priv->spm = dev_read_addr_ptr(dev_get_parent(dev));
	if (!priv->spm)
		return -EINVAL;

	node = mt8519_power_domain_node(dev, MT8519_POWER_DOMAIN_SSUSBX);
	if (!ofnode_valid(node))
		return -ENOENT;

	ret = ofnode_parse_phandle_with_args(node, "mediatek,infracfg", NULL, 0,
					     0, &args);
	if (ret)
		return ret;

	infracfg = ofnode_get_addr(args.node);
	if (infracfg == FDT_ADDR_T_NONE)
		return -EINVAL;
	priv->infracfg = map_sysmem(infracfg, 0);

	return clk_get_by_name_nodev(node, "ssusbx0", &priv->ssusbx_clk);
}

static const struct power_domain_ops mt8519_power_ops = {
	.request = mt8519_power_request,
	.on = mt8519_power_on,
};

static const struct udevice_id mt8519_power_ids[] = {
	{ .compatible = "mediatek,mt8519-power-controller" },
	{ }
};

U_BOOT_DRIVER(mt8519_power_domain) = {
	.name = "mt8519-power-domain",
	.id = UCLASS_POWER_DOMAIN,
	.of_match = mt8519_power_ids,
	.probe = mt8519_power_probe,
	.priv_auto = sizeof(struct mt8519_power_priv),
	.ops = &mt8519_power_ops,
};
