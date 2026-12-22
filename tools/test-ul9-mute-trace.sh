#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}/ul9-mute-trace-test
tool=$repo/tools/ul9-mute-trace.c
fake=$repo/tools/ul9-mute-trace-fake.h
suite=$repo/tools/ul9-mute-trace-test.c
cc=${CC:-cc}
pass=0
failed=0

ok() {
	pass=$((pass + 1))
	echo "ok: $*"
}

bad() {
	failed=$((failed + 1))
	echo "FAIL: $*"
}

mkdir -p "$out"

if "$cc" -std=gnu11 -O2 -Wall -Wextra -Werror -pthread -DUL9_FAKE_ALSA -DUL9_TEST -o "$out/ul9-mute-trace-test" "$suite" > "$out/build.log" 2>&1; then
	ok "ul9-mute-trace-test compiles with -Wall -Wextra -Werror -O2"
	if "$out/ul9-mute-trace-test" > "$out/run.log" 2>&1; then
		ok "fake ALSA, input and debugfs tests: $(tail -1 "$out/run.log")"
	else
		bad "fake ALSA, input and debugfs tests: $(grep -E '^FAIL' "$out/run.log" | head -5 | tr '\n' ' ')$(tail -1 "$out/run.log")"
	fi
else
	bad "ul9-mute-trace-test does not compile: $(head -5 "$out/build.log" | tr '\n' ' ')"
fi

if printf 'int main(void) { return 0; }\n' | "$cc" -x c -fsanitize=address,undefined -o "$out/sanitizer-probe" - > /dev/null 2>&1; then
	if "$cc" -std=gnu11 -O1 -g -Wall -Wextra -Werror -pthread -fsanitize=address,undefined -fno-sanitize-recover=all -DUL9_FAKE_ALSA -DUL9_TEST -o "$out/ul9-mute-trace-test-san" "$suite" > "$out/build-san.log" 2>&1; then
		if "$out/ul9-mute-trace-test-san" > "$out/run-san.log" 2>&1; then
			ok "tests under address and undefined behaviour sanitizers: $(tail -1 "$out/run-san.log")"
		else
			bad "tests under sanitizers: $(grep -E '^(FAIL|==)' "$out/run-san.log" | head -5 | tr '\n' ' ')"
		fi
	else
		bad "sanitizer build does not compile: $(head -5 "$out/build-san.log" | tr '\n' ' ')"
	fi
else
	echo "skip: no sanitizer runtime, no sanitizer run"
fi

if [ -r /usr/include/alsa/asoundlib.h ]; then
	if "$cc" -std=gnu11 -O2 -Wall -Wextra -Werror -fsyntax-only "$tool" > "$out/real.log" 2>&1; then
		ok "ul9-mute-trace.c compiles against the real ALSA headers"
	else
		bad "ul9-mute-trace.c against the real ALSA headers: $(head -5 "$out/real.log" | tr '\n' ' ')"
	fi
else
	echo "skip: no ALSA headers, no syntax check against the real library"
fi

if [ "$(grep -n -E '/\*|//' "$tool" "$fake" "$suite" | grep -v -c ':1:// SPDX-License-Identifier: GPL-2.0-only$')" = 0 ]; then
	ok "no code comments beyond the SPDX line"
else
	bad "comments present"
fi

if [ "$(grep -c '^#define MT_SECONDS 45$' "$tool")" = 1 ]; then
	ok "default run time is 45 s"
else
	bad "default run time is not 45 s"
fi

if ! grep -n -E '\bmount\(|\bumount|O_WRONLY|O_RDWR|O_CREAT|\bwrite\(|\bsystem\(|\bpopen\(|\bexec[lv]' "$tool" | grep -v 'static const char' | grep -v 'w = write(STDERR_FILENO' | grep -q .; then
	ok "tool never mounts, writes a file or runs a program"
else
	bad "tool mounts, writes a file or runs a program: $(grep -n -E '\bmount\(|\bumount|O_WRONLY|O_RDWR|O_CREAT|\bwrite\(|\bsystem\(|\bpopen\(|\bexec[lv]' "$tool" | head -3 | tr '\n' ' ')"
fi

if [ "$(grep -c 'open(DIRECT_PATH, O_RDONLY' "$tool")" = 1 ]; then
	ok "debugfs is opened read-only"
else
	bad "debugfs open is not a single read-only open"
fi

echo "ul9-mute-trace: $pass passed, $failed failed"
[ "$failed" = 0 ]
