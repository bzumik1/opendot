#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OUT_DIR KEY_DIR KEY_NAME [BOUND_DIR]" >&2
	echo "OUT_DIR and KEY_DIR/KEY_NAME are those of a finished tools/test-fit-signatures.sh run with a throwaway key." >&2
	echo "The kernel and the DTB are synthetic; no CI artifact and no network is needed." >&2
	echo "BOUND_DIR adds real builds: uboot/ and stock-loader/, each with the Image, DTB and SquashFS of one build." >&2
	exit 2
}

[ $# -eq 3 ] || [ $# -eq 4 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(cd "$1" && pwd)
keydir=$(cd "$2" && pwd)
name=$3
bound=${4:+$(cd "$4" && pwd)}
tools=$out/work/main-a/tools
prod_dtb=$out/production/u-boot-signed.dtb
sb=$out/fit-test/sandbox
sb_prod=$out/fit-test/sandbox-prod.dtb
general=$out/fit-test/signed.itb
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
fit_header=$board/opendot_fit.h
check=$repo/tools/check-cannoli-fit.sh
sign=$repo/tools/sign-fit.sh
LIMIT=12697600
DEFAULT="cannoli-pvt-aluminum"
EPOCH=1767225600
CONFIGS="conf-1
cannoli-hvt
cannoli-hvt-recovery
cannoli-evt-aluminum
cannoli-evt-aluminum-recovery
cannoli-evt-plastic
cannoli-evt-plastic-recovery
cannoli-dvt-aluminum
cannoli-dvt-aluminum-recovery
cannoli-dvt-plastic
cannoli-dvt-plastic-recovery
cannoli-pvt-aluminum
cannoli-pvt-aluminum-recovery
cannoli-pvt-plastic
cannoli-pvt-plastic-recovery"

passed=0
failed=0

ok() {
	passed=$((passed + 1))
	echo "ok $passed - $1"
}

not_ok() {
	failed=$((failed + 1))
	echo "not ok - $1"
	[ -z "${2:-}" ] || echo "$2" | sed 's/^/#   /'
}

. "$repo/tools/sandbox-run.sh"

fail() {
	echo "test-cannoli-fit: $*" >&2
	exit 1
}

is() {
	if [ "$2" = "$3" ]; then
		ok "$1"
	else
		not_ok "$1" "expected: $2
got: $3"
	fi
}

sha() {
	sha256sum <"$1" | cut -d' ' -f1
}

size() {
	wc -c <"$1" | tr -d ' '
}

for f in "$prod_dtb" "$sb_prod" "$general" "$keydir/$name.key" "$keydir/$name.crt" "$fit_header"; do
	[ -f "$f" ] || fail "$f is missing"
done
for x in "$tools/mkimage" "$tools/fit_check_sign" "$tools/fdt_add_pubkey" "$sb/u-boot"; do
	[ -x "$x" ] || fail "$x is missing"
done

t=$out/cannoli-fit-test
rm -rf "${t:?}"
mkdir -p "$t/o"
private=$(mktemp -d "${TMPDIR:-/tmp}/cannoli-fit-test.XXXXXX")
trap 'rm -rf "${private:?}"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$private/tmp"
"$repo/tools/fit-key.sh" new "$private/release" opendot-release-test --temporary >"$t/keys.log" 2>&1 ||
	fail "cannot make the throwaway key opendot-release-test"
log=$t/sign.log

echo "# limits"

limit_of() {
	sed -n "s/^$2=\([0-9]*\)\$/\1/p" "$repo/$1"
}
is "sign-fit.sh, check-cannoli-fit.sh and post-image.sh hold the same limit" "$LIMIT $LIMIT $LIMIT" \
	"$(limit_of tools/sign-fit.sh MAX_BOOT_A_BYTES) $(limit_of tools/check-cannoli-fit.sh LIMIT) $(limit_of buildroot/board/cannoli/post-image.sh MAX_BOOT_A_BYTES)"
boot_max=$(($(sed -n 's/^#define OD_BOOT_MAX \(0x[0-9a-f]*\)$/\1/p' "$fit_header")))
if [ "$boot_max" -ge "$LIMIT" ]; then
	ok "OD_BOOT_MAX of opendot_fit.h ($boot_max B) holds every FIT the package limit lets through"
else
	not_ok "OD_BOOT_MAX of opendot_fit.h ($boot_max B) holds every FIT the package limit lets through"
fi

cat >"$private/make.py" <<'EOF'
import ctypes
import hashlib
import struct
import sys

zstd = ctypes.CDLL("libzstd.so.1")
zstd.ZSTD_compress.restype = ctypes.c_size_t
zstd.ZSTD_compress.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_int]
FILE, DIR, LINK = 0o100644, 0o40755, 0o120777
MANIFEST = "etc/opendot/system.manifest"


def system(mark, blocks=3, used=None, magic=b"hsqs"):
    size = blocks * 4096
    used = size - 100 if used is None else used
    return (magic + bytes(36) + used.to_bytes(8, "little") + mark * 64).ljust(size, b"\0")


def entry(name, mode, data=b"", links=1):
    raw = name.encode() + b"\0"
    fields = [1, mode, 0, 0, links, 0, len(data), 0, 0, 0, 0, len(raw), 0]
    head = b"070701" + b"".join(b"%08X" % f for f in fields) + raw
    head += bytes(-len(head) % 4)
    return head + data + bytes(-len(data) % 4)


def archive(entries):
    out = b"".join(entry(*e) for e in entries) + entry("TRAILER!!!", 0)
    return out + bytes(-len(out) % 512)


def frame(data):
    out = ctypes.create_string_buffer(len(data) + 1024)
    length = zstd.ZSTD_compress(out, len(out), data, len(data), 3)
    return out.raw[:length]


def builtin(data, size=None):
    padded = data + bytes(-len(data) % 8)
    return padded + (len(data) if size is None else size).to_bytes(8, "little")


def image(variant, sqfs):
    lines = ["format 1", "slot-policy uboot", f"bytes {len(sqfs)}", f"sha256 {hashlib.sha256(sqfs).hexdigest()}", ""]
    if variant == "stock-loader":
        lines[1] = "slot-policy stock-loader"
    elif variant == "other-policy":
        lines[1] = "slot-policy any"
    elif variant == "no-policy":
        del lines[1]
    elif variant == "format-2":
        lines[0] = "format 2"
    elif variant == "extra-line":
        lines[4:] = ["slot-policy uboot", ""]
    elif variant == "wrong-length":
        lines[2] = f"bytes {len(sqfs) + 4096}"
    elif variant == "upper-case":
        lines[3] = "sha256 " + lines[3][7:].upper()
    elif variant == "no-newline":
        lines.pop()
    text = "\n".join(lines).encode()
    if variant == "unbound":
        text = b"unbound\n"
    elif variant == "empty":
        text = b""
    files = [("init", FILE, b"#!/bin/sh\n"), ("etc", DIR, b"", 2), ("etc/opendot", DIR, b"", 2), (MANIFEST, FILE, text)]
    if variant == "no-manifest":
        files.pop()
    elif variant == "no-init":
        del files[0]
    elif variant == "twice":
        files.append(files[3])
    elif variant == "alias":
        files.append(("./" + MANIFEST, FILE, b"unbound\n"))
    elif variant == "symlink":
        files[3] = (MANIFEST, LINK, b"/init")
    elif variant == "hard-link":
        files[3] = (MANIFEST, FILE, text, 2)
    elif variant == "linked-directory":
        files[2] = ("etc/opendot", LINK, b"/mnt")
    cpio = archive(files)
    if variant == "second-archive":
        cpio += archive([(MANIFEST, FILE, b"unbound\n")])
    data = frame(cpio)
    if variant == "cut-archive":
        data = frame(cpio[:300])
    elif variant == "damaged":
        data = frame(b"x" * 5000)
    if variant == "none":
        return b""
    if variant == "unpacked":
        return builtin(cpio)
    if variant == "wrong-size":
        return builtin(data, len(data) + 1)
    if variant == "two":
        return builtin(data) + builtin(data)
    if variant == "loose-frame":
        other = frame(b"not the initramfs")
        return other + bytes(64 - len(other) % 8) + builtin(data)
    return builtin(data)


kind, path = sys.argv[1:3]
if kind == "system":
    sqfs = {
        "base": lambda: system(b"base"),
        "other": lambda: system(b"othr"),
        "longer": lambda: system(b"base") + bytes(4096),
        "padded": lambda: system(b"base") + bytes(512),
        "bad-superblock": lambda: system(b"base", used=4096),
        "no-squashfs": lambda: system(b"base", magic=b"ext4"),
    }[sys.argv[3]]()
    open(path, "wb").write(sqfs)
else:
    size, variant, sqfs = int(sys.argv[3]), sys.argv[4], open(sys.argv[5], "rb").read()
    head = struct.pack("<IIQQQQQQ", 0, 0, 0, 0x2000000, 0xa, 0, 0, 0)
    marks = b"" if variant == "no-guard" else b"\0opendot_guard\0"
    if variant == "installer":
        marks += b"quiet g_serial.idVendor=0x1234\0"
    body = head + b"ARMdbase" + bytes(4032) + marks + bytes(-len(marks) % 8) + image(variant, sqfs)
    assert len(body) <= size
    open(path, "wb").write(body.ljust(size, b"\0"))
EOF
make() {
	python3 -I "$private/make.py" "$@" || fail "cannot make $2"
}
dtb() {
	printf '/dts-v1/;\n/ {\n\tcompatible = %s;\n\tmodel = "od-model";\n};\n' "$1" | dtc -q -I dts -O dtb -o "$2" -
}
its() {
	cat <<EOF
/dts-v1/;

/ {
	description = "OpenDot synthetic cannoli FIT";
	#address-cells = <1>;

	images {
		kernel-1 {
			description = "synthetic kernel";
			data = /incbin/("Image");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0x40200000>;
			entry = <0x40200000>;
$1
			hash-1 { algo = "sha256"; };
		};

		fdt-1 {
			description = "synthetic fdt";
			data = /incbin/("board.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};
	};

	configurations {
		default = "$DEFAULT";
EOF
	for c in $CONFIGS; do
		printf '\t\t%s { description = "%s"; kernel = "kernel-1"; fdt = "fdt-1"; };\n' "$c" "$c"
	done
	printf '\t};\n};\n'
}

base=$t/base
in=$base/unsigned.itb
pack() {
	its "${1:-}" >"$base/boot.its"
	(cd "$base" && SOURCE_DATE_EPOCH=$EPOCH "$tools/mkimage" -f boot.its unsigned.itb >mkimage.log 2>&1) ||
		fail "mkimage: $(cat "$base/mkimage.log")"
}
new() {
	rm -rf "${base:?}"
	mkdir "$base"
	make system "$base/system.sqfs" base
	make image "$base/Image" "$1" bound "$base/system.sqfs"
	dtb '"amazon,cannoli", "mediatek,mt8519"' "$base/board.dtb"
	pack "${2:-}"
}

new 65536
bin=$tools
signer=$name
signer_dir=$keydir
path=

profile() {
	TMPDIR="$private/tmp" PATH="${path:-$PATH}" "$sign" --profile cannoli-612 --image "$base/Image" --dtb "$base/board.dtb" \
		--system "$base/system.sqfs" "$bin" "$signer_dir" "$signer" "$1" "$2"
}
plain() {
	TMPDIR="$private/tmp" PATH="${path:-$PATH}" "$sign" "$bin" "$signer_dir" "$signer" "$1" "$2"
}
state() {
	(cd "$1" && find . -printf '%p %y %m %i %s %l\n' | LC_ALL=C sort && find . -type f -exec sha256sum {} + | LC_ALL=C sort)
}
world() {
	state "$t/o"
	state "$base"
	ls -A "$private/tmp"
}
refused() {
	what=$1
	expect=$2
	shift 2
	before=$(world)
	if "$@" >"$log" 2>&1; then
		not_ok "refused, nothing changed: $what" "$(tail -5 "$log")"
	elif ! grep -qF -e "$expect" "$log"; then
		not_ok "refused with '$expect': $what" "$(tail -5 "$log")"
	elif [ "$(world)" != "$before" ]; then
		not_ok "refused, nothing changed: $what" "before:
$before
after:
$(world)"
	else
		ok "refused, nothing changed: $what"
	fi
}
accepted() {
	what=$1
	target=$2
	shift 2
	before=$(state "$base")
	if ! "$@" >"$log" 2>&1; then
		not_ok "accepted: $what" "$(tail -5 "$log")"
	elif [ "$(state "$base")" != "$before" ] || [ -n "$(ls -A "$private/tmp")" ] || [ "$(ls -A "$t/o")" != "${target##*/}" ]; then
		not_ok "accepted, input unchanged and nothing left over: $what" "$(ls -lA "$t/o" "$private/tmp")"
	else
		ok "accepted, input unchanged and nothing left over: $what"
	fi
}
clean() {
	rm -rf "${t:?}/o"
	mkdir "$t/o"
}

echo "# the production profile accepts what it should"

o=$t/o/boot.itb
accepted "a FIT of the profile" "$o" profile "$in" "$o"
[ -f "$o" ] || fail "nothing was signed: $(cat "$log")"
delta=$(($(size "$o") - $(size "$in")))
is "the log gives the size and SHA-256 of the written file" "out $(sha "$o")  $(size "$o") B" "$(grep '^out ' "$log")"
is "the output is readable by its owner only and has one link" "600 1" "$(stat -c '%a %h' "$o")"
if "$check" --signed "$name" "$o" "$base/Image" "$base/board.dtb" "$base/system.sqfs" >"$log" 2>&1; then
	ok "check-cannoli-fit.sh --signed accepts the output"
else
	not_ok "check-cannoli-fit.sh --signed accepts the output" "$(cat "$log")"
fi
wrong=
for c in $CONFIGS; do
	"$tools/fit_check_sign" -f "$o" -k "$prod_dtb" -c "$c" >"$log" 2>&1 || wrong="$wrong $c"
done
is "fit_check_sign accepts all 15 configurations against the production control DTB" "" "$wrong"
cp "$o" "$t/signed.itb"
clean
signer=opendot-release-test
signer_dir=$private/release
accepted "a key named opendot-release-*, with the profile" "$o" profile "$in" "$o"
clean
refused "a key named opendot-release-*, without the profile" "signs only with --profile" plain "$in" "$o"
signer=$name
signer_dir=$keydir

echo "# the limit holds for the signed file; signing adds $delta B here"

small=$(size "$in")
room=$(((LIMIT - small - delta) / 4 * 4))
valid_input() {
	new "$1"
	"$check" "$in" "$base/Image" "$base/board.dtb" "$base/system.sqfs" >"$log" 2>&1 || fail "the input is not valid: $(cat "$log")"
}
valid_input $((65536 + room))
accepted "the largest signed FIT of the profile" "$o" profile "$in" "$o"
got=$(size "$o")
if [ "$got" -le "$LIMIT" ] && [ $((got + 4)) -gt "$LIMIT" ]; then
	ok "it is $got B of $LIMIT B, from an input of $(size "$in") B; inputs grow by 4 B"
else
	not_ok "it is $got B, not within 4 B of $LIMIT B"
fi
clean
valid_input $((65536 + room + 4))
refused "a valid input of $(size "$in") B that is over the limit only with its signatures" \
	"the signed FIT is $((got + 4)) B, over the $LIMIT B" profile "$in" "$o"
valid_input $((65536 + LIMIT - small))
is "an input can be exactly at the limit before signing" "$LIMIT" "$(size "$in")"
refused "that input, with the profile" "the signed FIT is $((LIMIT + delta)) B, over the $LIMIT B" profile "$in" "$o"
refused "that input, without the profile" "the signed FIT is $((LIMIT + delta)) B, over the $LIMIT B" plain "$in" "$o"
new $((65536 + LIMIT - small + 4))
refused "an input of $(size "$in") B, before it is signed" "does not fit the profile" profile "$in" "$o"

exact() {
	n=x
	while [ ${#n} -le 4 ]; do
		new $((65536 + room - 64)) "			$n = <0>;"
		short=$(($1 - $(size "$in") - delta))
		if [ $((short % 4)) -eq 0 ]; then
			new $((65536 + room - 64 + short)) "			$n = <0>;"
			return 0
		fi
		n=x$n
	done
	fail "cannot make an input that signs to $1 B"
}
exact "$LIMIT"
accepted "without the profile, a signed FIT of exactly the limit" "$o" plain "$in" "$o"
is "its size" "$LIMIT" "$(size "$o")"
clean
exact $((LIMIT + 1))
refused "without the profile, one byte more" "the signed FIT is $((LIMIT + 1)) B, over the $LIMIT B" plain "$in" "$o"

echo "# an output that exists is never touched"

new 65536
echo kept >"$t/o/kept"
cp "$t/o/kept" "$o"
refused "a file" "exists, not overwriting" profile "$in" "$o"
rm "$o"
mkdir "$o"
refused "a directory" "exists, not overwriting" profile "$in" "$o"
rmdir "$o"
ln -s kept "$o"
refused "a symbolic link to a file" "exists, not overwriting" profile "$in" "$o"
rm "$o"
ln -s nowhere "$o"
refused "a dangling symbolic link" "exists, not overwriting" profile "$in" "$o"
rm "$o"
ln "$in" "$o"
refused "a hard link to the input" "exists, not overwriting" profile "$in" "$o"
rm "$o"
refused "the input itself" "exists, not overwriting" profile "$in" "$in"
refused "a directory that does not exist" "is not a writable directory" profile "$in" "$t/o/none/boot.itb"
clean

echo "# failures while signing and while publishing"

bin=$private/tools
wrappers=$private/wrappers
mkdir "$bin" "$wrappers"
for x in fit_check_sign fdt_add_pubkey; do
	ln -s "$tools/$x" "$bin/$x"
done
mkimage() {
	cat >"$bin/mkimage" <<EOF
#!/bin/sh
if [ "\$1" = -V ]; then exec "$tools/mkimage" -V; fi
for fit; do :; done
$1
EOF
	chmod +x "$bin/mkimage"
}
real="\"$tools/mkimage\" \"\$@\" || exit 1"
wrap() {
	rm -f "${wrappers:?}/cp" "${wrappers:?}/ln" "${wrappers:?}/sync"
	[ -n "$1" ] || return 0
	printf '#!/bin/sh\nreal=%s\nfor last; do :; done\n%s\n' "$(command -v "$1")" "$2" >"$wrappers/$1"
	chmod +x "$wrappers/$1"
}

raced() {
	before=$(state "$base")
	if profile "$in" "$o" >"$log" 2>&1; then
		not_ok "$1 made during signing is kept" "$(tail -5 "$log")"
	elif grep -q "cannot publish" "$log" && [ "$(stat -c %F "$o")" = "$2" ] && [ "$(ls -A "$t/o")" = boot.itb ] &&
		[ -z "$(ls -A "$private/tmp")" ] && [ "$(state "$base")" = "$before" ] && eval "$3"; then
		ok "$1 made during signing is kept, and nothing else is left"
	else
		not_ok "$1 made during signing is kept, and nothing else is left" "$(tail -5 "$log")
$(ls -lA "$t/o" "$private/tmp")"
	fi
	clean
}
mkimage "echo other >\"$o\"; $real"
raced "a file" "regular file" '[ "$(cat "$o")" = other ]'
mkimage "mkdir \"$o\"; $real"
raced "a directory" directory '[ -z "$(ls -A "$o")" ]'
mkimage "ln -s nowhere \"$o\"; $real"
raced "a dangling symbolic link" "symbolic link" '[ "$(readlink "$o")" = nowhere ]'

mkimage 'head -c 1000 /dev/zero >"$fit"; echo broken; exit 1'
refused "mkimage fails and leaves a damaged file" "could not sign" profile "$in" "$o"
mkimage 'exit 0'
refused "mkimage signs nothing and reports success" "does not verify" profile "$in" "$o"
mkimage "$real; fdtput -t s \"\$fit\" /configurations default cannoli-hvt"
refused "the default is moved after signing, where every signature still verifies" "the signed FIT does not fit the profile" profile "$in" "$o"
mkimage "$real; head -c $LIMIT /dev/zero >>\"\$fit\""
refused "the signed file is padded over the limit" "over the $LIMIT B" profile "$in" "$o"
script='$(sed "s/.*) //" "/proc/$PPID/stat" | cut -d" " -f2)'
for s in HUP:129 INT:130 TERM:143; do
	for target in "the helper:\$PPID" "the script:$script"; do
		mkimage "$real; kill -${s%:*} ${target#*:}"
		refused "SIG${s%:*} to ${target%%:*} while mkimage runs" "" profile "$in" "$o"
		profile "$in" "$o" >"$log" 2>&1 && got=0 || got=$?
		is "SIG${s%:*} to ${target%%:*} gives exit status ${s#*:}" "${s#*:}" "$got"
	done
done
bin=$tools

path=$wrappers:$PATH
staged="case \$last in \"$t/o\"/.sign-fit.*)"
wrap cp "$staged"' head -c 1000 "$1" >"$last"; echo "No space left on device" >&2; exit 1 ;; esac; exec "$real" "$@"'
refused "the copy next to the output runs out of space" "cannot write the signed FIT" profile "$in" "$o"
wrap cp "$staged"' head -c 1000 "$1" >"$last"; exit 0 ;; esac; exec "$real" "$@"'
refused "the copy next to the output is short and reports success" "differs from the signed FIT" profile "$in" "$o"
wrap cp "$staged"' "$real" "$@"; kill -TERM $PPID; exit 0 ;; esac; exec "$real" "$@"'
refused "SIGTERM between the copy and the publication" "" profile "$in" "$o"
wrap sync 'exit 1'
refused "the copy cannot be synced" "cannot sync" profile "$in" "$o"
wrap ln 'exit 1'
refused "the publication fails" "cannot publish" profile "$in" "$o"
wrap sync '[ ! -d "$last" ] || exit 1; exec "$real" "$@"'
if profile "$in" "$o" >"$log" 2>&1; then
	not_ok "a directory that cannot be synced is reported"
elif cmp -s "$o" "$t/signed.itb" && [ "$(ls -A "$t/o")" = boot.itb ]; then
	ok "a directory that cannot be synced is reported, and the output is complete"
else
	not_ok "a directory that cannot be synced is reported, and the output is complete" "$(cat "$log")"
fi
clean
wrap ""
path=

accepted "the same input after all the failures" "$o" profile "$in" "$o"
is "its bytes are those of the first run" "$(sha "$t/signed.itb")" "$(sha "$o")"
clean

echo "# the production profile refuses other FITs"

bad=$t/bad.itb
mutate() {
	what=$1
	expect=$2
	shift 2
	cp "$in" "$bad"
	"$@"
	refused "$what" "$expect" profile "$bad" "$o"
}
replace() {
	python3 -I -c '
import sys
path, old, new = sys.argv[1], sys.argv[2].encode(), sys.argv[3].encode()
data = open(path, "rb").read()
assert len(old) == len(new) and data.count(old) == 1
open(path, "wb").write(data.replace(old, new))
' "$bad" "$1" "$2"
}
rename_node() {
	python3 -I -c '
import sys
path, old, new = sys.argv[1], sys.argv[2].encode(), sys.argv[3].encode()
data = open(path, "rb").read()
old, new = (b"\0\0\0\1" + n + b"\0" for n in (old, new))
assert len(old) == len(new) and data.count(old) == 1
open(path, "wb").write(data.replace(old, new))
' "$bad" "$1" "$2"
}
add_config() {
	fdtput -c "$bad" "/configurations/$1"
	fdtput -t s "$bad" "/configurations/$1" description "$1"
	fdtput -t s "$bad" "/configurations/$1" kernel kernel-1
	fdtput -t s "$bad" "/configurations/$1" fdt fdt-1
}
add_image() {
	fdtput -c "$bad" "/images/$1"
	fdtput -t s "$bad" "/images/$1" type "$2"
	fdtput -t s "$bad" "/images/$1" data "$1"
}
rehash() {
	words=$(sha "$2" | sed 's/\(........\)/0x\1 /g')
	fdtput -t x "$bad" "/images/$1/hash-1" value $words
}

wrong_names="/configurations holds the nodes"
for c in $CONFIGS; do
	mutate "without $c" "$wrong_names" fdtput -r "$bad" "/configurations/$c"
done
mutate "a 16th configuration" "$wrong_names" add_config cannoli-mp
mutate "15 configurations, one under another name" "$wrong_names" rename_node cannoli-hvt cannoli-xvt
mutate "15 configurations, one name twice" "$wrong_names" rename_node cannoli-evt-plastic cannoli-dvt-plastic
for c in $CONFIGS; do
	[ "$c" != "$DEFAULT" ] || continue
	mutate "$c as the default" "/configurations default is '$c', not '$DEFAULT'" fdtput -t s "$bad" /configurations default "$c"
done
mutate "a default that is no configuration" "/configurations default" fdtput -t s "$bad" /configurations default cannoli-none
mutate "a timestamp of two cells" "/ timestamp is not one cell" fdtput -t u "$bad" / timestamp $EPOCH $EPOCH
mutate "a timestamp of one byte" "/ timestamp is not one cell" fdtput -t bx "$bad" / timestamp 1
mutate "no default" "/configurations holds the properties" fdtput -d "$bad" /configurations default
for c in $CONFIGS; do
	mutate "$c with another kernel" "/configurations/$c kernel is 'fdt-1', not 'kernel-1'" fdtput -t s "$bad" "/configurations/$c" kernel fdt-1
	mutate "$c with another DTB" "/configurations/$c fdt is 'kernel-1', not 'fdt-1'" fdtput -t s "$bad" "/configurations/$c" fdt kernel-1
done
mutate "a configuration without a DTB" "/configurations/cannoli-hvt holds the properties" fdtput -d "$bad" /configurations/cannoli-hvt fdt
mutate "a configuration with two DTBs" "fdt is 'fdt-1 fdt-1'" fdtput -t s "$bad" /configurations/cannoli-hvt fdt fdt-1 fdt-1
mutate "a configuration with a ramdisk" "holds the properties" fdtput -t s "$bad" /configurations/cannoli-hvt ramdisk fdt-1
mutate "a configuration with a compatible" "holds the properties" fdtput -t s "$bad" /configurations/cannoli-hvt compatible amazon,cannoli
mutate "a second kernel image" "/images holds the nodes" add_image kernel-2 kernel
mutate "a ramdisk image" "/images holds the nodes" add_image ramdisk-1 ramdisk
mutate "another kernel, hash left" "/images/kernel-1 data is not" replace ARMdbase ARMdevil
other_kernel() {
	replace ARMdbase ARMdevil
	sed 's/ARMdbase/ARMdevil/' "$base/Image" >"$t/Image-other"
	rehash kernel-1 "$t/Image-other"
}
mutate "another kernel, hash recomputed" "/images/kernel-1 data is not" other_kernel
mutate "the kernel with a wrong hash" "/images/kernel-1/hash-1 is not the SHA-256" rehash kernel-1 "$base/board.dtb"
mutate "another DTB of the same length" "/images/fdt-1 data is not" replace od-model od-modem
mutate "another load address of the kernel" "/images/kernel-1 load is 0x40280000" fdtput -t x "$bad" /images/kernel-1 load 0x40280000
mutate "another entry of the kernel" "/images/kernel-1 entry is 0x40280000" fdtput -t x "$bad" /images/kernel-1 entry 0x40280000
mutate "another load address of the DTB" "/images/fdt-1 load is 0x47000000" fdtput -t x "$bad" /images/fdt-1 load 0x47000000
mutate "a kernel marked as compressed" "/images/kernel-1 compression is 'gzip'" fdtput -t s "$bad" /images/kernel-1 compression gzip
mutate "a kernel of another architecture" "/images/kernel-1 arch is 'arm'" fdtput -t s "$bad" /images/kernel-1 arch arm
mutate "a kernel of another type" "/images/kernel-1 type is 'standalone'" fdtput -t s "$bad" /images/kernel-1 type standalone
mutate "a hash that is not sha256" "/images/fdt-1/hash-1 algo is 'crc32'" fdtput -t s "$bad" /images/fdt-1/hash-1 algo crc32
trailing() {
	printf 'x' >>"$bad"
}
mutate "a byte after the FIT" "but its header says" trailing
short() {
	head -c 5000 "$in" >"$bad"
}
mutate "a cut FIT" "but its header says" short
mutate "a FIT that is already signed" "holds the nodes 'signature-1'" cp "$t/signed.itb" "$bad"
mutate "a FIT of the general tests" "does not fit the profile" cp "$out/fit-test/unsigned.itb" "$bad"

other_target() {
	new 65536
	"$@"
	pack
}
other_target dtb '"amazon,cupcake", "mediatek,mt8519"' "$base/board.dtb"
refused "a DTB of another board, in the FIT and as --dtb" "is not compatible with amazon,cannoli" profile "$in" "$o"
other_target dtb '"amazon,cannoli"' "$base/board.dtb"
refused "a DTB without the SoC, in the FIT and as --dtb" "is not compatible with amazon,cannoli" profile "$in" "$o"
other_target cp "$base/boot.its" "$base/Image"
refused "a kernel that is no arm64 Image, in the FIT and as --image" "is not an arm64 Image" profile "$in" "$o"
new 65536

echo "# the kernel must be bound to the given system, for U-Boot slots; the key is not read before"

cat >"$wrappers/openssl" <<EOF
#!/bin/sh
echo called >>"$private/openssl.log"
exec openssl "\$@"
EOF
chmod +x "$wrappers/openssl"
locked() {
	OPENSSL=$wrappers/openssl profile "$@"
}
unbound() {
	: >"$private/openssl.log"
	refused "$1" "$2" locked "$in" "$o"
	is "the key was not read" "" "$(cat "$private/openssl.log")"
}
variant() {
	new 65536
	make image "$base/Image" 65536 "$1" "$base/system.sqfs"
	pack
	unbound "$2" "$3"
}
: >"$private/openssl.log"
accepted "the bound pair" "$o" locked "$in" "$o"
is "the key was read for it" yes "$([ ! -s "$private/openssl.log" ] || echo yes)"
is "the log names the system" "system $(sha "$base/system.sqfs")  $(size "$base/system.sqfs") B" "$(grep '^system [0-9a-f]\{64\} ' "$log")"
clean
not_one="slot-policy uboot"
variant no-guard "a kernel without the slot write guard" "has no slot write guard"
variant installer "the kernel of the installer system" "the kernel is the installer's"
variant stock-loader "a development build for the stock loader" "slot-policy stock-loader"
variant no-manifest "a kernel without a system manifest" "has no system manifest"
variant unbound "a kernel that was never bound" "not bound to a system"
variant empty "an empty manifest" "is not format 1 with $not_one"
variant other-policy "another slot policy" "is not format 1 with $not_one"
variant no-policy "a manifest without a slot policy" "is not format 1 with $not_one"
variant format-2 "another manifest format" "is not format 1 with $not_one"
variant extra-line "a manifest with a line too many" "is not format 1 with $not_one"
variant no-newline "a manifest without its last newline" "is not format 1 with $not_one"
variant wrong-length "a manifest with another length" "bound to another system"
variant upper-case "a manifest with an upper-case digest" "bound to another system"
variant twice "two manifests" "twice"
variant alias "a second manifest under another spelling" "unusual path"
variant symlink "a manifest that is a symbolic link" "not a regular file"
variant hard-link "a manifest that is a hard link" "not a regular file"
variant linked-directory "a manifest behind a linked directory" "is not a directory"
variant second-archive "a second archive that replaces the manifest" "goes on after its cpio trailer"
variant cut-archive "a cut archive" "cpio"
variant damaged "an initramfs that is no archive" "not one newc cpio archive"
variant no-init "an initramfs without /init" "/init in the initramfs"
variant none "a kernel without an initramfs" "holds 0 built-in"
variant unpacked "an initramfs that is not zstd" "holds 0 built-in"
variant wrong-size "an initramfs whose recorded size is wrong" "holds 0 built-in"
variant two "two initramfs" "holds 2 built-in"
new 65536
make image "$base/Image" 65536 loose-frame "$base/system.sqfs"
pack
accepted "a kernel with other zstd data before its initramfs" "$o" profile "$in" "$o"
clean
swapped() {
	new 65536
	make system "$base/system.sqfs" "$1"
	unbound "$2" "$3"
}
swapped other "another system of the same length" "bound to another system"
swapped longer "the system with a block more" "its superblock says"
swapped padded "the system with half a block more" "not a multiple of 4096"
swapped bad-superblock "a system with a wrong superblock length" "its superblock says"
swapped no-squashfs "a system that is no SquashFS" "is not SquashFS"
new 65536
printf 'X' | dd of="$base/system.sqfs" bs=1 seek=12287 conv=notrunc 2>/dev/null
unbound "the system with its last byte changed" "bound to another system"
new 65536
cp "$in" "$bad"
make system "$base/system.sqfs" other
make image "$base/Image" 65536 bound "$base/system.sqfs"
refused "a bound pair that is not the kernel in the FIT" "/images/kernel-1 data is not" locked "$bad" "$o"

echo "# kernels from before the manifest stay usable in tests, outside the production path"

new 65536
make image "$base/Image" 65536 no-manifest "$base/system.sqfs"
pack
accepted "such a kernel without the profile, with a test key" "$o" plain "$in" "$o"
is "its log says that the system binding was not checked" 1 "$(grep -c '^profile none: .*system binding' "$log")"
is "check-cannoli-fit.sh --historical-test says what it is" "HISTORICAL TEST ONLY: the system binding is not checked" \
	"$("$check" --historical-test --signed "$name" "$o" "$base/Image" "$base/board.dtb" 2>&1 | head -1)"
if "$check" --signed "$name" "$o" "$base/Image" "$base/board.dtb" "$base/system.sqfs" >"$log" 2>&1; then
	not_ok "check-cannoli-fit.sh refuses it otherwise"
else
	ok "check-cannoli-fit.sh refuses it otherwise"
fi
clean
signer=opendot-release-test
signer_dir=$private/release
refused "such a kernel with a release key, without the profile" "signs only with --profile" plain "$in" "$o"
refused "such a kernel with a release key, with the profile" "has no system manifest" profile "$in" "$o"
signer=$name
signer_dir=$keydir
refused "--historical-test as an option of sign-fit.sh" "usage:" "$sign" --historical-test "$tools" "$keydir" "$name" "$in" "$o"
new 65536

if [ -n "$bound" ]; then
	echo "# real builds"
	real_pair() {
		rm -rf "${base:?}"
		mkdir "$base"
		cp "$bound/$1/cannoli-612-Image" "$base/Image"
		cp "$bound/$1/mt8519-amazon-cannoli-ro.dtb" "$base/board.dtb"
		cp "$bound/$1/system-cannoli-base.sqfs" "$base/system.sqfs"
		chmod -R u+w "$base"
		pack
	}
	real_pair uboot
	accepted "a real kernel and the system it was built with" "$o" profile "$in" "$o"
	cp "$o" "$t/real.itb"
	clean
	printf 'X' | dd of="$base/system.sqfs" bs=1 seek=4000000 conv=notrunc 2>/dev/null
	unbound "the real kernel and its system with one byte changed" "bound to another system"
	real_pair stock-loader
	unbound "the real development build for the stock loader, with its own system" "slot-policy stock-loader"
	new 65536
fi

echo "# arguments"

option() {
	TMPDIR="$private/tmp" "$sign" "$@" "$tools" "$keydir" "$name" "$in" "$o"
}
refused "an unknown profile" "unknown profile" option --profile cannoli --image "$base/Image" --dtb "$base/board.dtb" --system "$base/system.sqfs"
refused "the profile without --system" "needs --image, --dtb and --system" option --profile cannoli-612 --image "$base/Image" --dtb "$base/board.dtb"
refused "a --system that does not exist" "is not a file" option --profile cannoli-612 --image "$base/Image" --dtb "$base/board.dtb" --system "$base/none"
refused "--system without the profile" "need --profile" option --system "$base/system.sqfs"
refused "the profile without --dtb" "needs --image, --dtb and --system" option --profile cannoli-612 --image "$base/Image" --system "$base/system.sqfs"
refused "the profile without --image" "needs --image, --dtb and --system" option --profile cannoli-612 --dtb "$base/board.dtb" --system "$base/system.sqfs"
refused "--image without the profile" "need --profile" option --image "$base/Image"
refused "an unknown option" "usage:" option --force
cp "$in" "$bad"
fdtput -r "$bad" /configurations/cannoli-hvt
accepted "without the profile, 14 configurations" "$o" plain "$bad" "$o"
is "its log says that the profile was not checked" 1 "$(grep -c '^profile none: ' "$log")"
clean

echo "# the package check is not the check at boot"

same=yes
for f in fit_boot.c opendot_fit.c opendot_fit.h opendot_start.h; do
	cmp -s "$board/$f" "$sb/cmd/$f" || same="$f differs"
done
is "the sandbox was built from the board's fit_boot.c, opendot_fit.c and opendot_start.h as they are now" yes "$same"
od_check() {
	sandbox_run "$t/sb.log" 120 "$sb/u-boot" "$sb_prod" "if load hostfs - 48200000 $1; then od_fit_select 48200000 \${filesize}; fi"
	sandbox_errno SELECT
}
package() {
	if "$check" --signed "$name" "$1" "$base/Image" "$base/board.dtb" "$base/system.sqfs" >"$log" 2>&1; then
		echo accept
	else
		echo reject
	fi
}
is "the signed FIT: the package check and od_fit_select() accept" "accept 0" "$(package "$t/signed.itb") $(od_check "$t/signed.itb")"
cp "$t/signed.itb" "$bad"
fdtput -t s "$bad" /configurations default cannoli-hvt
is "the default moved to another signed configuration: only the package check refuses" "reject 0" "$(package "$bad") $(od_check "$bad")"
is "a signed FIT of 3 configurations and another kernel: only the package check refuses" "reject 0" "$(package "$general") $(od_check "$general")"
cp "$t/signed.itb" "$bad"
python3 -I -c '
import subprocess, sys
path, node = sys.argv[1], "/configurations/cannoli-pvt-aluminum/signature-1"
value = subprocess.run(["fdtget", "-t", "r", path, node, "value"], capture_output=True, check=True).stdout[:-1]
data = open(path, "rb").read()
assert len(value) == 512 and data.count(value) == 1
open(path, "wb").write(data.replace(value, bytes([value[0] ^ 1]) + value[1:]))
' "$bad"
is "a damaged signature value: only od_fit_select() refuses" "accept -1" "$(package "$bad") $(od_check "$bad")"

if [ -n "$bound" ]; then
	is "od_fit_select() accepts the signed real FIT" 0 "$(od_check "$t/real.itb")"
fi

echo "# the pinned inputs of test-linux-fit-signatures.sh"

mini=$t/mini
mkdir -p "$mini/tools" "$mini/inputs/zip" "$mini/inputs/pr1"
cp "$repo/tools/linux-fit-inputs.sh" "$mini/tools/"
echo zip >"$mini/inputs/zip/pr1.zip"
echo kernel >"$mini/inputs/pr1/Image"
{
	echo "artifact pr1 1 2 $(sha "$mini/inputs/zip/pr1.zip")"
	echo "member pr1 Image $(sha "$mini/inputs/pr1/Image")"
} >"$mini/tools/linux-fit-inputs.txt"
inputs() {
	if "$mini/tools/linux-fit-inputs.sh" "$@" >"$log" 2>&1; then
		echo accept
	else
		echo reject
	fi
}
is "verify accepts the pinned files" accept "$(inputs verify "$mini/inputs")"
echo kernel2 >"$mini/inputs/pr1/Image"
is "verify refuses a changed file" reject "$(inputs verify "$mini/inputs")"
rm "$mini/inputs/pr1/Image"
is "verify refuses a missing file" reject "$(inputs verify "$mini/inputs")"
is "fetch refuses a directory that exists" "reject exists" "$(inputs fetch "$mini/inputs") $(grep -o exists "$log")"
is "fetch refuses a directory inside the repository" "reject inside the repository" \
	"$(inputs fetch "$mini/new") $(grep -o 'inside the repository' "$log")"
rm -rf "${mini:?}"

rm -f "$bad" "$t/Image-other"
echo "# $passed passed, $failed failed"
[ "$failed" -eq 0 ]
