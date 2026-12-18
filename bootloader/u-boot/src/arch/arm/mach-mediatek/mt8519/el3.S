/* SPDX-License-Identifier: GPL-2.0-or-later */

#include <config.h>
#include <linux/linkage.h>
#include <asm/macro.h>

ENTRY(lowlevel_init)
	mov	x29, lr
	switch_el x1, 3f, 1f, 1f
3:	ldr	x0, =GICD_BASE
	bl	gic_init_secure
	ldr	x0, =GICR_BASE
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
