#!/bin/sh
set -eu
out=$PWD/target/aloop-ci
mkdir -p "$out/kernel"
cp "${ALOOP_TREE:?}/sound/drivers/aloop.c" "$out/aloop.c"
echo "75188dc9df915c21f0ccfb9a2e583d9a554874eee3a7154de837a49ae2e2cfe3  $out/aloop.c" | sha256sum -c
patch -F0 "$out/aloop.c" <tools/player-loop/aloop-drain-offset.patch
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
docker run --rm --network=none --cap-drop ALL --security-opt=no-new-privileges \
    --user "$user" -v "${ALOOP_TREE:?}:/linux:ro" -v "$out/kernel:/out" \
    -v "$out/aloop.c:/linux/sound/drivers/aloop.c:ro" -v "$PWD/bootctl-ubi/lab:/lab:ro" "${ALOOP_IMAGE:?}" sh -euc '
    export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
    make -s -C /linux O=/out allnoconfig
    grep -vE "^CONFIG_(MTD|LOCALVERSION)" /lab/kernel.config >> /out/.config
    cat /lab/kernel-net.config >> /out/.config
    echo "CONFIG_MTDRAM_TOTAL_SIZE=0" >> /out/.config
    for name in INPUT INPUT_MISC INPUT_EVDEV INPUT_UINPUT MTD MTD_UBI MTD_MTDRAM UBIFS_FS SOUND SND SND_DRIVERS SND_ALOOP SND_PROC_FS SND_PCM HZ_250 NETDEVICES NET_CORE DUMMY BT BT_LE BT_HCIVHCI CRYPTO_AES CRYPTO_ECB CRYPTO_CMAC CRYPTO_USER_API_SKCIPHER CRYPTO_USER_API_HASH DEVTMPFS; do
        echo "CONFIG_$name=y" >> /out/.config
    done
    make -s -C /linux O=/out olddefconfig
    grep -x "CONFIG_MTDRAM_TOTAL_SIZE=0" /out/.config
    for name in INPUT INPUT_MISC INPUT_EVDEV INPUT_UINPUT MTD MTD_UBI MTD_MTDRAM UBIFS_FS SND_ALOOP SND_PROC_FS SND_PCM HZ_250 INET NETDEVICES NET_CORE DUMMY BT BT_LE BT_HCIVHCI CRYPTO_AES CRYPTO_ECB CRYPTO_CMAC CRYPTO_USER_API_SKCIPHER CRYPTO_USER_API_HASH DEVTMPFS; do
        grep -x "CONFIG_$name=y" /out/.config
    done
    make -s -C /linux O=/out -j2 Image
'
