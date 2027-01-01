#!/bin/sh
set -eu

if [ $# -ne 3 ] || [ ! -d "$1" ] || [ ! -d "$2/linux/packaging" ] || [ ! -d "$3/package/1.0" ] || [ ! -d "$3/trust" ]; then
	echo "usage: $0 UBOOT_TOOLS_DIR FIT_INPUT_CACHE TEST_PACKAGE_DIR" >&2
	echo "TEST_PACKAGE_DIR is the output of make-ota-test-package.sh." >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
uboot=$(realpath "$1")
cache=$(realpath "$2")
made=$(realpath "$3")
image=$(sed -n 's/^FIT_IMAGE=//p' "$repo/tools/handover-tools.sh")
name=opendot-ota-test
phrase="open sesame 7"
fit=cannoli-612.itb
system="system-cannoli-base"
ram=mt8519-amazon-cannoli-ram.dtb
commit_a=1111111111111111111111111111111111111111
commit_b=2222222222222222222222222222222222222222
OPENDOT_TOOLS_COMMIT=$(git -C "$repo" rev-parse HEAD)
export OPENDOT_TOOLS_COMMIT
work=$(mktemp -d)
keys=$(mktemp -d /dev/shm/ota-make.XXXXXX)
trap 'rm -rf "$work" "$keys"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
count=0

[ "$(stat -f -c %T "$keys")" = tmpfs ] || { echo "/dev/shm is not a tmpfs" >&2; exit 1; }

here() {
	docker run --rm -i --pull=never --network none --read-only --cap-drop ALL \
		--security-opt no-new-privileges --tmpfs /tmp:size=64m "$@"
}

raw_public() {
	here --entrypoint sh "$image" -euc \
		'cat >/tmp/k; openssl pkey -in /tmp/k -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d " \n"' <"$1"
}

umask 077
here --entrypoint openssl "$image" genpkey -algorithm ed25519 >"$keys/approver.pem"
approver_public=$(raw_public "$keys/approver.pem")
here --mount "type=bind,src=$keys,dst=/keys" --mount "type=bind,src=$repo/tools,dst=/tools,readonly" \
	--entrypoint sh "$image" -euc '/tools/fit-key.sh new /keys/own opendot-ota-test --temporary >/dev/null 2>&1'
mkdir "$keys/locked"
cp "$keys/own/$name.crt" "$keys/locked/"
here --mount "type=bind,src=$keys,dst=/keys" --entrypoint openssl "$image" \
	pkey -in "/keys/own/$name.key" -aes256 -passout "pass:$phrase" -out "/keys/locked/$name.key"
echo "$phrase" >"$keys/pass"
mkdir "$keys/gitkeys"
cp "$keys/own/$name.key" "$keys/own/$name.crt" "$keys/gitkeys/"
git init -q "$keys/gitkeys"
umask 022
want=$(here --mount "type=bind,src=$keys/own/$name.crt,dst=/crt,readonly" --entrypoint sh "$image" -euc \
	"openssl x509 -noout -modulus -in /crt | sed 's/^Modulus=//' | tr 'A-F' 'a-f' | tr -d '\n' | sha256sum | cut -d' ' -f1")
crt=$keys/own/$name.crt

mkdir "$work/build0" "$work/build1" "$work/out"
for pair in 0:1.0:$commit_a 1:1.1:$commit_b; do
	n=${pair%%:*}
	rest=${pair#*:}
	version=${rest%%:*}
	commit=${rest#*:}
	for file in cannoli-612-Image mt8519-amazon-cannoli-ro.dtb "$system.manifest" "$system.sqfs"; do
		cp "$made/package/$version/$file" "$work/build$n/"
	done
	echo "commit $commit" >"$work/build$n/ORIGIN"
	(cd "$work/build$n" && sha256sum cannoli-612-Image mt8519-amazon-cannoli-ro.dtb "$system.sqfs" "$system.manifest" >SHA256SUMS)
done
echo "a RAM device tree" >"$work/build0/$ram"
(cd "$work/build0" && sha256sum "$ram" >>SHA256SUMS)

keydir=$keys/own

make() {
	out=$1
	shift
	"$repo/tools/make-ota-package.sh" "$repo" "$uboot" "$cache" "$keydir" "$name" "$out" "$@" >"$work/log" 2>&1
}

without_terminal() {
	out=$1
	shift
	setsid -w "$repo/tools/make-ota-package.sh" "$repo" "$uboot" "$cache" "$keydir" "$name" "$out" "$@" >"$work/log" 2>&1
}

approve() {
	"$repo/tools/approve-package.sh" "$1" "$crt" "$want" "$keys/approver.pem" "$approver_public" "$2" \
		"$repo" "$uboot" "$3" >"$work/log" 2>&1
}

refused() {
	kind=$1
	what=$2
	pattern=$3
	shift 3
	status=0
	"$kind" "$@" || status=$?
	if [ "$status" = 0 ]; then
		echo "FAIL: $what: it was accepted" >&2
		exit 1
	fi
	grep -qE "$pattern" "$work/log" || {
		echo "FAIL: $what: refused for another reason:" >&2
		tail -5 "$work/log" >&2
		exit 1
	}
	count=$((count + 1))
	echo "ok: $what: $(grep -oE "$pattern" "$work/log" | head -1)"
}

must() {
	"$@" || {
		echo "FAIL: $*" >&2
		tail -8 "$work/log" >&2
		exit 1
	}
}

sums() {
	(cd "$1" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >"$work/sums" && cp "$work/sums" SHA256SUMS)
}

must make "$work/p1" "1.0=$work/build0"
grep -q "^certificate modulus SHA-256 $want\$" "$work/log"
grep -q "^1.0 commit $commit_a\$" "$work/log"
grep -qE "^[0-9a-f]{64}  1.0/$fit\$" "$work/log"
grep -qE "^[0-9a-f]{64}  1.0/$system.sqfs\$" "$work/log"
[ "$(wc -l <"$work/p1/SHA256SUMS")" = 6 ]
[ ! -e "$work/p1/1.0/$ram" ]
echo "ok: a package of one build is made, with the fingerprint and the hashes, and without the RAM device tree that the build lists"

refused approve "a build of a commit other than the default" "1.0 is not of commit $OPENDOT_TOOLS_COMMIT" "$work/p1" 1 "$work/out/a1"
OPENDOT_BUILD_COMMITS=$commit_a must approve "$work/p1" 1 "$work/out/a1"
[ "$(sed -n 1,2p "$work/out/a1/approved")" = "opendot-ota-approved 2
sequence 1" ]
[ "$(grep -c '^build ' "$work/out/a1/approved")" = 1 ]
grep -qx "commit 1.0 $commit_a" "$work/out/a1/report"
grep -qx "tools $OPENDOT_TOOLS_COMMIT" "$work/out/a1/report"
echo "ok: the first package is approved with sequence 1"

must make "$work/p2" "1.0=$work/p1/1.0" "1.1=$work/build1"
cmp "$work/p1/1.0/$fit" "$work/p2/1.0/$fit"
cmp "$work/p1/1.0/ORIGIN" "$work/p2/1.0/ORIGIN"
if cmp -s "$work/p2/1.0/$fit" "$work/p2/1.1/$fit"; then
	echo "FAIL: two versions with the same FIT" >&2
	exit 1
fi
OPENDOT_BUILD_COMMITS="$commit_a $commit_b" must approve "$work/p2" 2 "$work/out/a2"
[ "$(sed -n 1,2p "$work/out/a2/approved")" = "opendot-ota-approved 2
sequence 2" ]
[ "$(sed -n 's/^build \([^ ]*\) .*/\1/p' "$work/out/a2/approved" | tr '\n' ' ')" = "1.0 1.1 " ]
[ "$(grep '^build 1.0 ' "$work/out/a1/approved")" = "$(grep '^build 1.0 ' "$work/out/a2/approved")" ]
grep -qx "commit 1.0 $commit_a" "$work/out/a2/report"
grep -qx "commit 1.1 $commit_b" "$work/out/a2/report"
echo "ok: the signed 1.0 is the same in both packages; the second package is approved with sequence 2"

mkdir "$work/out/r"
cp -R "$work/p1/1.0" "$work/manifest"
chmod -R u+w "$work/manifest"
cp "$work/build1/$system.manifest" "$work/manifest/"
refused make "a signed version with the manifest of another build" "1.0 has another manifest" "$work/out/r/y" "1.0=$work/manifest"
OPENDOT_BUILD_COMMITS=$commit_a refused approve "a version of a commit that is not named" "1.1 is not of commit $commit_a" "$work/p2" 3 "$work/out/r/x"
cp -R "$work/p2" "$work/p3"
chmod -R u+w "$work/p3"
printf 'commit %s\n' "$commit_b" >>"$work/p3/1.1/ORIGIN"
sums "$work/p3"
OPENDOT_BUILD_COMMITS="$commit_a $commit_b" refused approve "two commit lines" "1.1 has not exactly one commit line" "$work/p3" 3 "$work/out/r/x"
upper=$(echo "$commit_a" | tr 1 A)
tab=$(printf '\t')
for bad in "" " " "${commit_a%?}" "${commit_a}1" "$upper" "$commit_a;$commit_b" "$commit_a${tab}$commit_b" "*"; do
	OPENDOT_BUILD_COMMITS=$bad refused approve "OPENDOT_BUILD_COMMITS '$bad'" "OPENDOT_BUILD_COMMITS" "$work/p1" 3 "$work/out/r/x"
done
for bad in "" "${commit_a%?}" "$upper" "${commit_a}1"; do
	OPENDOT_TOOLS_COMMIT=$bad refused approve "OPENDOT_TOOLS_COMMIT '$bad'" "OPENDOT_TOOLS_COMMIT" "$work/p1" 3 "$work/out/r/x"
	OPENDOT_TOOLS_COMMIT=$bad refused make "OPENDOT_TOOLS_COMMIT '$bad'" "OPENDOT_TOOLS_COMMIT" "$work/out/r/y" "1.0=$work/build0"
done
[ -z "$(ls -A "$work/out/r")" ]

refused make "an existing output" "exists" "$work/p1" "1.0=$work/build0"
ln -s "$work/p1" "$work/out/link"
refused make "an output that is a link" "exists" "$work/out/link" "1.0=$work/build0"
keydir=$keys/gitkeys refused make "a key directory in a git tree" "is in a git work tree" "$work/out/r/y" "1.0=$work/build0"
mkdir "$work/gitout"
git init -q "$work/gitout"
refused make "an output in a git tree" "would be in a git work tree" "$work/gitout/y" "1.0=$work/build0"
refused make "a duplicate version" "given twice" "$work/out/r/y" "1.0=$work/build0" "1.0=$work/build1"
refused make "a bad version name" "bad version name" "$work/out/r/y" "../x=$work/build0"
refused make "a version without a directory" "is not VERSION=DIR" "$work/out/r/y" "$work/build0"
ln -s "$work/build0" "$work/linked"
refused make "a build directory that is a link" "is not a directory" "$work/out/r/y" "1.0=$work/linked"
keydir=$keys/locked refused without_terminal "an encrypted key without PASS_FILE and without a terminal" "the key is encrypted and PASS_FILE is not set" "$work/out/r/y" "1.0=$work/build0"
chmod 644 "$keys/own/$name.key"
refused make "a key that others can read" "the key is open to others" "$work/out/r/y" "1.0=$work/build0"
chmod 400 "$keys/own/$name.key"

cp -R "$work/build0" "$work/noorigin"
rm "$work/noorigin/ORIGIN"
refused make "a build without ORIGIN and OPENDOT_BUILD_COMMIT" "has no ORIGIN and OPENDOT_BUILD_COMMIT is not set" "$work/out/r/y" "1.0=$work/noorigin"
OPENDOT_BUILD_COMMIT=${commit_a%?}x refused make "a malformed OPENDOT_BUILD_COMMIT" "OPENDOT_BUILD_COMMIT is not 40 lower-case hex" "$work/out/r/y" "1.0=$work/noorigin"
OPENDOT_BUILD_COMMIT=$commit_b refused make "OPENDOT_BUILD_COMMIT against the ORIGIN of the build" "is not the commit of" "$work/out/r/y" "1.0=$work/build0"
printf 'commit %s\n' "$commit_b" >>"$work/build0/ORIGIN"
refused make "a build with two commit lines" "has not exactly one commit line" "$work/out/r/y" "1.0=$work/build0"
echo "commit $commit_a" >"$work/build0/ORIGIN"

cp -R "$work/build0" "$work/listed"
rm "$work/listed/$ram"
refused make "a RAM device tree that is listed and missing" "$ram: FAILED open or read" "$work/out/r/y" "1.0=$work/listed"
cp "$work/build0/$ram" "$work/listed/$ram"
echo other >"$work/listed/other"
(cd "$work/listed" && sha256sum other >>SHA256SUMS)
refused make "a build that lists another file" "does not list the four files of a build" "$work/out/r/y" "1.0=$work/listed"

cp -R "$work/build1" "$work/mismatch"
chmod -R u+w "$work/mismatch"
cp "$work/build0/$system.sqfs" "$work/build0/$system.manifest" "$work/mismatch/"
(cd "$work/mismatch" && sha256sum cannoli-612-Image mt8519-amazon-cannoli-ro.dtb "$system.sqfs" "$system.manifest" >SHA256SUMS)
refused make "the system of another build next to the kernel" "does not fit the profile|the kernel is bound to another system" "$work/out/r/y" "1.1=$work/mismatch"
echo damaged >>"$work/build1/$system.manifest"
refused make "a file that differs from SHA256SUMS" "FAILED|did NOT match|nothing was made" "$work/out/r/y" "1.1=$work/build1"
[ -z "$(ls -A "$work/out/r")" ]
[ -z "$(find "$work" -maxdepth 1 -name '.make.*')" ] || { echo "FAIL: a staging directory was left" >&2; exit 1; }

keydir=$keys/locked PASS_FILE=$keys/pass must make "$work/p4" "1.0=$work/build0"
OPENDOT_BUILD_COMMITS=$commit_a must approve "$work/p4" 1 "$work/out/a4"
echo "ok: an encrypted key signs with PASS_FILE"
typed() {
	python3 -I - "$1" "$2" "$log" "$repo/tools/make-ota-package.sh" "$repo" "$uboot" "$cache" "$keys/locked" "$name" "$3" "1.0=$work/build0" <<'TYPED'
import os
import pty
import sys

phrase, want, log = sys.argv[1:4]
os.environ.pop("PASS_FILE", None)
child, terminal = pty.fork()
if child == 0:
    os.execv(sys.argv[4], sys.argv[4:])
seen = b""
sent = False
while True:
    try:
        part = os.read(terminal, 4096)
    except OSError:
        break
    if not part:
        break
    seen += part
    if not sent and b"passphrase of " in seen:
        os.write(terminal, phrase.encode() + b"\n")
        sent = True
code = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
with open(log, "wb") as out:
    out.write(seen)
if not sent or (code == 0) != (want == "0") or (phrase and phrase.encode() in seen):
    sys.exit(f"FAIL: a typed passphrase: exit {code}, asked {sent}")
TYPED
}
log=$work/typed
typed "$phrase" 0 "$work/p5" || { cat "$log" >&2; exit 1; }
cmp "$work/p4/1.0/$fit" "$work/p5/1.0/$fit"
echo "ok: an encrypted key signs with a typed passphrase"
typed wrong-phrase 1 "$work/out/r/y" || { cat "$log" >&2; exit 1; }
grep -q "could not be decrypted" "$log"
typed "" 1 "$work/out/r/y" || { cat "$log" >&2; exit 1; }
grep -q "no passphrase was typed" "$log"
[ -z "$(ls -A "$work/out/r")" ]
echo "ok: a wrong or empty typed passphrase makes nothing"
if grep -rq 'PRIVATE KEY' "$work/p1" "$work/p2" "$work/p4" "$work/log"; then
	echo "FAIL: a private key was written out" >&2
	exit 1
fi
echo "PASS: 4 packages made and approved, $count refusals"
