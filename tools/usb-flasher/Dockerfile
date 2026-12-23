FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    bc binutils-aarch64-linux-gnu bison busybox-static cpio device-tree-compiler file flex gcc gcc-aarch64-linux-gnu \
    ipxe-qemu libc6-dev libc6-dev-arm64-cross libelf-dev libssl-dev make python3 qemu-system-arm \
    shellcheck squashfs-tools u-boot-tools zstd \
    && rm -rf /var/lib/apt/lists/*
