#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d "${TMPDIR:-/tmp}/fetch-test.XXXXXX")
pids=
cleanup() {
	for pid in $pids; do
		kill "$pid" 2>/dev/null || true
	done
	rm -rf "$t"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 OPENDOT_FETCH_PAUSE=0 OPENDOT_FETCH_TIMEOUT=60
unset http_proxy https_proxy all_proxy ALL_PROXY HTTPS_PROXY

passed=0
failed=0

check() {
	what=$1
	shift
	if "$@"; then
		passed=$((passed + 1))
		echo "ok $passed - $what"
	else
		failed=$((failed + 1))
		echo "not ok - $what"
		sed 's/^/#   /' "$t/out"
	fi
}

start_server() {
	mkdir -p "$t/$1"
	: >"$t/$1/faults"
	: >"$t/$1/requests"
	python3 "$here/flaky-git-server.py" "$t/srv" "$t/$1" ${2:+"$2"} 2>"$t/$1/server.log" &
	pids="$pids $!"
	n=0
	while [ ! -s "$t/$1/port" ]; do
		n=$((n + 1))
		[ "$n" -lt 100 ] || { cat "$t/$1/server.log" >&2; exit 1; }
		sleep 0.1
	done
}

faults() {
	echo "$*" >"$t/http/faults"
	: >"$t/http/requests"
}

requests() {
	wc -l <"$t/http/requests" | tr -d ' '
}

get() {
	rc=0
	"$here/fetch-pinned-source.sh" "$t/cache" "$@" >"$t/out" 2>&1 || rc=$?
}

get_drv() {
	get "$t/dest-drv" "$url" "$commit" "$commit" "$drv" drivers/snand
}

get_all() {
	get "$t/dest-all" "$url" refs/tags/v1 "$commit" "$all"
}

fresh() {
	rm -rf "$t/cache" "$t/dest-drv" "$t/dest-all"
}

passes() { [ "$rc" -eq 0 ]; }
refuses() { [ "$rc" -ne 0 ] && [ ! -d "$t/cache/$commit" ]; }
says() { grep -qF "$1" "$t/out"; }
same_drv() { diff -r "$t/work/drivers/snand" "$t/dest-drv/drivers/snand"; }
same_all() { diff -r -x .git "$t/work" "$t/dest-all"; }
made_requests() { [ "$(requests)" -eq "$1" ]; }

git init -q -b main "$t/work"
git -C "$t/work" config user.name test
git -C "$t/work" config user.email test@example.invalid
mkdir -p "$t/work/drivers/snand/sub" "$t/work/other"
for i in 1 2 3 4 5 6 7 8 9; do
	echo "file $i" >"$t/work/drivers/snand/$i.c"
	echo "other $i" >"$t/work/other/$i.c"
done
echo nested >"$t/work/drivers/snand/sub/n.h"
echo '*.o' >"$t/work/.gitignore"
echo tracked >"$t/work/drivers/snand/kept.o"
echo run >"$t/work/drivers/snand/run.sh"
chmod +x "$t/work/drivers/snand/run.sh"
git -C "$t/work" add -Af
git -C "$t/work" commit -qm one
git -C "$t/work" tag -am v1 v1
commit=$(git -C "$t/work" rev-parse HEAD)
all=$(git -C "$t/work" rev-parse 'HEAD^{tree}')
drv=$(git -C "$t/work" rev-parse HEAD:drivers/snand)
git clone -q --bare "$t/work" "$t/srv/repo.git"
git -C "$t/srv/repo.git" config uploadpack.allowFilter true
git -C "$t/srv/repo.git" config uploadpack.allowAnySHA1InWant true

start_server http
url=http://127.0.0.1:$(cat "$t/http/port")/repo.git

faults
get_drv
check "a path is fetched" passes
check "the path equals the source" same_drv
clean=$(requests)
check "$(git -C "$t/work" ls-tree -r "$drv" | wc -l) blobs arrive in $clean requests" [ "$clean" -le 6 ]
check "only the path's blobs are fetched" sh -c '! git -C "$1" cat-file -e "$2" 2>/dev/null' sh "$t/cache/$commit" "$(git -C "$t/work" rev-parse HEAD:other/1.c)"
check "that probe reached no server" made_requests "$clean"

faults
get_drv
check "the second run reuses the cache" says "reused verified $commit"
check "the second run makes no request" made_requests 0
check "the reused path equals the source" same_drv

fresh
faults
get_all
check "a tag is fetched whole" passes
check "the whole tree equals the source" same_all
check "HEAD is the pinned commit" [ "$(git -C "$t/dest-all" rev-parse HEAD)" = "$commit" ]

for fault in drop 503 429; do
	n=1
	while [ "$n" -le "$clean" ]; do
		fresh
		ok=$(i=1; while [ "$i" -lt "$n" ]; do printf 'ok '; i=$((i + 1)); done)
		faults "$ok" "$fault"
		get_drv
		check "$fault at request $n is retried" passes
		check "$fault at request $n leaves the exact tree" same_drv
		n=$((n + 1))
	done
done

fresh
faults hang
OPENDOT_FETCH_TIMEOUT=2 get_drv
check "a hung connection is cut and retried" passes
check "a hung connection leaves the exact tree" same_drv

fresh
faults 503 503 503 503 503 503
get_drv
check "a lasting outage fails" refuses
check "a lasting outage stops after 3 attempts" made_requests 3

fresh
faults 404
get_drv
check "a 404 fails" refuses
check "a 404 is not retried" made_requests 1

fresh
faults
get "$t/dest-drv" "$url" "$commit" "$commit" "$all" drivers/snand
check "a wrong tree is refused" refuses
get "$t/dest-all" "$url" refs/heads/main "$all" "$all"
check "a ref that is not the pinned commit is refused" [ "$rc" -ne 0 ]

fresh
get_drv
chmod u+w "$t/cache/$commit/.git/objects/pack/"*
for pack in "$t/cache/$commit/.git/objects/pack/"*.pack; do
	printf 'damaged damaged damaged' | dd of="$pack" bs=1 seek=20 conv=notrunc 2>/dev/null
done
faults
get_drv
check "a damaged cache is fetched again" passes
check "a damaged cache is reported" says "does not verify"
check "a damaged cache leaves the exact tree" same_drv

git -C "$t/cache/$commit" config remote.origin.url http://127.0.0.1:1/other.git
faults
get_drv
check "a cache from another URL is not reused" made_requests "$clean"

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 \
	-keyout "$t/cert.key" -out "$t/cert" 2>/dev/null
start_server tls "$t/cert"
fresh
url=https://127.0.0.1:$(cat "$t/tls/port")/repo.git
GIT_SSL_NO_VERIFY=1 get_drv
check "an untrusted certificate is refused, even with GIT_SSL_NO_VERIFY" refuses
check "an untrusted certificate is not retried" says "not retried"
GIT_SSL_CAINFO=$t/cert get_drv
check "a trusted certificate is accepted" passes

echo "$passed passed, $failed failed"
[ "$failed" -eq 0 ]
