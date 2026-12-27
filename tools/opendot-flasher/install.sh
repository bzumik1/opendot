#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

here=$(CDPATH="" cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH="" cd -- "$here/../.." && pwd)
ui="$root/web-flasher"
binary="$here/target/release/opendot-flasher"

usage() {
    cat <<'TEXT'
OpenDot flasher launcher

Usage:
  tools/opendot-flasher/install.sh [--udev | --rebuild | --help] [-- ARGUMENTS]
  tools/opendot-flasher/install.sh [ARGUMENTS]

With no arguments the program starts the local page in your browser.
Arguments are passed on, for example:

  install.sh --demo               try the page with a simulated Echo, without any hardware
  install.sh --no-open            print the link instead of opening the browser
  install.sh --cli --session DIR  answer the questions in the terminal

  --udev      print the udev rule and the commands to install it, then stop
  --rebuild   build the page and the program again, then stop
  --help      this text

The script needs cargo and node (with npm) from your own account.
When the sources have changed, it builds the page and the program again.
A build downloads the libraries and tools of the two lock files, with their checksums.
It never uses sudo and never runs the install scripts of npm packages.
TEXT
}

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        printf '%s\n' "$1 was not found. $2" >&2
        exit 1
    fi
}

udev() {
    printf '%s\n' "This rule lets your own account use the Echo over USB without sudo."
    printf '%s\n\n' "Install it as an administrator with these commands, then unplug and plug the cable again:"
    printf '  %s\n' "sudo cp \"$here/70-opendot-flasher.rules\" /etc/udev/rules.d/70-opendot-flasher.rules"
    printf '  %s\n\n' "sudo udevadm control --reload-rules && sudo udevadm trigger"
    printf '%s\n' "The rule file:"
    cat "$here/70-opendot-flasher.rules"
}

build() {
    need cargo "Install Rust from your package manager or from rustup.rs, then try again."
    need node "Install Node.js 22 or newer, then try again."
    need npm "Install npm with Node.js, then try again."
    if [ -z "$(find "$ui/node_modules/.package-lock.json" -newer "$ui/package-lock.json" 2>/dev/null)" ]; then
        (cd "$ui" && npm ci --ignore-scripts)
    fi
    (cd "$ui" && npm run build)
    touch "$here/build.rs"
    (cd "$here" && cargo build --release --locked)
}

stale() {
    [ ! -x "$binary" ] || [ -n "$(find "$here/src" "$here/build.rs" "$here/Cargo.toml" "$here/Cargo.lock" \
        "$ui/src" "$ui/public" "$ui/shared" "$ui/scripts" "$ui/index.html" "$ui/package-lock.json" "$ui/vite.config.ts" \
        -newer "$binary" 2>/dev/null | head -n 1)" ]
}

mode=run
case "${1:-}" in
    --help | -h)
        usage
        exit 0
        ;;
    --udev)
        udev
        exit 0
        ;;
    --rebuild)
        mode=rebuild
        shift
        ;;
    --)
        shift
        ;;
esac

if [ "$mode" = rebuild ] || stale; then
    build
fi
if [ "$mode" = rebuild ]; then
    exit 0
fi
exec "$binary" "$@"
