# shellcheck shell=sh
# shellcheck disable=SC2034,SC2154

LEB=258048
BOOT_LEBS=53
MAX=13676544
DATA=4096
A=0x10000000
B=0x12000000
R=0x14000000
S=0x15000000

load_slot_sources() {
	cp -R "$out/work/src/u-boot" "$sb"
	for f in cannoli.c cannoli.h opendot_ab.c opendot_ab.h opendot_diag.c opendot_diag.h opendot_fit.c opendot_fit.h opendot_ram_image.h opendot_stamp.c opendot_stamp.h opendot_start.h fit_boot.c fit_boot.h telemetry.h; do
		cp "$board/$f" "$sb/cmd/"
	done
	cp "$tests/opendot_load_slot_test.c" "$tests/opendot_load_slot_test.h" "$sb/cmd/"
	cat >>"$sb/cmd/Makefile" <<'EOF'
obj-y += opendot_load_slot_test.o cannoli.o opendot_ab.o opendot_diag.o opendot_fit.o opendot_stamp.o fit_boot.o
CFLAGS_cannoli.o += -include $(srctree)/cmd/opendot_load_slot_test.h
EOF
	python3 -I - "$sb" <<'EOF'
import sys

def edit(path, old, new):
    path = sys.argv[1] + "/" + path
    text = open(path).read()
    assert text.count(old) == 1, (path, old)
    open(path, "w").write(text.replace(old, new))

edit("board/sandbox/sandbox.c", "int ft_board_setup(", "int sandbox_ft_board_setup(")
edit("arch/sandbox/lib/bootm.c", "int booti_setup(", "int sandbox_booti_setup(")
edit("arch/sandbox/lib/Makefile", "obj-$(CONFIG_PCI)\t\t+= pci_io.o", "obj-y\t\t\t\t+= image.o\nobj-$(CONFIG_PCI)\t\t+= pci_io.o")
edit("boot/Kconfig", "depends on !(NIOS2 || SANDBOX || SH || XTENSA)\n\tdef_bool y\n\thelp\n\t  Enable initrd_high", "depends on !(NIOS2 || SH || XTENSA)\n\tdef_bool y\n\thelp\n\t  Enable initrd_high")
EOF
	cp "$sb/arch/arm/lib/image.c" "$sb/arch/sandbox/lib/image.c"
}

load_slot_make() {
	make -C "$sb" sandbox_defconfig >"$t/sandbox.log" 2>&1 || fail "sandbox_defconfig failed: $(tail -20 "$t/sandbox.log")"
	cat >>"$sb/.config" <<'EOF'
CONFIG_SANDBOX_RAM_SIZE_MB=1536
CONFIG_SYS_LOAD_ADDR=0x48200000
CONFIG_SYS_BOOTM_LEN=0x8000000
CONFIG_OF_BOARD_SETUP=y
CONFIG_CMD_BOOTI=y
CONFIG_GZIP=y
CONFIG_MTD_UBI=y
CONFIG_MTD_UBI_WL_THRESHOLD=4096
CONFIG_MTD_UBI_BEB_LIMIT=20
# CONFIG_MTD_UBI_FASTMAP is not set
# CONFIG_MTD_RAW_NAND is not set
# CONFIG_CMD_NAND is not set
# CONFIG_CMD_IOTRACE is not set
# CONFIG_IO_TRACE is not set
# CONFIG_CMD_MTDPARTS is not set
# CONFIG_CMD_RKMTD is not set
# CONFIG_RKMTD is not set
# CONFIG_WDT_ALARM_SANDBOX is not set
EOF
	make -C "$sb" olddefconfig >>"$t/sandbox.log" 2>&1 || fail "sandbox olddefconfig failed: $(tail -20 "$t/sandbox.log")"
	for s in SANDBOX_RAM_SIZE_MB=1536 SYS_LOAD_ADDR=0x48200000 SYS_BOOTM_LEN=0x8000000 MTD_UBI=y MTD_UBI_WL_THRESHOLD=4096 MTD_UBI_BEB_LIMIT=20 FIT_SIGNATURE=y RSA_VERIFY=y OF_BOARD_SETUP=y CMD_FDT=y CMD_BOOTI=y GZIP=y; do
		grep -qx "CONFIG_$s" "$sb/.config" || fail "sandbox: CONFIG_$s is not set"
	done
	for s in MTD_UBI_FASTMAP MTD_RAW_NAND RKMTD CMD_IOTRACE IO_TRACE WDT_ALARM_SANDBOX; do
		! grep -q "^CONFIG_$s=" "$sb/.config" || fail "sandbox: CONFIG_$s is set"
	done
	make -C "$sb" -j"$jobs" NO_SDL=1 u-boot u-boot.dtb >>"$t/sandbox.log" 2>&1 || {
		tail -40 "$t/sandbox.log" >&2
		fail "sandbox build failed"
	}
	python3 -I - "$dts" "$t/nand.dts" <<'EOF'
import re, sys
text = open(sys.argv[1]).read()
found = re.findall(r"^\t\t\tpartitions \{\n.*?^\t\t\t\};\n", text, re.M | re.S)
assert len(found) == 1
open(sys.argv[2], "w").write('/dts-v1/;\n/plugin/;\n&{/} {\n\tod-test-nand {\n' + found[0] + "\t};\n};\n")
EOF
	dtc -q -I dts -O dtb -o "$t/nand.dtbo" "$t/nand.dts"
	fdtoverlay -i "$sb/u-boot.dtb" -o "$t/dev.dtb" "$t/nand.dtbo" || fail "cannot add the board's partitions to the control DTB"
	cp "$t/dev.dtb" "$t/prod.dtb"
	mkdir "$t/pub"
	cp "$keydir/$name.crt" "$t/pub/"
	"$tools/fdt_add_pubkey" -a sha256,rsa4096 -k "$t/pub" -n "$name" -r conf "$t/prod.dtb"
	part=$(python3 -I -c '
import re, sys
text = open(sys.argv[1]).read()
found = re.findall(r"label = \"ubi0\";\s*reg = <(0x[0-9a-f]+) (0x[0-9a-f]+)>;\s*read-only;", text)
assert len(found) == 1
print(*found[0])
' "$dts")
}

size_of() {
	wc -c <"$1" | tr -d ' '
}

geometry() {
	printf 'od_nand new %s && ' "$part"
	for v in "uboot_a 0 4" "uboot_b 1 4" "tee1 2 3" "tee2 3 3" "idme_nand 4 1" "persist 5 20" "misc 6 1" "system_a 9 508" "system_b 10 508" "cache 11 20" "userdata 12 $((791 + 106 - $1 - $2))" "mcupm_a 13 2" "mcupm_b 14 2" "scp_a 15 5" "scp_b 16 5"; do
		printf 'od_nand volume %s dynamic && ' "$v"
	done
	[ "$1" -eq 0 ] || printf 'od_nand volume boot_a 7 %s %s && ' "$1" "$3"
	[ "$2" -eq 0 ] || printf 'od_nand volume boot_b 8 %s %s && ' "$2" "$3"
}

put() {
	s=$(size_of "$2")
	printf 'load hostfs - %s %s && od_nand update %s %s %s %s && ' "$3" "$2" "$1" "$3" "${4:-$s}" "${5:-$s}"
}

record() {
	printf 'load hostfs - %s %s && od_nand leb cache 0 %s 4096 && od_nand leb cache 1 %s 4096 && ' $R "$t/$1" $R $R
}
