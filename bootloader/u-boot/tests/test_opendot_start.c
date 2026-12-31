// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdbool.h>
#include <stdio.h>

#include "opendot_start.h"

static unsigned int checks;
static unsigned int failures;

static void check(bool ok, const char *what, bool ram, bool fastboot, bool ubi,
		  unsigned int el)
{
	checks++;
	if (ok)
		return;
	failures++;
	printf("FAIL: %s: ram %d fastboot %d ubi %d EL%u\n", what, ram,
	       fastboot, ubi, el);
}

static const struct {
	bool ram;
	bool fastboot;
	bool ubi;
	enum od_start at_el3;
	enum od_start elsewhere;
} modes[] = {
	{ false, false, false, OD_START_NO_FLASH, OD_START_NO_FLASH },
	{ false, false, true, OD_START_FLASH, OD_START_FLASH },
	{ false, true, false, OD_START_NO_FLASH, OD_START_NO_FLASH },
	{ false, true, true, OD_START_FLASH, OD_START_FLASH },
	{ true, false, false, OD_START_RAM, OD_START_REFUSED },
	{ true, false, true, OD_START_RAM, OD_START_REFUSED },
	{ true, true, false, OD_START_RAM, OD_START_RAM },
	{ true, true, true, OD_START_RAM, OD_START_RAM },
};

static const unsigned int levels[] = { 0, 1, 2, 3, 4, 7, 0xffffffff };

int main(void)
{
	for (unsigned int i = 0; i < sizeof(modes) / sizeof(modes[0]); i++) {
		const bool ram = modes[i].ram;
		const bool fastboot = modes[i].fastboot;
		const bool ubi = modes[i].ubi;

		for (unsigned int j = 0; j < sizeof(levels) / sizeof(levels[0]); j++) {
			const unsigned int el = levels[j];
			const enum od_start want = el == 3 ? modes[i].at_el3 :
							     modes[i].elsewhere;
			const enum od_start got = od_start_mode(ram, fastboot,
								ubi, el);

			check(got == want, "start", ram, fastboot, ubi, el);
			check(od_start_reads_inputs(ram, el) == (!ram && el != 3),
			      "inputs", ram, fastboot, ubi, el);
			check(od_start_dryrun_allowed(ram, el) == (ram && el == 3),
			      "dry run", ram, fastboot, ubi, el);
			if (got == OD_START_REFUSED)
				check(!od_start_reads_inputs(ram, el) &&
				      !od_start_dryrun_allowed(ram, el),
				      "refused before the flash", ram, fastboot,
				      ubi, el);
			if (ram)
				check(got != OD_START_FLASH, "no ordinary start",
				      ram, fastboot, ubi, el);
		}
		check(od_start_boots_slot(ram, fastboot) == (!ram || fastboot),
		      "slot boot", ram, fastboot, ubi, 3);
	}

	for (unsigned int i = 0; i < 8; i++) {
		const bool ram = i & 1;
		const bool el3_linux = i & 2;
		const bool ready = i & 4;

		check(od_start_fixes_dt(ram, el3_linux, ready) ==
		      (ready || (ram && el3_linux)), "device tree", ram,
		      el3_linux, ready, 3);
	}

	printf("opendot_start: %u checks, %u failures\n", checks, failures);

	return failures ? 1 : 0;
}
