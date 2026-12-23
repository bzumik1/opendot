// SPDX-License-Identifier: GPL-2.0-only
#include <linux/reboot.h>
#include <linux/unistd.h>

static long call(long number, long a, long b, long c, long d)
{
	register long x8 __asm__("x8") = number;
	register long x0 __asm__("x0") = a;
	register long x1 __asm__("x1") = b;
	register long x2 __asm__("x2") = c;
	register long x3 __asm__("x3") = d;

	__asm__ volatile("svc 0" : "+r"(x0)
			 : "r"(x8), "r"(x1), "r"(x2), "r"(x3)
			 : "memory", "cc");
	return x0;
}

static unsigned long length(const char *s)
{
	unsigned long n = 0;

	while (s[n])
		n++;
	return n;
}

static int equal(const char *a, const char *b)
{
	while (*a && *a == *b) {
		a++;
		b++;
	}
	return *a == *b;
}

static void say(const char *s)
{
	call(__NR_write, 2, (long)s, (long)length(s), 0);
}

static _Noreturn void leave(int code)
{
	for (;;)
		call(__NR_exit_group, code, 0, 0, 0);
}

__attribute__((used)) _Noreturn void run(long *stack)
{
	long count = stack[0];
	const char *word = count == 2 ? (const char *)stack[2] : "";

	if (!equal(word, "try-a") && !equal(word, "try-b") &&
	    !equal(word, "bootloader")) {
		say("usage: reboot_arg try-a|try-b|bootloader\n");
		leave(2);
	}
	call(__NR_sync, 0, 0, 0, 0);
	call(__NR_reboot, LINUX_REBOOT_MAGIC1, LINUX_REBOOT_MAGIC2,
	     LINUX_REBOOT_CMD_RESTART2, (long)word);
	say("reboot_arg: the kernel refused the restart\n");
	leave(1);
}

__asm__(".globl _start\n"
	"_start:\n"
	"	mov x29, #0\n"
	"	mov x30, #0\n"
	"	mov x0, sp\n"
	"	bl run\n");
