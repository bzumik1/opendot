#include <linux/arm-smccc.h>
#include <linux/init.h>
#include <linux/io.h>
#include <linux/kernel.h>
#include <linux/of.h>
#include <linux/reboot.h>
#include <linux/syscore_ops.h>
#include <uapi/linux/psci.h>

static void __iomem *regs;

static void sample(const char *phase, unsigned long code)
{
	u32 mode = readl(regs);

	pr_emerg("LAB %s code=%lu en=%u irq=%u dual=%u ticks=%u reload=%u state=%08x\n",
		 phase, code, mode & 1, (mode >> 3) & 1, (mode >> 6) & 1,
		 readl(regs + 4) >> 5, readl(regs + 8), readl(regs + 0x24));
}

static int before(struct notifier_block *nb, unsigned long code, void *data)
{
	sample("before", code);
	return NOTIFY_DONE;
}

static int after(struct notifier_block *nb, unsigned long code, void *data)
{
	sample("after", code);
	return NOTIFY_DONE;
}

static void shutdown(void *data)
{
	struct arm_smccc_res res;
	unsigned long code = system_state == SYSTEM_RESTART ? SYS_RESTART :
			     system_state == SYSTEM_HALT ? SYS_HALT :
			     system_state == SYSTEM_POWER_OFF ? SYS_POWER_OFF : 0;

	sample("shutdown", code);
	arm_smccc_hvc(PSCI_0_2_FN_SYSTEM_OFF, 0, 0, 0, 0, 0, 0, 0, &res);
	panic("lab exit failed");
}

static struct notifier_block first = { .notifier_call = before, .priority = INT_MAX };
static struct notifier_block last = { .notifier_call = after, .priority = INT_MIN };
static const struct syscore_ops ops = { .shutdown = shutdown };
static struct syscore monitor = { .ops = &ops };

static int __init monitor_init(void)
{
	if (!of_machine_is_compatible("linux,dummy-virt"))
		return -ENODEV;
	regs = ioremap(0x50000000, SZ_4K);
	if (!regs || register_reboot_notifier(&first) || register_reboot_notifier(&last))
		panic("unable to start lab monitor");
	writel(0x5a5382d7, regs + 0x24);
	if (strstr(saved_command_line, "lab.action=inherited"))
		writel(1, regs);
	register_syscore(&monitor);
	return 0;
}
arch_initcall(monitor_init);
