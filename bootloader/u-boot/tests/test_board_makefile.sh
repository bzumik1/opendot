#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

board=$(cd "$(dirname "$0")/../src/board/opendot/cannoli" && pwd)
deps="DM_I2C SHA256 CONSOLE_RECORD WDT CYCLIC"
no_ubi="USB_FUNCTION_FASTBOOT with MTD_UBI requires MT8519_RAM_LOADER"
no_dep="MT8519_RAM_LOADER without fastboot requires"
count=0

expect() {
	name=$1
	want=$2
	shift 2
	count=$((count + 1))
	code=0
	out=$(printf 'include %s/Makefile\n.PHONY: show\nshow:\n\t@echo objects $(sort $(obj-y))\n' "$board" |
		env -i PATH="$PATH" make -s --no-print-directory -f - show "$@" 2>&1) || code=$?
	case $out in
	*"$want"*) ;;
	*)
		echo "test_board_makefile: $name: no '$want' in: $out" >&2
		exit 1
		;;
	esac
	case $want,$code in
	objects*,0 | [!o]*,[1-9]*) ;;
	*)
		echo "test_board_makefile: $name: make ended with $code: $out" >&2
		exit 1
		;;
	esac
}

ready=
for dep in $deps; do
	ready="$ready CONFIG_$dep=y"
done
for ram in n y; do
	for fastboot in n y; do
		for ubi in n y; do
			for oem in n y; do
				for el3 in n y; do
					set -- "CONFIG_MT8519_RAM_LOADER=${ram#n}" "CONFIG_USB_FUNCTION_FASTBOOT=${fastboot#n}" \
						"CONFIG_MTD_UBI=${ubi#n}" "CONFIG_FASTBOOT_OEM_BOARD=${oem#n}" "CONFIG_MT8519_EL3_LINUX=${el3#n}"
					case $ram$fastboot$ubi$oem$el3 in
					nyy??) want=$no_ubi ;;
					ynyny | ynyyy) want="objects cannoli.o diag.o fit_boot.o opendot_ab.o opendot_diag.o opendot_fit.o opendot_ram_image.o opendot_stamp.o telemetry.o" ;;
					yn???) want=$no_dep ;;
					yyyy?) want="objects cannoli.o diag.o fit_boot.o opendot_ab.o opendot_diag.o opendot_fit.o opendot_stamp.o telemetry.o" ;;
					??y??) want="objects cannoli.o fit_boot.o opendot_ab.o opendot_diag.o opendot_fit.o opendot_stamp.o telemetry.o" ;;
					*) want="objects cannoli.o opendot_ab.o opendot_diag.o opendot_fit.o opendot_stamp.o telemetry.o" ;;
					esac
					expect "loader=$ram fastboot=$fastboot ubi=$ubi oem=$oem el3=$el3" "$want" $ready "$@"
				done
			done
		done
	done
done
for dep in $deps; do
	expect "a loader without fastboot and without $dep" "$no_dep $dep" $ready "CONFIG_$dep=" \
		CONFIG_MT8519_RAM_LOADER=y CONFIG_MTD_UBI=y CONFIG_MT8519_EL3_LINUX=y
done
echo "test_board_makefile: $count checks passed"
