// SPDX-License-Identifier: GPL-2.0-only

#include <clk-uclass.h>
#include <dm.h>
#include <asm/io.h>
#include <linux/bitops.h>
#include <linux/errno.h>
#include <linux/kernel.h>

#define MT8519_CLK_TOP_SSUSB_SYS_SEL 0x16
#define MT8519_CLK_TOP_SSUSB_XHCI_SEL 0x17
#define MT8519_CLK_TOP_SSUSB_TOP_REF 0x6e
#define MT8519_CLK_TOP_SSUSB_PHY_REF 0x6f
#define MT8519_CLK_TOP_SSUSB_U2_PHY_REF_1P 0x7a
#define MT8519_CLK_INFRA_AO_ICUSB 0x03
#define MT8519_CLK_INFRA_AO_SSUSB_SYS 0x33
#define MT8519_CLK_INFRA_AO_SSUSB_XHCI 0x34

enum mt8519_gate_type {
	MT8519_GATE_SETCLR,
	MT8519_GATE_INV,
};

struct mt8519_gate {
	u32 id;
	u16 sta;
	u16 set;
	u16 clr;
	u8 shift;
	u8 type;
};

struct mt8519_clk_data {
	const struct mt8519_gate *gates;
	int num_gates;
};

struct mt8519_clk_priv {
	void __iomem *base;
	const struct mt8519_clk_data *data;
};

#define MT8519_GATE(_id, _sta, _set, _clr, _shift) {	\
	.id = _id,					\
	.sta = _sta,					\
	.set = _set,					\
	.clr = _clr,					\
	.shift = _shift,				\
	.type = MT8519_GATE_SETCLR,			\
}

#define MT8519_GATE_INV(_id, _reg, _shift) {		\
	.id = _id,					\
	.sta = _reg,					\
	.set = _reg,					\
	.clr = _reg,					\
	.shift = _shift,				\
	.type = MT8519_GATE_INV,			\
}

static const struct mt8519_gate mt8519_top_gates[] = {
	MT8519_GATE(MT8519_CLK_TOP_SSUSB_SYS_SEL, 0x090, 0x094, 0x098, 23),
	MT8519_GATE(MT8519_CLK_TOP_SSUSB_XHCI_SEL, 0x090, 0x094, 0x098, 31),
	MT8519_GATE_INV(MT8519_CLK_TOP_SSUSB_TOP_REF, 0x104, 22),
	MT8519_GATE_INV(MT8519_CLK_TOP_SSUSB_PHY_REF, 0x104, 23),
	MT8519_GATE_INV(MT8519_CLK_TOP_SSUSB_U2_PHY_REF_1P, 0x360, 0),
};

static const struct mt8519_gate mt8519_infra_ao_gates[] = {
	MT8519_GATE(MT8519_CLK_INFRA_AO_ICUSB, 0x090, 0x080, 0x084, 8),
	MT8519_GATE(MT8519_CLK_INFRA_AO_SSUSB_SYS, 0x0d8, 0x0d0, 0x0d4, 9),
	MT8519_GATE(MT8519_CLK_INFRA_AO_SSUSB_XHCI, 0x0d8, 0x0d0, 0x0d4, 11),
};

static const struct mt8519_clk_data mt8519_top_data = {
	.gates = mt8519_top_gates,
	.num_gates = ARRAY_SIZE(mt8519_top_gates),
};

static const struct mt8519_clk_data mt8519_infra_ao_data = {
	.gates = mt8519_infra_ao_gates,
	.num_gates = ARRAY_SIZE(mt8519_infra_ao_gates),
};

static const struct mt8519_gate *mt8519_clk_gate(struct clk *clk)
{
	struct mt8519_clk_priv *priv = dev_get_priv(clk->dev);
	const struct mt8519_clk_data *data = priv->data;
	int i;

	for (i = 0; i < data->num_gates; i++)
		if (data->gates[i].id == clk->id)
			return &data->gates[i];

	return NULL;
}

static int mt8519_clk_request(struct clk *clk)
{
	return mt8519_clk_gate(clk) ? 0 : -ENOENT;
}

static int mt8519_clk_enable(struct clk *clk)
{
	struct mt8519_clk_priv *priv = dev_get_priv(clk->dev);
	const struct mt8519_gate *gate = mt8519_clk_gate(clk);

	if (!gate)
		return -ENOENT;

	if (gate->type == MT8519_GATE_INV)
		setbits_le32(priv->base + gate->sta, BIT(gate->shift));
	else
		writel(BIT(gate->shift), priv->base + gate->clr);

	return 0;
}

static int mt8519_clk_disable(struct clk *clk)
{
	struct mt8519_clk_priv *priv = dev_get_priv(clk->dev);
	const struct mt8519_gate *gate = mt8519_clk_gate(clk);

	if (!gate)
		return -ENOENT;

	if (gate->type == MT8519_GATE_INV)
		clrbits_le32(priv->base + gate->sta, BIT(gate->shift));
	else
		writel(BIT(gate->shift), priv->base + gate->set);

	return 0;
}

static const struct clk_ops mt8519_clk_ops = {
	.request = mt8519_clk_request,
	.enable = mt8519_clk_enable,
	.disable = mt8519_clk_disable,
};

static int mt8519_clk_probe(struct udevice *dev)
{
	struct mt8519_clk_priv *priv = dev_get_priv(dev);

	priv->base = dev_read_addr_ptr(dev);
	if (!priv->base)
		return -EINVAL;

	priv->data = (const struct mt8519_clk_data *)dev_get_driver_data(dev);

	return 0;
}

static const struct udevice_id mt8519_clk_ids[] = {
	{
		.compatible = "mediatek,mt8519-topckgen",
		.data = (ulong)&mt8519_top_data,
	}, {
		.compatible = "mediatek,mt8519-infracfg_ao",
		.data = (ulong)&mt8519_infra_ao_data,
	},
	{ }
};

U_BOOT_DRIVER(mt8519_clk) = {
	.name = "mt8519-clk",
	.id = UCLASS_CLK,
	.of_match = mt8519_clk_ids,
	.probe = mt8519_clk_probe,
	.priv_auto = sizeof(struct mt8519_clk_priv),
	.ops = &mt8519_clk_ops,
};
