# PCM timing on ARM64, 19 December 2026

This test used a virtual loopback card. It did not open an Echo device, record speech, test the physical mute switch or authorize live capture.

## Inputs and checks

The Buildroot system at `04a71a7` supplied BusyBox, musl, ALSA and arecord. The SquashFS SHA-256 was `59335bc4b7739413a5f61d0cecb6c01ee82184cd18992878255264d2570efa9b`. Under user-mode QEMU, arecord with the ALSA null plugin produced 2304000 bytes for 96000 six-channel interleaved S32_LE frames at each of the three period sizes. Its default timestamp type was GETTIMEOFDAY. No samples were retained.

The [timing tool](ul9-timing.md) at `0dab2e3` built with the image toolchain and passed 110 fake ALSA cases under ARM64 QEMU. The actual build refused a missing card and an oversized request. In each of five system QEMU boots it also refused the Loopback card with exit 1 before opening the PCM. Its SHA-256 was `9b6e3103aac269e958d5bca71f9b0ff953b85f06daa3f7c8604c8085e87b6ff7`.

For the positive path a disposable build substituted only PCM_NAME=hw:0,0, CARD_ID=Loopback, PCM_TOKEN set to Loopback and PCM_DEVICE=0. Its SHA-256 was `5f3dcb0c1ea1304ea7ae059b5cf609d193fd334065fe05649741271b4519ecf4`. Linux 6.12.120 used built-in snd-aloop with the default jiffies timer at 250 Hz on a QEMU virt Cortex-A55. There was no network adapter, physical sound card, mixer setup or playback. Kernel Image SHA-256 was `ac54e75e7daebe56a91b3c0bdaf46308a26e11ac9601da0d5024f2737e65b473`.

## What the status timestamp represents

Each boot ran 16 reads per period size with four periods per buffer. The timestamp preceded entry into snd_pcm_status on all 240 reads. Repeated timestamps coincided with unchanged estimated hardware position, even though a full period had been read in between.

| Period, frames | Reads | Repeats | Largest age at query, ms | Naive error above 5 ms | Position error range, ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 480 | 80 | 40 | 1.733 | 12 | −3.865 to −0.951 |
| 960 | 80 | 0 | 0.339 | 8 | −3.967 to +0.151 |
| 1920 | 80 | 0 | 0.801 | 0 | −3.917 to +0.198 |

For zero-based read i and period length P, subtract the nominal duration of (i+1)P frames from status minus trigger for the naive error. For position error use iP + avail instead, since status is sampled before reading. In the first trace, 1152 frames were available before read 0 and 672 before read 1. Both observations put the pointer at frame 1152. This arithmetic assumes a continuous stream and does not measure ADC latency. It does not bound mute latency or justify passing an anchor to the gate.

The analyzer at `61c8c25` passed 46 offline tests. It rejected each of the 15 unmodified loopback reports on identity. For arithmetic replay only, the card and PCM fields were replaced with the expected strings on a copy. Across the 240 rows, it counted 20 naive residuals above 5 ms, zero pointer residuals and zero pointer step errors above 5 ms. An independent calculation agreed with the residual counts. The raw traces retain their loopback identity.

Linux 6.12.120 updates the ordinary timestamp when the audio timestamp changes in sound/core/pcm_lib.c. The MT8519 frontend uses mtk_afe_pcm_pointer, which reports zero on certain register read failures. Check kernel errors alongside any future observations. A status value alone cannot certify uninterrupted capture.

## Constraints from the compiled Cannoli driver

mendocino.c links dynamic capture device 9 to UL9 Capture. soc-pcm.c formats its expected PCM id as `UL9 Capture (*)`. mt8519-afe-pcm.c requires an integer period count and a buffer size divisible by 64 bytes, up to 256 KiB. At 24 bytes per frame and four periods, the period must therefore be even and at most 2730 frames, before other constraints. The 4800-frame parser limit is not a hardware recommendation. Opening a PCM can enable clocks and IRQs even when userspace never writes a mixer control. No physical test is authorized by this report.
