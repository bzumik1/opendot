#!/bin/sh
set -eu

SSH=${OPENDOT_SSH:-ssh -o BatchMode=yes -o ConnectTimeout=10 -o LogLevel=ERROR}

usage() {
	echo "usage: $0 check NAME | install NAME root@ECHO [DATA_DIR] | install-ram NAME root@ECHO" >&2
	exit 2
}

die() {
	echo "opendot-device-name: $*" >&2
	exit 1
}

valid_name() {
	[ "${#1}" -ge 1 ] && [ "${#1}" -le 31 ] || return 1
	printf '%s\n' "$1" | grep -Eq '^[a-z0-9]([a-z0-9-]*[a-z0-9])?$'
}

check_name() {
	valid_name "$1" || die "invalid name '$1': use 1 to 31 lowercase letters, digits and hyphens, not starting or ending with a hyphen"
}

check() {
	[ $# -eq 1 ] || usage
	check_name "$1"
	printf '%s\n' "$1"
}

install() {
	[ $# -eq 2 ] || [ $# -eq 3 ] || usage
	name=$1
	host=$2
	data=${3:-/data}
	check_name "$name"
	case "$host" in -* | "") die "invalid host $host" ;; esac
	printf '%s\n' "$data" | grep -Eq '^/[A-Za-z0-9._/-]*$' || die "invalid data directory $data"
	case "$data" in *..*) die "invalid data directory $data" ;; esac
	remote="set -e; umask 077; d='$data/opendot'
[ -d '$data' ] && [ ! -L '$data' ] || { echo '$data is not a directory' >&2; exit 3; }
[ ! -L \"\$d\" ] || { echo \"\$d is a symbolic link\" >&2; exit 3; }
mkdir -p \"\$d\"
chmod 700 \"\$d\"
rm -f \"\$d/name.new\"
cat > \"\$d/name.new\"
chmod 600 \"\$d/name.new\"
mv -f \"\$d/name.new\" \"\$d/name\"
sync
echo \"installed \$d/name\""
	printf '%s\n' "$name" | $SSH "$host" "$remote"
}

install_ram() {
	[ $# -eq 2 ] || usage
	name=$1
	host=$2
	check_name "$name"
	case "$host" in -* | "") die "invalid host $host" ;; esac
	remote="set -e; umask 022; d=/etc/opendot
awk '\$2 == \"/\" && \$3 == \"overlay\" && \$4 ~ /upperdir=\\/mnt\\/overlay\\/upper/ { found = 1 } END { exit !found }' /proc/mounts || { echo 'the root file system is not the OpenDot overlay in RAM; name not installed' >&2; exit 3; }
! awk '\$2 == \"/etc\" || \$2 == \"/etc/opendot\" { found = 1 } END { exit !found }' /proc/mounts || { echo '/etc is a separate mount; name not installed' >&2; exit 3; }
[ -x /etc/init.d/S60opendot-agent ] || { echo 'no OpenDot agent service; name not installed' >&2; exit 3; }
[ ! -L \"\$d\" ] || { echo \"\$d is a symbolic link\" >&2; exit 3; }
mkdir -p \"\$d\"
rm -f \"\$d/name.new\"
cat > \"\$d/name.new\"
chmod 644 \"\$d/name.new\"
mv -f \"\$d/name.new\" \"\$d/name\"
s=/etc/init.d/S60opendot-agent
echo \"stored \$d/name in RAM until the next start of the Echo\"
\$s restart || { echo \"NOT ACTIVATED: the name is stored, but the agent service did not restart. An agent that still runs keeps its old name. Run '\$s restart'\" >&2; exit 4; }
echo \"activated: the agent reads \$d/name at its start\""
	printf '%s\n' "$name" | $SSH "$host" "$remote"
}

command=${1:-}
[ $# -gt 0 ] && shift
case "$command" in
check) check "$@" ;;
install) install "$@" ;;
install-ram) install_ram "$@" ;;
*) usage ;;
esac
