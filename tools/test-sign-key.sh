#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OUT_DIR" >&2
	echo "OUT_DIR is the output of tools/build-bootloader.sh; only its host tools are used. The keys are made here and thrown away." >&2
	exit 2
}

[ $# -eq 1 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
tools=$(cd "$1" && pwd)/work/main-a/tools
name=opendot-test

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

fail() {
	echo "test-sign-key: $*" >&2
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

for x in mkimage fit_check_sign fdt_add_pubkey; do
	[ -x "$tools/$x" ] || fail "$tools/$x is missing"
done

private=$(mktemp -d "${TMPDIR:-/tmp}/sign-key-test.XXXXXX")
script=
bystander=
cleanup() {
	[ -z "$script" ] || kill -KILL "$script" 2>/dev/null || :
	[ -z "$bystander" ] || kill -KILL "$bystander" 2>/dev/null || :
	rm -rf "${private:?}"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

t=$private/work
tmp=$private/tmp
o=$private/out
bin=$private/tools
wrappers=$private/wrappers
log=$private/log
mkdir "$t" "$tmp" "$o" "$bin" "$wrappers"

"$repo/tools/fit-key.sh" new "$private/plain" "$name" --temporary >"$log" 2>&1 || fail "cannot make the key"
"$repo/tools/fit-key.sh" new "$private/other" "$name" --temporary >"$log" 2>&1 || fail "cannot make the other key"
(umask 077 && openssl rand -hex 24 >"$private/pass" && openssl rand -hex 24 >"$private/wrong-pass")
mkdir "$private/keys" "$private/mixed" "$private/small"
openssl pkey -in "$private/plain/$name.key" -aes-256-cbc -passout "file:$private/pass" -out "$private/keys/$name.key"
cp "$private/plain/$name.crt" "$private/keys/"
cp "$private/keys/$name.key" "$private/mixed/"
cp "$private/other/$name.crt" "$private/mixed/"
openssl req -x509 -newkey rsa:2048 -noenc -days 1 -subj /CN=small -keyout "$private/small/$name.key" -out "$private/small/$name.crt" 2>"$log"

cat >"$private/inspect.py" <<'END'
import os
import sys

mode, private = sys.argv[1:3]
plain = open(f"{private}/plain/opendot-test.key", "rb").read()
lines = plain.split(b"\n")
marks = [l for l in lines if len(l) == 64][4:40:6] + [b"BEGIN PRIVATE KEY", b"BEGIN RSA PRIVATE KEY"]


def files(paths):
    for top in paths:
        for where, _, names in os.walk(top):
            for n in names:
                yield os.path.join(where, n)


def holders():
    found = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            for fd in os.listdir(f"/proc/{pid}/fd"):
                if os.readlink(f"/proc/{pid}/fd/{fd}").startswith("/memfd:opendot-fit-key"):
                    found.append(pid)
        except OSError:
            pass
    return sorted(set(found))


if mode == "files":
    for path in files(sys.argv[3:]):
        if os.path.isfile(path) and any(m in open(path, "rb").read() for m in marks):
            print(path)
elif mode == "holders":
    print(*holders())
elif mode == "content":
    for pid in holders():
        for fd in os.listdir(f"/proc/{pid}/fd"):
            path = f"/proc/{pid}/fd/{fd}"
            if os.readlink(path).startswith("/memfd:opendot-fit-key"):
                print("key" if open(path, "rb").read().strip() == plain.strip() else "other")
elif mode == "shown":
    secrets = marks + [open(f"{private}/pass", "rb").read().strip()]
    for pid in sys.argv[3:]:
        for what in "cmdline", "environ":
            if any(s in open(f"/proc/{pid}/{what}", "rb").read() for s in secrets):
                print(pid, what)
elif mode == "parent":
    print(open(f"/proc/{sys.argv[3]}/stat").read().rsplit(")", 1)[1].split()[1])
elif mode == "alive":
    for pid in sys.argv[3:]:
        try:
            if open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0] not in "ZX":
                print(pid)
        except OSError:
            pass
END
inspect() {
	mode=$1
	shift
	python3 -I "$private/inspect.py" "$mode" "$private" "$@"
}
on_disk() {
	inspect files "$tmp" "$o" /dev/shm
}

head -c 100000 /dev/zero | tr '\0' 'k' >"$t/Image"
printf '/dts-v1/;\n/ {\n\tcompatible = "amazon,cannoli";\n};\n' | dtc -q -I dts -O dtb -o "$t/test.dtb" -
cat >"$t/test.its" <<'END'
/dts-v1/;
/ {
	description = "OpenDot signing key test";
	#address-cells = <1>;
	images {
		kernel-1 {
			data = /incbin/("Image");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0x40200000>;
			entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};
		fdt-1 {
			data = /incbin/("test.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			hash-1 { algo = "sha256"; };
		};
	};
	configurations {
		default = "conf-2";
		conf-1 { kernel = "kernel-1"; fdt = "fdt-1"; };
		conf-2 { kernel = "kernel-1"; fdt = "fdt-1"; };
		conf-3 { kernel = "kernel-1"; fdt = "fdt-1"; };
	};
};
END
(cd "$t" && SOURCE_DATE_EPOCH=1767225600 "$tools/mkimage" -f test.its in.itb >"$log" 2>&1) || fail "mkimage: $(cat "$log")"

ln -s "$tools/fit_check_sign" "$tools/fdt_add_pubkey" "$bin/"
mkimage() {
	cat >"$bin/mkimage" <<END
#!/bin/sh
if [ "\$1" = -V ]; then exec "$tools/mkimage" -V; fi
for fit; do :; done
$1
END
	chmod +x "$bin/mkimage"
}
real="\"$tools/mkimage\" \"\$@\" || exit 1"
mkimage "$real"
pass=$private/pass
openssl=openssl
path=$PATH
sign() {
	TMPDIR=$tmp PASS_FILE=$pass OPENSSL=$openssl PATH=$path \
		"$repo/tools/sign-fit.sh" "$bin" "$private/$1" "$name" "$t/in.itb" "$o/boot.itb" >"$log" 2>&1
}
left() {
	ls -A "$tmp" "$o"
	on_disk
	inspect holders
}
nothing="$o:

$tmp:"
refused() {
	if sign "$3"; then
		not_ok "$1" "signed"
	elif ! grep -q "$2" "$log"; then
		not_ok "$1" "$(tail -5 "$log")"
	else
		is "$1; nothing is left" "$nothing" "$(left)"
	fi
	rm -f "$o/boot.itb"
}

echo "# fit-key.sh"
fit_key="$repo/tools/fit-key.sh"
no_key() {
	what=$1
	expect=$2
	dir=$3
	shift 3
	if "$@" >"$log" 2>&1; then
		not_ok "$what" "accepted: $(cat "$log")"
	elif ! grep -q "$expect" "$log"; then
		not_ok "$what" "$(tail -5 "$log")"
	else
		is "$what; nothing is written" "" "$(find "$dir" ! -type d ! -type l)"
	fi
}
modulus=$(openssl rsa -noout -modulus -in "$private/plain/$name.key" | sed 's/^Modulus=//' | tr 'A-F' 'a-f')
is "the fingerprint is the SHA-256 of the key's modulus" "$(printf '%s' "$modulus" | sha256sum | cut -d' ' -f1)" \
	"$("$fit_key" fingerprint "$private/plain/$name.crt")"
is "only the pair is left" "$name.crt $name.key" "$(ls -A "$private/plain" | sort | tr '\n' ' ' | sed 's/ $//')"
mkdir "$private/fk" "$private/fk/none" "$private/fk/link" "$private/fk/req" "$private/fk/repo" "$private/fk/repo/tools" "$private/fk/repo/keys"
echo damaged >"$private/fk/damaged.crt"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -days 1 -subj /CN=ec -keyout "$private/fk/ec.key" -out "$private/fk/ec.crt" 2>"$log"
no_key "no fingerprint of a damaged certificate" "cannot read the certificate" "$private/fk/none" "$fit_key" fingerprint "$private/fk/damaged.crt"
no_key "no fingerprint of an EC key" "no RSA key" "$private/fk/none" "$fit_key" fingerprint "$private/fk/ec.crt"
no_key "no fingerprint of an RSA-2048 key" "no RSA-4096 key" "$private/fk/none" "$fit_key" fingerprint "$private/small/$name.crt"
openssl req -x509 -newkey rsa:4094 -noenc -days 1 -subj /CN=short -keyout "$private/fk/short.key" -out "$private/fk/short.crt" 2>"$log"
no_key "no fingerprint of an RSA-4094 key" "no RSA-4096 key" "$private/fk/none" "$fit_key" fingerprint "$private/fk/short.crt"
printf '#!/bin/sh\n[ "$1" = x509 ] || exec openssl "$@"\necho "Modulus=$MODULUS"\n' >"$wrappers/modulus"
chmod +x "$wrappers/modulus"
no_key "no fingerprint of a 407-bit modulus" "no RSA-4096 key" "$private/fk/none" \
	env OPENSSL="$wrappers/modulus" MODULUS="4$(printf '%0101d' 0 | tr 0 8)" "$fit_key" fingerprint "$private/plain/$name.crt"
no_key "no fingerprint of a 40992-bit modulus" "no RSA-4096 key" "$private/fk/none" \
	env OPENSSL="$wrappers/modulus" MODULUS="$(printf '%010248d' 0 | tr 0 8)" "$fit_key" fingerprint "$private/plain/$name.crt"
mkdir "$private/fk/no-tr"
printf '#!/bin/sh\nexit 1\n' >"$private/fk/no-tr/tr"
chmod +x "$private/fk/no-tr/tr"
no_key "no fingerprint without tr" "cannot hash the modulus" "$private/fk/none" env PATH="$private/fk/no-tr:$PATH" "$fit_key" fingerprint "$private/plain/$name.crt"
printf '#!/bin/sh\n[ "$1" != dgst ] || exit 1\nexec openssl "$@"\n' >"$wrappers/no-dgst"
chmod +x "$wrappers/no-dgst"
no_key "no fingerprint without a digest" "cannot hash the modulus" "$private/fk/none" env OPENSSL="$wrappers/no-dgst" "$fit_key" fingerprint "$private/plain/$name.crt"
no_key "no new key without its fingerprint" "cannot hash the modulus" "$private/fk/none" env OPENSSL="$wrappers/no-dgst" "$fit_key" new "$private/fk/none" "$name" --temporary
ln -s "$private/fk/none/elsewhere" "$private/fk/link/$name.key"
no_key "a key name that is a dangling link" "exists, not overwriting" "$private/fk/link" "$fit_key" new "$private/fk/link" "$name" --temporary
is "nothing is written through the link" "" "$(ls -A "$private/fk/none")"
cp "$fit_key" "$private/fk/repo/tools/"
ln -s "$private/fk/repo/keys" "$private/fk/keys"
no_key "a link into the repository" "is inside the repository" "$private/fk/repo/keys" \
	"$private/fk/repo/tools/fit-key.sh" new "$private/fk/keys" "$name" --temporary
printf '#!/bin/sh\n[ "$1" != req ] || { echo "no certificate" >&2; exit 1; }\nexec openssl "$@"\n' >"$wrappers/no-req"
chmod +x "$wrappers/no-req"
no_key "openssl makes no certificate" "no certificate" "$private/fk/req" env OPENSSL="$wrappers/no-req" "$fit_key" new "$private/fk/req" "$name" --temporary
is "no temporary directory is left" "" "$(ls -A "$private/fk/req")"
mkdir "$private/fk/bin" "$private/fk/race" "$private/fk/linked" "$private/fk/twice"
printf '#!/bin/sh\ncase $2 in\n*.crt) echo "no link" >&2; exit 1 ;;\nesac\nexec "%s" "$@"\n' "$(command -v ln)" >"$private/fk/bin/ln"
chmod +x "$private/fk/bin/ln"
no_key "the certificate cannot be put into place" "no link" "$private/fk/req" env PATH="$private/fk/bin:$PATH" "$fit_key" new "$private/fk/req" "$name" --temporary
is "no temporary directory is left after it" "" "$(ls -A "$private/fk/req")"
printf '#!/bin/sh\nexit 1\n' >"$private/fk/bin/ls"
chmod +x "$private/fk/bin/ls"
no_key "the certificate cannot be put into place and ls fails" "no link" "$private/fk/req" env PATH="$private/fk/bin:$PATH" "$fit_key" new "$private/fk/req" "$name" --temporary
rm "$private/fk/bin/ls"
printf '#!/bin/sh\n"%s" "$@" || exit 1\ncase $2 in\n*.key) kill -TERM "$PPID" ;;\nesac\n' "$(command -v ln)" >"$private/fk/bin/ln"
if PATH="$private/fk/bin:$PATH" "$fit_key" new "$private/fk/signal" "$name" --temporary >"$log" 2>&1; then
	is "a signal while the key is put into place leaves the pair" "$name.crt $name.key" "$(ls -A "$private/fk/signal" | sort | tr '\n' ' ' | sed 's/ $//')"
else
	not_ok "a signal while the key is put into place leaves the pair" "$(tail -5 "$log")"
fi
printf '#!/bin/sh\ncase $2 in\n*.crt) echo other >"$2" ;;\nesac\nexec "%s" "$@"\n' "$(command -v ln)" >"$private/fk/bin/ln"
if PATH="$private/fk/bin:$PATH" "$fit_key" new "$private/fk/race" "$name" --temporary >"$log" 2>&1; then
	not_ok "a certificate that appears in between is refused" "accepted: $(cat "$log")"
else
	is "a certificate that appears in between is refused and kept" "$name.crt other" "$(ls -A "$private/fk/race") $(cat "$private/fk/race/$name.crt")"
fi
printf '#!/bin/sh\ncase $2 in\n*.key) "%s" -s "$1" "$2" ;;\nesac\nexec "%s" "$@"\n' "$(command -v ln)" "$(command -v ln)" >"$private/fk/bin/ln"
if PATH="$private/fk/bin:$PATH" "$fit_key" new "$private/fk/linked" "$name" --temporary >"$log" 2>&1; then
	not_ok "a link to the staged key that appears in between is refused" "accepted: $(cat "$log")"
elif [ -L "$private/fk/linked/$name.key" ]; then
	is "a link to the staged key that appears in between is refused and kept" "$name.key" "$(ls -A "$private/fk/linked")"
else
	not_ok "a link to the staged key that appears in between is refused and kept" "it was removed"
fi
cat >"$wrappers/second-run" <<EOF
#!/bin/sh
if [ "\$1" = req ]; then
	OPENSSL=openssl "$fit_key" new "$private/fk/twice" "$name" --temporary >"$private/fk/second.log" 2>&1 || exit 1
	cp -p "$private/fk/twice/$name.key" "$private/fk/twice/$name.crt" "$private/fk/none/"
fi
exec openssl "\$@"
EOF
chmod +x "$wrappers/second-run"
if OPENSSL="$wrappers/second-run" "$fit_key" new "$private/fk/twice" "$name" --temporary >"$log" 2>&1; then
	not_ok "of two runs with one name only one succeeds" "both did"
else
	is "of two runs with one name only one succeeds" "modulus SHA-256 $("$fit_key" fingerprint "$private/fk/none/$name.crt")" "$(tail -1 "$private/fk/second.log")"
fi
is "the failing run leaves the other pair" "$name.crt $name.key" "$(ls -A "$private/fk/twice" | sort | tr '\n' ' ' | sed 's/ $//')"
if cmp -s "$private/fk/twice/$name.key" "$private/fk/none/$name.key" && cmp -s "$private/fk/twice/$name.crt" "$private/fk/none/$name.crt"; then
	ok "and does not change it"
else
	not_ok "and does not change it"
fi
rm -r "$private/fk"

echo "# the checks of this test see a key"
cp "$private/plain/$name.key" "$tmp/copy"
is "a key in a file is found" "$tmp/copy" "$(on_disk)"
rm "$tmp/copy"

echo "# signing"
if sign keys; then
	ok "an encrypted key signs"
else
	not_ok "an encrypted key signs" "$(tail -5 "$log")"
fi
is "only the output is left" "$o:
boot.itb

$tmp:" "$(left)"
cp "$t/in.itb" "$t/direct.itb"
for c in conf-1 conf-2 conf-3; do
	fdtput -c "$t/direct.itb" "/configurations/$c/signature-1"
	fdtput -t s "$t/direct.itb" "/configurations/$c/signature-1" algo sha256,rsa4096
	fdtput -t s "$t/direct.itb" "/configurations/$c/signature-1" key-name-hint "$name"
	fdtput -t s "$t/direct.itb" "/configurations/$c/signature-1" sign-images kernel fdt
done
SOURCE_DATE_EPOCH=1767225600 "$tools/mkimage" -F -k "$private/plain" "$t/direct.itb" >"$log" 2>&1 || fail "mkimage -k: $(cat "$log")"
cmp -s "$t/direct.itb" "$o/boot.itb" && ok "the bytes are those of mkimage -k with the key in a file" ||
	not_ok "the bytes are those of mkimage -k with the key in a file"
rm "$o/boot.itb"

echo "# refusals"
pass=$private/wrong-pass
refused "a wrong passphrase" "could not be decrypted" keys
pass=$private/pass
refused "a certificate of another key" "do not match" mixed
refused "an RSA-2048 key" "not an RSA-4096 key" small
mkimage 'echo broken; exit 1'
refused "mkimage fails" "could not sign" keys
mkimage 'kill -KILL $$'
refused "mkimage is killed" "could not sign" keys
mkimage 'kill -KILL $PPID; exec sleep 5'
refused "the helper that holds the key is killed" "" keys

echo "# no anonymous file: refused before the key is read"
cat >"$wrappers/openssl" <<END
#!/bin/sh
echo called >>"$private/openssl.log"
exec openssl "\$@"
END
chmod +x "$wrappers/openssl"
python=$(command -v python3)
platform() {
	cat >"$wrappers/python3" <<END
#!$python -I
import os, resource, runpy, sys
if sys.argv[2].endswith("/sign-with-key.py"):
    def denied(*a):
        raise OSError(38, "Function not implemented")
    $1
    sys.argv = sys.argv[2:]
    runpy.run_path(sys.argv[0], run_name="__main__")
else:
    os.execv("$python", ["python3"] + sys.argv[1:])
END
	chmod +x "$wrappers/python3"
	: >"$private/openssl.log"
	mkimage "$real"
	openssl=$wrappers/openssl
	path=$wrappers:$PATH
	refused "$2" "$3" keys
	is "$2: the key was not read" "" "$(cat "$private/openssl.log")"
	openssl=openssl
	path=$PATH
}
platform 'os.memfd_create = denied' "a kernel without memfd_create" "no anonymous file in memory"
platform 'del os.memfd_create' "a Python without memfd_create" "no anonymous file in memory"
platform 'os.readlink = denied' "no /proc" "no anonymous file in memory"
platform 'sys.platform = "darwin"' "another system than Linux" "darwin has no anonymous files"
platform 'import io, builtins; builtins.open = lambda *a, **k: io.StringIO("@/run/cores")' "core dumps to a socket" "to a socket"
platform 'import io, builtins; builtins.open = lambda *a, **k: io.StringIO("|/x"); resource.setrlimit(4, (0, 0))' \
	"core dumps to a program, and a hard limit of 0" "hard limit is 0"

echo "# SIGKILL"
mkfifo "$private/never"
stop="echo \$\$ \$PPID >\"$private/stopped.new\"; mv \"$private/stopped.new\" \"$private/stopped\"; read -r x <\"$private/never\""
cat >"$wrappers/stop-openssl" <<END
#!/bin/sh
openssl "\$@" || exit 1
$stop
END
chmod +x "$wrappers/stop-openssl"
gone() {
	n=0
	while [ -n "$(inspect alive "$@")" ] && [ $n -lt 100 ]; do
		sleep 0.1
		n=$((n + 1))
	done
	inspect alive "$@"
}
killed() {
	what=$1
	victim=$2
	rm -f "$private/stopped" "$private/bystander"
	TMPDIR=$tmp PASS_FILE=$pass OPENSSL=$openssl \
		"$repo/tools/sign-fit.sh" "$bin" "$private/keys" "$name" "$t/in.itb" "$o/boot.itb" >"$log" 2>&1 &
	script=$!
	n=0
	while [ ! -e "$private/stopped" ] && [ $n -lt 300 ]; do
		sleep 0.1
		n=$((n + 1))
	done
	[ -e "$private/stopped" ] || fail "$what: the script did not get there: $(cat "$log")"
	read -r child helper <"$private/stopped"
	is "$what: the script is the parent of the helper" "$script" "$(inspect parent "$helper")"
	case $(inspect holders) in
	"$helper" | "$helper $child" | "$child $helper") ok "$what: only the helper, and openssl while it writes, hold the key" ;;
	*) not_ok "$what: only the helper, and openssl while it writes, hold the key" "$(inspect holders)" ;;
	esac
	is "$what: the memory holds the key" key "$(inspect content | sort -u)"
	is "$what: no file holds it" "" "$(on_disk)"
	is "$what: no argument and no environment holds it or the passphrase" "" "$(inspect shown "$script" "$helper" "$child")"
	is "$what: the core limits are 1" "1 1 1 1 " \
		"$(sed -n 's/^Max core file size *\([a-z0-9]*\) *\([a-z0-9]*\).*/\1 \2/p' "/proc/$helper/limits" "/proc/$child/limits" | tr '\n' ' ')"
	[ ! -e "$private/bystander" ] || bystander=$(cat "$private/bystander")
	eval "kill -KILL \$$victim"
	wait "$script" 2>/dev/null && status=0 || status=$?
	is "$what: the processes have ended" "" "$(gone "$script" "$helper" "$child")"
	[ "$status" != 0 ] && ok "$what: the exit status is not 0" || not_ok "$what: the exit status is not 0"
	if [ -n "$bystander" ]; then
		is "$what: a process that mkimage left behind still runs" "$bystander" "$(inspect alive "$bystander")"
	fi
	is "$what: no process holds the key" "" "$(inspect holders)"
	is "$what: no file holds the key" "" "$(on_disk)"
	is "$what: there is no output" "" "$(ls -A "$o")"
	if [ "$victim" = script ]; then
		is "$what: what is left in TMPDIR" "./fit.itb ./keys/$name.crt " \
			"$(cd "$tmp"/sign-fit.* && find . -type f ! -name mkimage.log | sort | tr '\n' ' ')"
	else
		is "$what: nothing is left in TMPDIR" "" "$(ls -A "$tmp")"
	fi
	[ -z "$bystander" ] || kill -KILL "$bystander"
	script=
	bystander=
	rm -rf "${tmp:?}"/sign-fit.*
}
for victim in script helper child; do
	openssl=$wrappers/stop-openssl
	killed "SIGKILL to the $victim after decryption" $victim
	openssl=openssl
	mkimage "$stop"
	killed "SIGKILL to the $victim before mkimage signs" $victim
	mkimage "$real; $stop"
	killed "SIGKILL to the $victim after mkimage signed" $victim
done
mkimage "sleep 60 & echo \$! >\"$private/bystander\"; $stop"
killed "SIGKILL to the script with a process that mkimage started" script

echo "$passed passed, $failed failed"
[ "$failed" -eq 0 ]
