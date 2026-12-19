#!/bin/sh
set -eu

SSH=${OPENDOT_SSH:-ssh -o BatchMode=yes -o ConnectTimeout=10 -o LogLevel=ERROR}
ZERO_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=

usage() {
	echo "usage: $0 new MAC FILE | show FILE | install FILE root@ECHO [DATA_DIR] | install-ram FILE root@ECHO" >&2
	exit 2
}

die() {
	echo "opendot-api-key: $*" >&2
	exit 1
}

valid_mac() {
	printf '%s\n' "$1" | grep -Eq '^[0-9A-F]{2}(:[0-9A-F]{2}){5}$' || return 1
	case "$1" in
	00:00:00:00:00:00 | FF:FF:FF:FF:FF:FF | ?[13579BDF]:*) return 1 ;;
	esac
}

in_work_tree() {
	repository=$(cd "$(dirname "$0")/.." && pwd -P)
	case "$(cd "$1" && pwd -P)/" in
	"$repository"/*) return 0 ;;
	esac
	command -v git > /dev/null 2>&1 && git -C "$1" rev-parse --is-inside-work-tree > /dev/null 2>&1
}

read_key_file() {
	[ -f "$1" ] && [ ! -L "$1" ] || die "$1 is not a regular file"
	[ -n "$(find "$1" -prune -perm 600)" ] || die "$1 must have mode 600"
	[ "$(wc -l < "$1" | tr -d ' ')" = 1 ] || die "$1 must hold one line"
	read -r mac key < "$1"
	valid_mac "$mac" || die "$1 names no valid MAC address"
	printf '%s\n' "$key" | grep -Eq '^[A-Za-z0-9+/]{43}=$' || die "$1 holds no 32-byte base64 key"
	[ "$key" != "$ZERO_KEY" ] || die "$1 holds the all-zero key"
}

new() {
	[ $# -eq 2 ] || usage
	mac=$(printf '%s' "$1" | tr 'a-f' 'A-F')
	file=$2
	valid_mac "$mac" || die "invalid MAC address $1: use AA:BB:CC:DD:EE:FF, a unicast address"
	[ ! -e "$file" ] && [ ! -L "$file" ] || die "$file exists; remove it first to replace the key"
	dir=$(dirname "$file")
	[ -d "$dir" ] || die "$dir is not a directory"
	in_work_tree "$dir" && die "$dir is inside a git work tree; keep keys outside every repository"
	umask 077
	tmp=$(mktemp "$dir/.opendot-api-key.XXXXXX")
	trap 'rm -f "$tmp"' EXIT
	key=$(head -c 32 /dev/urandom | base64 | tr -d '\n')
	printf '%s\n' "$key" | grep -Eq '^[A-Za-z0-9+/]{43}=$' || die "could not generate a key"
	[ "$key" != "$ZERO_KEY" ] || die "could not generate a key"
	printf '%s %s\n' "$mac" "$key" > "$tmp"
	chmod 600 "$tmp"
	ln "$tmp" "$file" || die "could not create $file"
	echo "opendot-api-key: wrote a new key for $mac to $file; show it with: $0 show $file"
}

show() {
	[ $# -eq 1 ] || usage
	read_key_file "$1"
	printf '%s\n' "$key"
}

install() {
	[ $# -eq 2 ] || [ $# -eq 3 ] || usage
	file=$1
	host=$2
	data=${3:-/data}
	read_key_file "$file"
	case "$host" in -* | "") die "invalid host $host" ;; esac
	printf '%s\n' "$data" | grep -Eq '^/[A-Za-z0-9._/-]*$' || die "invalid data directory $data"
	case "$data" in *..*) die "invalid data directory $data" ;; esac
	lower=$(printf '%s' "$mac" | tr 'A-F' 'a-f')
	remote="set -e; umask 077; d='$data/opendot'
a=\$(tr 'A-F' 'a-f' < /sys/class/net/wlan0/address)
[ \"\$a\" = '$lower' ] || { echo 'wlan0 has another address; key not installed' >&2; exit 3; }
[ -d '$data' ] && [ ! -L '$data' ] || { echo '$data is not a directory' >&2; exit 3; }
[ ! -L \"\$d\" ] || { echo \"\$d is a symbolic link\" >&2; exit 3; }
mkdir -p \"\$d\"
chmod 700 \"\$d\"
rm -f \"\$d/api.key.new\"
cat > \"\$d/api.key.new\"
chmod 600 \"\$d/api.key.new\"
mv -f \"\$d/api.key.new\" \"\$d/api.key\"
sync
echo \"installed \$d/api.key\""
	$SSH "$host" "$remote" < "$file"
}

install_ram() {
	[ $# -eq 2 ] || usage
	file=$1
	host=$2
	read_key_file "$file"
	case "$host" in -* | "") die "invalid host $host" ;; esac
	lower=$(printf '%s' "$mac" | tr 'A-F' 'a-f')
	remote="set -e; umask 077; d=/etc/opendot
a=\$(tr 'A-F' 'a-f' < /sys/class/net/wlan0/address)
[ \"\$a\" = '$lower' ] || { echo 'wlan0 has another address; key not installed' >&2; exit 3; }
awk '\$2 == \"/\" && \$3 == \"overlay\" && \$4 ~ /upperdir=\\/mnt\\/overlay\\/upper/ { found = 1 } END { exit !found }' /proc/mounts || { echo 'the root file system is not the OpenDot overlay in RAM; key not installed' >&2; exit 3; }
! awk '\$2 == \"/etc\" || \$2 == \"/etc/opendot\" { found = 1 } END { exit !found }' /proc/mounts || { echo '/etc is a separate mount; key not installed' >&2; exit 3; }
[ -x /etc/init.d/S60opendot-agent ] || { echo 'no OpenDot agent service; key not installed' >&2; exit 3; }
[ ! -L \"\$d\" ] || { echo \"\$d is a symbolic link\" >&2; exit 3; }
mkdir -p \"\$d\"
rm -f \"\$d/api.key.new\"
cat > \"\$d/api.key.new\"
chmod 600 \"\$d/api.key.new\"
mv -f \"\$d/api.key.new\" \"\$d/api.key\"
s=/etc/init.d/S60opendot-agent
echo \"stored \$d/api.key in RAM until the next start of the Echo\"
\$s restart || { echo \"NOT ACTIVATED: the key is stored, but the agent service did not restart. An agent that still runs keeps its old key, or none. Run '\$s restart' and then '\$s check encrypted'\" >&2; exit 4; }
\$s check encrypted || { echo \"NOT ACTIVATED: the key is stored and the service restarted, but no agent serves with the key. The supervisor keeps trying; see /var/log/messages, then run '\$s check encrypted'\" >&2; exit 5; }
echo \"activated: the agent serves with \$d/api.key\""
	$SSH "$host" "$remote" < "$file"
}

command=${1:-}
[ $# -gt 0 ] && shift
case "$command" in
new) new "$@" ;;
show) show "$@" ;;
install) install "$@" ;;
install-ram) install_ram "$@" ;;
*) usage ;;
esac
