// SPDX-License-Identifier: GPL-2.0-only
#include <linux/arm-smccc.h>
#include <trace/events/watchdog.h>
#include <linux/completion.h>
#include <linux/init.h>
#include <linux/platform_device.h>
#include <linux/proc_fs.h>
#include <linux/uaccess.h>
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

enum ping_phase { STARTING, TRANSITION, STOPPING };

static DECLARE_COMPLETION(started);
static DECLARE_COMPLETION(stopped);
static int phase, early, late, result;
static bool concurrent;

static void observe_concurrent(void *data, struct watchdog_device *wdd, int err)
{
	if (wdd->id || !watchdog_active(wdd) || (current->flags & PF_KTHREAD) ||
	    raw_smp_processor_id() != 1)
		panic("unexpected concurrent feeder");

	switch (smp_load_acquire(&phase)) {
	case STARTING:
		if (err)
			panic("initial feed failed");
		if (++early == 64)
			complete(&started);
		break;
	case STOPPING:
		if (++late == 1)
			break;
		if (late == 2)
			result = err;
		if (err != result)
			panic("inconsistent late feed");
		if (late == 65)
			complete(&stopped);
		break;
	}
}

static void require_feeds(struct completion *event)
{
	if (raw_smp_processor_id() != 0 || !wait_for_completion_timeout(event, 5 * HZ))
		panic("missing concurrent feeds");
}

static int before(struct notifier_block *nb, unsigned long code, void *data)
{
	if (strstr(saved_command_line, "lab.reload=1") ||
	    strstr(saved_command_line, "lab.handover=1") ||
	    strstr(saved_command_line, "lab.worker=1") ||
	    strstr(saved_command_line, "lab.feed=1"))
		writel(0, regs + 8);
	if (concurrent) {
		if (code != SYS_RESTART || num_online_cpus() != 2 ||
		    register_trace_watchdog_ping(observe_concurrent, NULL))
			panic("cannot observe concurrent restart");
		require_feeds(&started);
		smp_store_release(&phase, TRANSITION);
	}
	sample("before", code);
	return NOTIFY_DONE;
}

static int after(struct notifier_block *nb, unsigned long code, void *data)
{
	sample("after", code);
	if (concurrent) {
		writel(0, regs + 8);
		smp_store_release(&phase, STOPPING);
		require_feeds(&stopped);
		unregister_trace_watchdog_ping(observe_concurrent, NULL);
		tracepoint_synchronize_unregister();
		pr_emerg("LAB smp restart_cpu=0 feed_cpu=1 early=64 late=64 result=%d\n", result);
		sample("concurrent", code);
	}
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
	concurrent = strstr(saved_command_line, "lab.smp=1") != NULL;
	regs = ioremap(0x50000000, SZ_4K);
	if (!regs || register_reboot_notifier(&first) || register_reboot_notifier(&last))
		panic("unable to start lab monitor");
	writel(0x5a5382d7, regs + 0x24);
	if (strstr(saved_command_line, "lab.action=inherited") ||
	    strstr(saved_command_line, "lab.handover=1"))
		writel(1, regs);
	register_syscore(&monitor);
	return 0;
}
arch_initcall(monitor_init);

static DECLARE_COMPLETION(ready);
static DECLARE_COMPLETION(done);

static ssize_t wait_for_shutdown(struct file *file, char __user *buf, size_t count, loff_t *offset)
{
	if (!wait_for_completion_timeout(&ready, 5 * HZ))
		return -ETIMEDOUT;
	return simple_read_from_buffer(buf, count, offset, "ready\n", 6);
}

static ssize_t finish_shutdown(struct file *file, const char __user *buf, size_t count, loff_t *offset)
{
	char data[5];

	if (count != sizeof(data) || copy_from_user(data, buf, count) || memcmp(data, "done\n", 5))
		return -EINVAL;
	complete(&done);
	return count;
}

static const struct proc_ops feed_ops = {
	.proc_read = wait_for_shutdown,
	.proc_write = finish_shutdown,
};

static bool worker_test;
static int worker_result;

static void observe_ping(void *data, struct watchdog_device *wdd, int err)
{
	if (wdd->id || watchdog_active(wdd) || !watchdog_hw_running(wdd) ||
	    !(current->flags & PF_KTHREAD) || strcmp(current->comm, "watchdogd"))
		return;
	worker_result = err;
	complete(&done);
}

static int stall_probe(struct platform_device *pdev)
{
	if (worker_test)
		return 0;
	return proc_create("lab_shutdown", 0600, NULL, &feed_ops) ? 0 : -ENOMEM;
}

static void stall_shutdown(struct platform_device *pdev)
{
	if (system_state != SYSTEM_RESTART)
		panic("stall test requires restart");
	writel(0, regs + 8);
	sample("stall", SYS_RESTART);
	if (worker_test) {
		if (register_trace_watchdog_ping(observe_ping, NULL))
			panic("cannot observe watchdog worker");
		if (!wait_for_completion_timeout(&done, 25 * HZ))
			panic("watchdog worker did not ping");
		unregister_trace_watchdog_ping(observe_ping, NULL);
		tracepoint_synchronize_unregister();
		pr_emerg("LAB worker inactive=1 running=1 result=%d\n", worker_result);
		sample("resume", SYS_RESTART);
		return;
	}
	complete(&ready);
	if (!wait_for_completion_timeout(&done, 5 * HZ))
		panic("late feeder did not answer");
	sample("resume", SYS_RESTART);
}

static struct platform_driver stall_driver = {
	.driver = { .name = "lab-stall" },
	.probe = stall_probe,
	.shutdown = stall_shutdown,
};

static int __init stall_init(void)
{
	struct platform_device *pdev;

	worker_test = strstr(saved_command_line, "lab.worker=1") != NULL;
	if (!regs || (!worker_test && !strstr(saved_command_line, "lab.feed=1")))
		return 0;
	if (platform_driver_register(&stall_driver))
		panic("cannot register lab driver");
	pdev = platform_device_register_simple("lab-stall", -1, NULL, 0);
	if (IS_ERR(pdev))
		panic("cannot create lab device");
	return 0;
}
late_initcall(stall_init);
