#!/bin/sh
set -eu
image=alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
arm64_image=alpine:3.22@sha256:e233f2058b0628266762f745a2c17e623b418e0090f47d223909d1f9a7d4367e
work=$PWD/target/aloop-ci
mkdir -p "$work"
docker pull --platform=linux/arm64 "$arm64_image"
id=$(docker create --platform=linux/arm64 --network=none "$arm64_image")
trap 'docker rm "$id" >/dev/null' EXIT
docker cp "$id:/etc/apk/keys" "$work/keys"
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
docker run --rm --platform=linux/amd64 --cap-drop ALL --security-opt=no-new-privileges \
    --user "$user" -v "$work:/w" "$image" sh -ec '
    apk --arch aarch64 --root /w/sysroot --initdb --no-cache --no-scripts --no-chown \
        --keys-dir /w/keys --repositories-file /etc/apk/repositories add alsa-utils alsa-lib-dev busybox musl-dev libgcc
    ln -s libgcc_s.so.1 /w/sysroot/usr/lib/libgcc_s.so
'
