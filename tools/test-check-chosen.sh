#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BOARD=$ROOT/buildroot/board/cannoli
DTS=mt8519-amazon-cannoli-ro.dts
REAL_DTB_SHA256=5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1
BUILD_DTB_SHA256=1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117
BUILD_RAM_DTB_SHA256=839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a
UBOOT_PROPERTIES="slot boot-reason trial fail-count record-seq fit-sha256 el cntfrq"
FAILS=0
TESTS=0
WORK=$(mktemp -d "${TMPDIR:-/tmp}/check-chosen-test.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT
SHELL_PATH=$(command -v sh)

result() {
	TESTS=$((TESTS + 1))
	if [ "$1" = 0 ]; then
		printf "ok   %s\n" "$2"
	else
		FAILS=$((FAILS + 1))
		printf "FAIL %s\n" "$2"
		cat "$WORK/log"
	fi
}

accepts() {
	sh "$BOARD/check-chosen.sh" "$WORK/dtb" > "$WORK/log" 2>&1
	result $? "accepts $1"
}

refuses() {
	! sh "$BOARD/check-chosen.sh" "$WORK/dtb" > "$WORK/log" 2>&1 && grep -qF "$2" "$WORK/log"
	result $? "refuses $1"
}

hash_is() {
	test "$(sha256sum < "$1" | cut -c1-64)" = "$2"
}

properties_are() {
	test "$(fdtget -p "$WORK/dtb" /chosen | tr '\n' ' ')" = "$1"
}

fresh() {
	cat "$WORK/real.dtb" > "$WORK/dtb"
}

with() {
	fresh
	fdtput "$@" || result 1 "fdtput $*"
}

stubbed() {
	rm -rf "${WORK:?}/bin"
	mkdir "$WORK/bin"
	for tool in awk cat dtc fdtget; do
		[ "$tool" = "$1" ] || ln -s "$(command -v "$tool")" "$WORK/bin/$tool"
	done
	if [ -n "$2" ]; then
		printf '#!%s\n%s\n' "$SHELL_PATH" "$2" > "$WORK/bin/$1"
		chmod 0755 "$WORK/bin/$1"
	fi
	fresh
	! PATH="$WORK/bin" "$SHELL_PATH" "$BOARD/check-chosen.sh" "$WORK/dtb" > "$WORK/log" 2>&1 &&
		! grep -q 'has no opendot' "$WORK/log"
	result $? "refuses when $3"
}

if [ -n "${REAL_DTB:-}" ]; then
	cat "$REAL_DTB" > "$WORK/real.dtb"
	hash_is "$WORK/real.dtb" "$REAL_DTB_SHA256"
	result $? "REAL_DTB is $REAL_DTB_SHA256"
	echo "input: the DTB of a build"
else
	dtc -q -I dts -O dtb -i "$BOARD/echo64/dts" -i "$BOARD" -o "$WORK/real.dtb" "$BOARD/$DTS" || exit 1
	echo "input: the DTB compiled here from $DTS; REAL_DTB is not set"
fi

fresh; accepts "the unmodified DTB"
properties_are "stdout-path bootargs echo64,install-mode "
result $? "its /chosen has only stdout-path, bootargs and echo64,install-mode"

for p in $UBOOT_PROPERTIES; do
	with -t s "$WORK/dtb" /chosen "opendot,$p" a
	refuses "opendot,$p" "only U-Boot may set: opendot,$p "
	with "$WORK/dtb" /chosen "opendot,$p"
	refuses "an empty opendot,$p" "only U-Boot may set: opendot,$p "
done
with "$WORK/dtb" /chosen opendot,unknown-1; refuses "an empty unknown property" "opendot,unknown-1 "
with -t x "$WORK/dtb" /chosen opendot,unknown-1 0; refuses "an unknown property" "opendot,unknown-1 "
with "$WORK/dtb" /chosen opendot,; refuses "a property named only 'opendot,'" "opendot, "
with -t s "$WORK/dtb" /chosen opendot,slot a
fdtput "$WORK/dtb" /chosen opendot,unknown-1
fdtput "$WORK/dtb" /chosen last
refuses "two among others, and names both" "opendot,"
grep -q 'opendot,slot' "$WORK/log" && grep -q 'opendot,unknown-1' "$WORK/log"
result $? "both are named"
with "$WORK/dtb" /chosen opendots; accepts "a name that only starts alike"
with "$WORK/dtb" /chosen vendor,opendot,slot; accepts "another vendor's property"
with "$WORK/dtb" /memory opendot,slot 2> /dev/null; accepts "a property outside /chosen"

size=$(($(wc -c < "$WORK/real.dtb")))
for n in 0 3 39 1000 $((size / 2)) $((size - 1)); do
	head -c "$n" "$WORK/real.dtb" > "$WORK/dtb"
	refuses "a DTB cut to $n of $size bytes" "does not parse"
done
fresh; printf '\000' | dd of="$WORK/dtb" bs=1 conv=notrunc 2> /dev/null; refuses "a wrong magic" "does not parse"
rm "$WORK/dtb"; refuses "a missing file" "does not parse"
fresh; fdtput -r "$WORK/dtb" /chosen; refuses "a DTB without /chosen" "exactly one /chosen"
fresh; fdtput -d "$WORK/dtb" /chosen stdout-path bootargs echo64,install-mode; refuses "an empty /chosen" "no properties"
fresh; fdtput -c "$WORK/dtb" /chosen@0; refuses "a second /chosen@0" "exactly one /chosen"
fresh; fdtput -c "$WORK/dtb" /chosfn; fdtput "$WORK/dtb" /chosfn opendot,slot
LC_ALL=C sed 's/chosfn/chosen/' "$WORK/dtb" > "$WORK/twin"; cat "$WORK/twin" > "$WORK/dtb"
refuses "a second node of the same name" "check-chosen:"

stubbed fdtget "" "fdtget is missing"
stubbed dtc "" "dtc is missing"
stubbed awk "" "awk is missing"
stubbed fdtget "exit 1" "fdtget fails"
stubbed fdtget 'case $1 in -l) echo chosen ;; *) echo bootargs; exit 1 ;; esac' "fdtget fails after the first property"
stubbed fdtget 'case $1 in -l) echo chosen; exit 1 ;; *) echo bootargs ;; esac' "the nodes cannot be listed"
stubbed awk "exit 2" "awk fails"

post_image() {
	rm -rf "${WORK:?}/images" "$WORK/board"
	mkdir "$WORK/images"
	cp -r "$BOARD" "$WORK/board"
	printf '%s\n' "$1" >> "$WORK/board/$DTS"
	for f in Image rootfs.squashfs system-cannoli-base.manifest; do
		cat "$BUILD_OUT/images/$f" > "$WORK/images/$f"
	done
	cp -p "$BUILD_OUT/images/opendot-stage1.list" "$WORK/images/"
	BINARIES_DIR=$WORK/images BUILD_DIR=$BUILD_OUT/build HOST_DIR=$BUILD_OUT/host TARGET_DIR=$BUILD_OUT/target \
		BR2_CONFIG=$BUILD_OUT/.config sh "$WORK/board/post-image.sh" > "$WORK/log" 2>&1
}

if [ -n "${BUILD_OUT:-}" ]; then
	post_image "" && test -s "$WORK/images/SHA256SUMS"
	result $? "post-image.sh passes on the output of a finished build"
	hash_is "$WORK/images/mt8519-amazon-cannoli-ro.dtb" "$BUILD_DTB_SHA256"
	result $? "and compiles the DTB $BUILD_DTB_SHA256"
	hash_is "$WORK/images/mt8519-amazon-cannoli-ram.dtb" "$BUILD_RAM_DTB_SHA256"
	result $? "and compiles the RAM DTB $BUILD_RAM_DTB_SHA256"
	for p in 'opendot,slot = "a";' 'opendot,fit-sha256;' 'opendot,unknown-1;'; do
		! post_image "/ { chosen { $p }; };" && grep -q 'only U-Boot may set: opendot,' "$WORK/log" && [ ! -e "$WORK/images/SHA256SUMS" ]
		result $? "post-image.sh stops on a DTS with $p"
	done
else
	echo "skip post-image.sh as a whole: BUILD_OUT, a finished Buildroot output directory, is not set"
	grep -qF 'sh "$BOARD_DIR/check-chosen.sh" "$DTB_OUT"' "$BOARD/post-image.sh"
	result $? "post-image.sh names the check"
	grep -qF 'sh "$BOARD_DIR/check-chosen.sh" "$RAM_DTB_OUT"' "$BOARD/post-image.sh"
	result $? "post-image.sh names the check for the RAM DTB"
fi

echo "$((TESTS - FAILS)) of $TESTS passed"
[ "$FAILS" = 0 ]
