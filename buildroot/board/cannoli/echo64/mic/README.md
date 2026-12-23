# echo-micd

Microphone processing of [echo64](https://github.com/b0bs0n/echo64) as a standalone program: three microphones and the playback reference in, one echo-cancelled channel out. GPL-2.0-only; see `LICENSE` and `SOURCE`.

| File | Origin |
|---|---|
| `echo_mic_dsp.*`, `echo_mic_flushlock.*`, `echo_mic_abi.h`, `flushlock/`, `test_echo_mic_dsp.c`, `tests/test_*.c`, `tools/fl_replay.c` | echo64, unchanged |
| `opendot_echo_micd.c`, `tests/opendot_reset.c` | OpenDot, GPL-2.0-only |
| `Makefile` | echo64, changed by OpenDot |

echo64's capture daemon, ALSA plugin and control program are not here. `echo-micd` opens no device and no file; it serves one client on file descriptor 0. No file from this directory may be linked into the OpenDot agent or included by a crate under another licence. See `docs/audio-dsp-aec.md` and `docs/mic-ipc.md` in the OpenDot repository.

`make test` runs the host tests, `make test-reset` the proof that a reset leaves no earlier audio behind.
