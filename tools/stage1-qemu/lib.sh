KERNEL_VERSION=6.12.120
EXPECTED_SCENARIOS=10
EXIT_PARTIAL=3

SANDBOX="--rm --pull=never --network=none --read-only --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=512 --user=0:0 --env=HOME=/tmp"

die() {
	echo "stage1-qemu: $*" >&2
	exit 1
}

lower_priority() {
	[ -z "${STAGE1_QEMU_NICED:-}" ] || return 0
	STAGE1_QEMU_NICED=1
	export STAGE1_QEMU_NICED
	exec nice -n 19 sh "$0" "$@"
}

abs_dir() {
	[ -d "$1" ] || die "not a directory: $1"
	(cd "$1" && pwd -P)
}

abs_file() {
	[ -f "$1" ] || die "not a file: $1"
	printf '%s/%s\n' "$(cd "$(dirname "$1")" && pwd -P)" "$(basename "$1")"
}

require_option() {
	[ -n "$2" ] || die "missing option $1"
}

require_rootless_docker() {
	command -v docker > /dev/null || die "docker is required"
	security_options=$(docker info --format '{{.SecurityOptions}}' 2> /dev/null) || die "rootless docker is required"
	case $security_options in
	"["*"]") ;;
	*) die "rootless docker is required" ;;
	esac
	security_options=${security_options#"["}
	security_options=${security_options%"]"}
	case " $security_options " in
	*" name=rootless "*) ;;
	*) die "rootless docker is required" ;;
	esac
}

require_image() {
	docker image inspect "$1" > /dev/null 2>&1 || die "image $1 is not present locally (pulling is disabled)"
}

image_id() {
	docker image inspect --format '{{.Id}}' "$1"
}

require_positive_int() {
	case $2 in
	'' | *[!0-9]* | 0*) die "$1 must be a positive whole number without leading zeros, got '$2'" ;;
	esac
	[ "${#2}" -le 9 ] || die "$1 is too large: $2"
}

require_bind_safe() {
	case $2 in
	/*) ;;
	*) die "$1 must be an absolute path, got '$2'" ;;
	esac
	case $2 in
	*[!A-Za-z0-9_./+=@%-]*) die "$1 uses a character that cannot be bind-mounted safely (allowed: letters, digits and _ . / + = @ % -): $2" ;;
	esac
}

new_dir_path() {
	parent=$(cd "$(dirname "$1")" 2> /dev/null && pwd -P) || die "parent of $1 does not exist"
	target=$parent/$(basename "$1")
	[ ! -e "$target" ] && [ ! -L "$target" ] || die "$target already exists; give a path that does not exist yet"
	require_bind_safe --out "$target"
	echo "$target"
}

make_private_dir() {
	(umask 077 && mkdir "$1") || die "cannot create $1"
}

require_free_space() {
	free_kb=$(df -Pk "$1" | awk 'NR == 2 { print $4 }')
	[ "$free_kb" -ge $(($2 * 1024)) ] || die "less than $2 MB free where $1 lives"
}

check_cap() {
	used_kb=$(du -sk "$1" | cut -f1)
	[ "$used_kb" -le $(($2 * 1024)) ] || die "$1 uses $((used_kb / 1024)) MB, over the $2 MB cap"
}

harness_recheck_passed() {
	[ "$(awk 'END { print NR }' "$1")" -eq 1 ] || return 1
	grep -Eq '^PASS harness: [1-9][0-9]* files match the hashes recorded when the inputs were verified$' "$1"
}
