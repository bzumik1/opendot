#!/bin/sh
set -eu

usage() {
	echo "usage: $0 CACHE_DIR DEST URL REF COMMIT TREE [PATH]" >&2
	echo "DEST gets COMMIT of URL (or only PATH of it); TREE is the tree id of COMMIT (or of PATH)." >&2
	exit 2
}

[ $# -eq 6 ] || [ $# -eq 7 ] || usage
dest=$2
url=$3
ref=$4
commit=$5
tree=$6
path=${7:-}

attempts=3
limit=${OPENDOT_FETCH_TIMEOUT:-$([ -n "$path" ] && echo 120 || echo 600)}
pause=${OPENDOT_FETCH_PAUSE:-10}

export LC_ALL=C GIT_TERMINAL_PROMPT=0
unset GIT_SSL_NO_VERIFY
case $url in
https://*) export GIT_ALLOW_PROTOCOL=https ;;
*://*) ;;
*) [ ! -d "$url" ] || url=$(cd "$url" && pwd) ;;
esac

fail() {
	echo "gate failed: $*" >&2
	exit 1
}

remote_git() {
	timeout -k 10 "$limit" git -C "$new" -c http.sslVerify=true \
		-c http.lowSpeedLimit=1000 -c http.lowSpeedTime=60 "$@"
}

fetch_commit() {
	rm -rf "$new"
	git init -q "$new" &&
		git -C "$new" remote add origin "$url" || return 1
	case $ref in
	refs/*) spec=$ref:$ref ;;
	*) spec=$ref ;;
	esac
	if [ -z "$path" ]; then
		remote_git fetch -q --no-tags --depth 1 origin "$spec"
		return
	fi
	remote_git fetch -q --no-tags --depth 1 --filter=blob:none origin "$spec" || return
	blobs=$(git -C "$new" ls-tree -r "FETCH_HEAD:$path" | awk '$2 == "blob" { print $3 }' | sort -u) || return 1
	[ -n "$blobs" ] || return 1
	printf '%s\n' "$blobs" >"$new/blobs"
	remote_git -c fetch.negotiationAlgorithm=noop fetch -q --no-tags --no-write-fetch-head \
		--filter=blob:none --stdin origin <"$new/blobs"
}

transient() {
	[ "$1" -ne 124 ] && [ "$1" -ne 137 ] || return 0
	! grep -qiE 'certificate|returned error: 4(0[0-79]|[13-9][0-9]|2[0-8])' "$log" || return 1
	grep -qiE 'timed? ?out|could not resolve host|failed to connect|couldn.t connect|connection (was )?(reset|refused|closed)|unexpected(ly)? (disconnect|eof)|early eof|hung up|ssl_error_syscall|non-properly terminated|recv (error|failure)|transfer closed|empty reply|too slow|returned error: (408|429|5[0-9][0-9])|http/?2 stream' "$log"
}

obtain() {
	n=1
	while :; do
		rc=0
		fetch_commit 2>"$log" || rc=$?
		cat "$log" >&2
		[ "$rc" -ne 0 ] || break
		transient "$rc" || fail "cannot fetch $commit from $url (exit $rc, not retried)"
		[ "$n" -lt "$attempts" ] || fail "cannot fetch $commit from $url in $attempts attempts"
		echo "fetch attempt $n of $attempts failed (exit $rc), next in $((pause * n)) s" >&2
		sleep "$((pause * n))"
		n=$((n + 1))
	done
	[ "$(git -C "$new" rev-parse "FETCH_HEAD^{commit}")" = "$commit" ] ||
		fail "$ref of $url is not $commit"
	for key in remote.origin.promisor remote.origin.partialclonefilter extensions.partialClone; do
		git -C "$new" config --unset-all "$key" || true
	done
	rm -f "$new/blobs"
}

export_tree() {
	rm -rf "$dest"
	[ "$(git -C "$1" config remote.origin.url)" = "$url" ] || return 1
	case $ref in
	refs/*) [ "$(git -C "$1" rev-parse "$ref^{commit}")" = "$commit" ] || return 1 ;;
	esac
	cp -R "$1" "$dest" || return 1
	[ "$(git -C "$dest" cat-file commit "$commit" | git hash-object -t commit --stdin)" = "$commit" ] || return 1
	if [ -z "$path" ]; then
		git -C "$dest" checkout -q --detach "$commit" || return 1
	else
		git -C "$dest" checkout -q "$commit" -- "$path" || return 1
	fi
	index=.git/verify-index
	rm -f "$dest/$index"
	GIT_INDEX_FILE=$index git -C "$dest" add -Af . || return 1
	got=$(GIT_INDEX_FILE=$index git -C "$dest" write-tree ${path:+"--prefix=$path/"}) || return 1
	rm -f "$dest/$index"
	[ "$got" = "$tree" ]
}

mkdir -p "$1" "$(dirname "$dest")"
cache=$(cd "$1" && pwd)
entry=$cache/$commit
new=$cache/new-$commit
log=$cache/new-$commit.log
dest=$(cd "$(dirname "$dest")" && pwd)/$(basename "$dest")

if [ -d "$entry" ]; then
	if export_tree "$entry"; then
		echo "reused verified $commit"
		exit 0
	fi
	echo "cached $commit does not verify, fetching it again" >&2
	rm -rf "$entry"
fi

obtain
export_tree "$new" || fail "the files of $commit from $url are not tree $tree"
mv "$new" "$entry"
rm -f "$log"
echo "fetched and verified $commit"
