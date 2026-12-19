#!/bin/sh
set -eu

usage() {
	echo "usage: $0 fetch DIR" >&2
	echo "       $0 verify DIR" >&2
	echo "The inputs of tools/test-linux-fit-signatures.sh, as tools/linux-fit-inputs.txt pins them." >&2
	echo "fetch makes DIR, outside the repository, with gh and git; it needs the network and the CI artifacts." >&2
	echo "verify checks DIR and needs neither." >&2
	exit 2
}

GH_REPO=bzumik1/opendot

fail() {
	echo "linux-fit-inputs: $*" >&2
	exit 1
}

[ $# -eq 2 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
manifest=$repo/tools/linux-fit-inputs.txt
[ -s "$manifest" ] || fail "$manifest is missing"

pins() {
	while read -r kind a b c d; do
		case $kind in
		artifact) echo "$d  zip/$a.zip" ;;
		member) echo "$c  $a/$b" ;;
		packaging) echo "$c  packaging/$b" ;;
		*) fail "unknown line '$kind' in $manifest" ;;
		esac
	done <"$manifest"
}

verify() {
	sums=$(pins)
	(cd "$1" && printf '%s\n' "$sums" | sha256sum -c --strict --quiet -) || fail "$1 does not hold the pinned inputs"
}

case $1 in
verify)
	[ -d "$2" ] || fail "$2 is not a directory"
	verify "$2"
	echo "verified $(pins | wc -l | tr -d ' ') pinned files in $2"
	exit 0
	;;
fetch) ;;
*) usage ;;
esac

dest=$2
[ ! -e "$dest" ] && [ ! -L "$dest" ] || fail "$dest exists; use verify"
umask 077
mkdir -p "$(dirname "$dest")"
parent=$(cd "$(dirname "$dest")" && pwd -P)
dest=$parent/$(basename "$dest")
case $dest/ in
"$(cd "$repo" && pwd -P)"/*) fail "$dest is inside the repository" ;;
esac

stage=
trap '[ -z "$stage" ] || rm -rf "${stage:?}"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
stage=$(mktemp -d "$parent/.linux-fit-inputs.XXXXXX")
mkdir "$stage/zip"

{
	echo "Inputs of tools/test-linux-fit-signatures.sh, fetched $(date -u +%Y-%m-%dT%H:%M:%SZ) from github.com/$GH_REPO"
	echo "Public CI outputs and repository files only; no keys."
} >"$stage/PROVENANCE"
while read -r kind a b c d; do
	case $kind in
	artifact)
		gh api "repos/$GH_REPO/actions/artifacts/$c" --jq \
			'"artifact \(.id) \(.name) run \(.workflow_run.id) head \(.workflow_run.head_sha) branch \(.workflow_run.head_branch) created \(.created_at) expires \(.expires_at) digest \(.digest)"' \
			>"$stage/line" </dev/null || fail "no artifact $c"
		grep -q " run $b head .* digest sha256:$d\$" "$stage/line" || fail "artifact $c is not the pinned one: $(cat "$stage/line")"
		echo "$a: $(cat "$stage/line")" >>"$stage/PROVENANCE"
		gh api "repos/$GH_REPO/actions/artifacts/$c/zip" >"$stage/zip/$a.zip" </dev/null || fail "cannot download artifact $c"
		[ "$(sha256sum <"$stage/zip/$a.zip" | cut -d' ' -f1)" = "$d" ] || fail "artifact $c does not have the pinned digest"
		;;
	member)
		mkdir -p "$stage/$a"
		python3 -I -c '
import sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as z, open(sys.argv[3], "wb") as f:
    f.write(z.read(sys.argv[2]))
' "$stage/zip/$a.zip" "$b" "$stage/$a/$b"
		;;
	packaging)
		mkdir -p "$stage/packaging/$(dirname "$b")"
		git -C "$repo" show "$a:$b" >"$stage/packaging/$b" || fail "no $b at $a; git fetch origin $a"
		echo "packaging/$b: git $a" >>"$stage/PROVENANCE"
		;;
	esac
done <"$manifest"
rm -f "$stage/line"
verify "$stage"
cp "$manifest" "$stage/MANIFEST"
(cd "$stage" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum) >"$stage/SHA256SUMS.new"
sed -i '/SHA256SUMS.new$/d' "$stage/SHA256SUMS.new"
mv "$stage/SHA256SUMS.new" "$stage/SHA256SUMS"
mv -nT "$stage" "$dest"
[ ! -e "$stage" ] || fail "$dest appeared meanwhile; nothing is overwritten"
stage=
chmod -R a-w,go= "$dest"
echo "fetched $(pins | wc -l | tr -d ' ') pinned files into $dest"
