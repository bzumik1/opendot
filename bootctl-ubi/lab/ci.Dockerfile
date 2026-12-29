FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
ARG UBUNTU_MIRROR
RUN if [ -n "$UBUNTU_MIRROR" ]; then sed -i -E "s#http://(archive|security).ubuntu.com/ubuntu/?#$UBUNTU_MIRROR#" /etc/apt/sources.list.d/ubuntu.sources; fi \
    && apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    bc bison build-essential cpio flex gcc-aarch64-linux-gnu libelf-dev libssl-dev python3 qemu-system-arm \
    && rm -rf /var/lib/apt/lists/*
