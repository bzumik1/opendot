/* SPDX-License-Identifier: GPL-2.0-or-later */

#include <config.h>
#include <linux/linkage.h>
#include <asm/gic.h>
#include <asm/macro.h>

#define MT8519_GICR_PWRR_RDPD 0
#define MT8519_GICR_PWRR_RDGPD 2
#define MT8519_GICR_PWR_TRIES 0x100000

ENTRY(lowlevel_init)
	mov	x29, lr
	switch_el x1, 3f, 1f, 1f
3:	ldr	x0, =GICD_BASE
	bl	gic_init_secure
	ldr	x9, =GICR_BASE
	mov	w11, #MT8519_GICR_PWR_TRIES
4:	ldr	w10, [x9, #GICR_PWRR]
	eor	w12, w10, w10, lsr #1
	tbz	w12, #MT8519_GICR_PWRR_RDGPD, 5f
	subs	w11, w11, #1
	b.ne	4b
5:	str	wzr, [x9, #GICR_PWRR]
	dsb	sy
	mov	w11, #MT8519_GICR_PWR_TRIES
6:	ldr	w10, [x9, #GICR_PWRR]
	tbz	w10, #MT8519_GICR_PWRR_RDPD, 7f
	subs	w11, w11, #1
	b.ne	6b
7:	ldr	x0, =GICR_BASE
	bl	gic_init_secure_percpu
1:	mov	lr, x29
	ret
ENDPROC(lowlevel_init)

ENTRY(armv8_switch_to_el2_prep)
	switch_el x6, 3f, 1f, 1f
3:	msr	mdcr_el3, xzr
	isb
1:	ret
ENDPROC(armv8_switch_to_el2_prep)
