#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
INIT=$ROOT/buildroot/board/cannoli/S45opendot-ota
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-ota-init-test.XXXXXX")
failures=0
checks=0

cleanup() {
	for file in "$WORK"/fake/*.pid; do
		[ ! -f "$file" ] || kill "$(cat "$file")" 2> /dev/null
	done
	rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

PREFIX=AAAAC3NzaC1lZDI1NTE5AAAAI
A=$(printf 'A%.0s' $(seq 43))
B=$(printf 'B%.0s' $(seq 43))
HEX1=$(printf '1%.0s' $(seq 64))
HEX2=$(printf 'a%.0s' $(seq 64))
install_line() {
	echo "restrict,command=\"/usr/bin/opendot-ubi-install --receive\" ssh-ed25519 $PREFIX$A"
}
control_line() {
	echo "restrict,command=\"/usr/bin/opendot-ota-control --stdio\" ssh-ed25519 $PREFIX$B"
}
OTHER="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOTHEROTHEROTHEROTHEROTHEROTHEROTHEROTHERO laptop"

mkdir -p "$WORK/bin" "$WORK/fake"
cat > "$WORK/bin/mount" <<'STUB'
#!/bin/sh
echo "mount $*" >> "$FAKE/calls"
[ ! -e "$FAKE/mount-fails" ] || exit 1
for last; do :; done
[ ! -d "$FAKE/data" ] || cp -R "$FAKE/data/." "$last/"
touch "$last/.mounted"
STUB
cat > "$WORK/bin/umount" <<'STUB'
#!/bin/sh
echo "umount $*" >> "$FAKE/calls"
[ ! -e "$FAKE/umount-fails" ] || exit 1
rm -rf "$1"/* "$1"/.mounted
STUB
cat > "$WORK/bin/start-stop-daemon" <<'STUB'
#!/bin/sh
echo "ssd $*" >> "$FAKE/calls"
case $1 in
-S)
	pidfile=
	prev=
	for a; do
		[ "$prev" != -p ] || pidfile=$a
		prev=$a
	done
	echo $$ > "$pidfile"
	cp "$pidfile" "$FAKE/daemon.pid"
	echo "started $*"
	exec sleep 60
	;;
-K)
	pidfile=
	prev=
	for a; do
		[ "$prev" != -p ] || pidfile=$a
		prev=$a
	done
	kill "$(cat "$pidfile")" 2> /dev/null
	;;
esac
STUB
cat > "$WORK/bin/logger" <<'STUB'
#!/bin/sh
cat >> "$FAKE/log"
STUB
chmod 755 "$WORK/bin"/*
export FAKE="$WORK/fake" OPENDOT_OTA_ROOT="$WORK/root"
PATH=$WORK/bin:$PATH
sed "s#^export PATH=.*#export PATH=$WORK/bin:$PATH#" "$INIT" > "$WORK/init"
INIT=$WORK/init

seed() {
	head -c 32 /dev/zero | tr '\0' 'x'
}

populate() {
	rm -rf "$FAKE/data"
	mkdir -p "$FAKE/data/opendot/ota"
	d=$FAKE/data/opendot/ota
	seed > "$d/device.seed"
	echo "$HEX1" > "$d/approver.pub"
	echo "$HEX2" > "$d/controller.pub"
	echo "ssh-ed25519 $PREFIX$A" > "$d/install.pub"
	echo "ssh-ed25519 $PREFIX$B" > "$d/control.pub"
}

fresh() {
	for f in "$FAKE"/*.pid; do
		[ ! -f "$f" ] || kill "$(cat "$f")" 2> /dev/null
	done
	rm -rf "${WORK:?}/root" "$FAKE/calls" "$FAKE/log" "$FAKE/mount-fails" "$FAKE/umount-fails" "$FAKE/daemon.pid"
	mkdir -p "$WORK/root/run" "$WORK/root/etc" "$WORK/root/dev" "$WORK/root/root/.ssh"
	: > "$WORK/root/dev/kmsg"
	echo "$OTHER" > "$WORK/root/root/.ssh/authorized_keys"
	populate
}

service() {
	"$SHELL_UNDER_TEST" "$INIT" "$@" > "$WORK/out" 2>&1
	last=$?
	return "$last"
}

keys=$WORK/root/root/.ssh/authorized_keys
etc=$WORK/root/etc/opendot
nothing_installed() {
	[ ! -e "$etc/ota.seed" ] && [ ! -e "$etc/approver.pub" ] && [ ! -e "$etc/controller.pub" ] && [ "$(cat "$keys")" = "$OTHER" ]
}
unmounted() {
	[ "$(grep -c '^mount ' "$FAKE/calls")" = "$(grep -c '^umount ' "$FAKE/calls")" ] && [ ! -e "$WORK/root/run/opendot-ota-data/.mounted" ]
}

fresh
service start
check '[ "$last" = 0 ]' "enrolled start succeeds"
check '[ "$(cat "$keys")" = "$OTHER
$(install_line)
$(control_line)" ]' "exactly the two forced-command lines are appended, the other line is kept"
check '[ "$(stat -c %a "$etc/ota.seed")" = 600 ] && [ "$(wc -c < "$etc/ota.seed")" = 32 ] && [ "$(cat "$etc/approver.pub")" = "$HEX1" ] && [ "$(cat "$etc/controller.pub")" = "$HEX2" ]' "seed and public keys are in place with their modes"
check 'grep -q "^mount -t ubifs -o ro,nosuid,nodev,noexec ubi0:userdata " "$FAKE/calls" && unmounted' "userdata is mounted read-only with nosuid,nodev,noexec and unmounted"
check 'grep -q "^ssd -S .*-p $WORK/root/run/opendot-ota-control.pid .*-x /usr/bin/opendot-ota-control -- --serve" "$FAKE/calls"' "the daemon is started with a pidfile"
check '! grep -q "$A$B\|^[0-9a-f]\{64\}$\|xxxxxxxx" "$FAKE/log"' "no key material is logged"
check '[ "$(stat -c %a "$keys")" = 600 ]' "authorized_keys keeps mode 0600"
service start
check '[ "$last" = 0 ] && [ "$(grep -c "ota-control --stdio" "$keys")" = 1 ] && [ "$(grep -c "ubi-install --receive" "$keys")" = 1 ] && [ "$(wc -l < "$keys")" = 3 ]' "a repeated start does not duplicate lines"
check '[ "$(grep -c "^ssd -S" "$FAKE/calls")" = 1 ]' "a repeated start does not start a second daemon"
service stop
check '[ ! -e "$WORK/root/run/opendot-ota-control.pid" ] && [ "$(cat "$keys" | wc -l)" = 3 ]' "stop ends the daemon and leaves the keys"
service stop
check '[ "$last" = 0 ]' "a second stop succeeds"

fresh
rm -rf "$FAKE/data/opendot"
service start
check '[ "$last" = 0 ] && grep -q "not enrolled" "$WORK/out" && nothing_installed && unmounted && ! grep -q "^ssd -S" "$FAKE/calls"' "no opendot directory: not enrolled, exit 0, nothing installed"
fresh
rm -rf "$FAKE/data/opendot/ota"
service start
check '[ "$last" = 0 ] && grep -q "not enrolled" "$WORK/out" && nothing_installed && unmounted' "no opendot/ota directory: not enrolled, exit 0"

break_file() {
	fresh
	eval "$2"
	service start
		check '[ "$last" = 1 ] && grep -q "refusing: .*'"$1"'" "$WORK/out" && nothing_installed && unmounted && ! grep -q "^ssd -S" "$FAKE/calls"' "$3"
}
d=$FAKE/data/opendot/ota
break_file device.seed 'head -c 31 /dev/zero > "$d/device.seed"' "a short device.seed installs nothing and exits 1"
break_file device.seed 'head -c 33 /dev/zero > "$d/device.seed"' "a long device.seed is refused"
break_file device.seed 'rm "$d/device.seed"' "a missing device.seed is refused"
break_file approver.pub 'echo "$HEX1" | tr a-f A-F | tr 1 B > "$d/approver.pub"' "an upper-case approver.pub is refused"
break_file approver.pub 'printf "%s" "$HEX1" > "$d/approver.pub"' "an approver.pub without newline is refused"
break_file approver.pub 'echo "${HEX1}00" > "$d/approver.pub"' "a long approver.pub is refused"
break_file controller.pub 'echo "zz${HEX2%??}" > "$d/controller.pub"' "a non-hex controller.pub is refused"
break_file install.pub 'echo "ssh-rsa $PREFIX$A" > "$d/install.pub"' "install.pub of another type is refused"
break_file install.pub 'echo "ssh-ed25519 $PREFIX$A comment" > "$d/install.pub"' "install.pub with a comment is refused"
break_file install.pub 'printf "ssh-ed25519 %s" "$PREFIX$A" > "$d/install.pub"' "install.pub without newline is refused"
break_file control.pub 'echo "ssh-ed25519 ${PREFIX}${A}A" > "$d/control.pub"' "a too long control.pub is refused"
break_file control.pub 'printf "ssh-ed25519 %s\nssh-ed25519 %s\n" "$PREFIX$B" "$PREFIX$B" > "$d/control.pub"' "a control.pub of two lines is refused"
break_file "the same key" 'cp "$d/install.pub" "$d/control.pub"' "install.pub equal to control.pub is refused"
break_file "symlink-target\|not a regular file" 'rm "$d/device.seed"; echo "$(seed)" > "$FAKE/data/elsewhere"; ln -s ../../elsewhere "$d/device.seed"' "a symlinked device.seed is refused"
break_file "unexpected entry extra" 'echo x > "$d/extra"' "an unexpected file in opendot/ota is refused"
break_file "plain directory" 'rm -rf "$FAKE/data/opendot"; mkdir "$FAKE/data/real"; ln -s real "$FAKE/data/opendot"' "a symlinked opendot directory is refused"
break_file "plain directory" 'mv "$d" "$FAKE/data/opendot/real"; ln -s real "$d"' "a symlinked opendot/ota directory is refused"

fresh
echo "ssh-ed25519 $PREFIX$B backdoor" >> "$keys"
service start
check '[ "$last" = 1 ] && grep -q "control key is already in authorized_keys without its forced command" "$WORK/out" && [ ! -e "$etc/ota.seed" ] && unmounted && ! grep -q "^ssd -S" "$FAKE/calls"' "the control key already in an unrestricted line is refused"
fresh
echo "ssh-ed25519 $PREFIX$A" >> "$keys"
service start
check '[ "$last" = 1 ] && grep -q "install key is already" "$WORK/out" && [ ! -e "$etc/approver.pub" ]' "the install key already in an unrestricted line is refused"
fresh
echo "restrict,command=\"/usr/bin/opendot-ota-control --stdio\" ssh-ed25519 $PREFIX$A" >> "$keys"
service start
check '[ "$last" = 1 ] && [ ! -e "$etc/ota.seed" ]' "the install key under the control command is refused"
fresh
printf '%s' "$OTHER" > "$keys"
service start
check '[ "$(head -n 1 "$keys")" = "$OTHER" ] && [ "$(wc -l < "$keys")" = 3 ]' "a key file without a final newline gets its lines on their own"

fresh
: > "$FAKE/mount-fails"
service start
check '[ "$last" = 1 ] && grep -q "userdata did not mount" "$WORK/out" && nothing_installed && ! grep -q "^ssd -S" "$FAKE/calls" && [ ! -d "$WORK/root/run/opendot-ota-stage" ]' "a mount failure exits 1 and installs nothing"
fresh
: > "$FAKE/umount-fails"
service start
check '[ "$last" = 1 ] && nothing_installed' "an unmount failure installs nothing"
fresh
rm -rf "$WORK/root/root"
service start
check '[ "$(wc -l < "$keys")" = 2 ] && [ "$(stat -c %a "$keys")" = 600 ]' "a missing authorized_keys is created with only the two lines"

echo "$checks checks, $failures failures"
[ "$failures" = 0 ]
