# SPDX-License-Identifier: GPL-2.0-only
# Changed by OpenDot in December 2026; see SOURCE.
CC ?= cc
CFLAGS ?= -O2 -g
RELEASE_CFLAGS ?= -mcpu=cortex-a55 -O3 -ffunction-sections -fdata-sections
MIC_FAST_MATH ?= -fno-math-errno -fno-trapping-math -fno-signed-zeros -ffp-contract=fast -fassociative-math -freciprocal-math -Wno-stringop-overflow -Wno-stringop-overread
SAN ?= -fsanitize=address,undefined
HELPER_CFLAGS := -D_DEFAULT_SOURCE -DMAX_MICS=3 -ftrivial-auto-var-init=zero
override BASE_CFLAGS := -std=c11 -Wall -Wextra -Werror

FL_DEPS = echo_mic_flushlock.c echo_mic_flushlock.h \
          flushlock/common.h flushlock/fft.c \
          flushlock/lk_conformer.c

# Golden/oracle test binaries live in build/ (gitignored).
TB := build

# MIC_FAST_MATH carries GCC-only -Wno-stringop-* flags; let host clang ignore them.
ifneq ($(findstring clang,$(shell $(CC) --version 2>/dev/null)),)
FAST_MATH_HOST := -Wno-unknown-warning-option
endif

HELPER_SRC = opendot_echo_micd.c echo_mic_dsp.c echo_mic_flushlock.c
HELPER_DEPS = $(HELPER_SRC) echo_mic_dsp.h $(FL_DEPS) echo_mic_abi.h
RESET_SRC = tests/opendot_reset.c echo_mic_dsp.c echo_mic_flushlock.c

FL_REPLAY_SRC = tools/fl_replay.c echo_mic_dsp.c echo_mic_flushlock.c
FL_REPLAY_ARGS ?= $(if $(ECHO_MIC_MODEL),--model $(ECHO_MIC_MODEL))

.PHONY: all release test test-unit test-reset golden test-release-math replay-raw clean

all: echo-micd

release:
	$(CC) $(BASE_CFLAGS) $(RELEASE_CFLAGS) $(MIC_FAST_MATH) $(HELPER_CFLAGS) \
		-Wl,--gc-sections -Wl,-s $(HELPER_SRC) -lm -o echo-micd

echo-micd: $(HELPER_DEPS)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) -fno-sanitize-recover=all $(HELPER_CFLAGS) $(HELPER_SRC) -lm -o $@

test_echo_mic_dsp: test_echo_mic_dsp.c echo_mic_dsp.c echo_mic_dsp.h $(FL_DEPS) echo_mic_abi.h
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) -DMAX_MICS=3 \
		test_echo_mic_dsp.c echo_mic_dsp.c echo_mic_flushlock.c -lm -lpthread -o $@

test-unit: test_echo_mic_dsp $(TB)/test_w1_safety $(TB)/test_lk_conformer
	./test_echo_mic_dsp
	./$(TB)/test_w1_safety
	./$(TB)/test_lk_conformer

test: all test-unit test-reset

$(TB):
	mkdir -p $@

# Deterministic golden oracle over the shipped single-threaded FlushLock TU.
$(TB)/fl_replay: $(FL_REPLAY_SRC) echo_mic_dsp.h $(FL_DEPS) echo_mic_abi.h | $(TB)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) -DMAX_MICS=3 $(FL_REPLAY_SRC) -lm -lpthread -o $@

$(TB)/fl_replay_fast: $(FL_REPLAY_SRC) echo_mic_dsp.h $(FL_DEPS) echo_mic_abi.h | $(TB)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) $(MIC_FAST_MATH) $(FAST_MATH_HOST) -DMAX_MICS=3 \
		$(FL_REPLAY_SRC) -lm -lpthread -o $@

$(TB)/test_echo_mic_dsp_fast: test_echo_mic_dsp.c echo_mic_dsp.c echo_mic_dsp.h $(FL_DEPS) echo_mic_abi.h | $(TB)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) $(MIC_FAST_MATH) $(FAST_MATH_HOST) -DMAX_MICS=3 \
		test_echo_mic_dsp.c echo_mic_dsp.c echo_mic_flushlock.c -lm -lpthread -o $@

# Counter-wrap + .lkww fuzz/multi-slot safety test; any sanitizer report aborts.
$(TB)/test_w1_safety: tests/test_w1_safety.c $(FL_DEPS) echo_mic_abi.h | $(TB)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) -fno-sanitize-recover=all -DMAX_MICS=3 \
		tests/test_w1_safety.c -lm -lpthread -o $@

$(TB)/test_lk_conformer: tests/test_lk_conformer.c flushlock/lk_conformer.c flushlock/fft.c flushlock/common.h | $(TB)
	$(CC) $(BASE_CFLAGS) -Wno-unused-function $(CFLAGS) $(SAN) -fno-sanitize-recover=all \
		tests/test_lk_conformer.c -lm -o $@

$(TB)/opendot_reset: $(RESET_SRC) $(HELPER_DEPS) | $(TB)
	$(CC) $(BASE_CFLAGS) $(CFLAGS) $(SAN) -fno-sanitize-recover=all $(HELPER_CFLAGS) $(RESET_SRC) -lm -o $@

$(TB)/opendot_reset_zero: $(RESET_SRC) $(HELPER_DEPS) | $(TB)
	$(CC) $(BASE_CFLAGS) $(RELEASE_CFLAGS) $(MIC_FAST_MATH) $(FAST_MATH_HOST) $(HELPER_CFLAGS) $(RESET_SRC) $(LDLIBS) -lm -o $@

$(TB)/opendot_reset_pattern: $(RESET_SRC) $(HELPER_DEPS) | $(TB)
	$(CC) $(BASE_CFLAGS) $(RELEASE_CFLAGS) $(MIC_FAST_MATH) $(FAST_MATH_HOST) $(HELPER_CFLAGS) \
		-ftrivial-auto-var-init=pattern $(RESET_SRC) $(LDLIBS) -lm -o $@

test-reset: $(TB)/opendot_reset
	./$(TB)/opendot_reset

# Two runs must be byte-identical; set GOLDEN_EXPECT=<file> (same-host baseline) to diff.
golden: $(TB)/fl_replay
	./$(TB)/fl_replay $(FL_REPLAY_ARGS) > $(TB)/fl_replay.run1
	./$(TB)/fl_replay $(FL_REPLAY_ARGS) > $(TB)/fl_replay.run2
	cmp $(TB)/fl_replay.run1 $(TB)/fl_replay.run2
	grep -h '^GOLDEN ' $(TB)/fl_replay.run1 > $(TB)/golden.txt
	cat $(TB)/golden.txt
	if [ -n "$(GOLDEN_EXPECT)" ]; then diff -u "$(GOLDEN_EXPECT)" $(TB)/golden.txt; fi

test-release-math: $(TB)/test_echo_mic_dsp_fast $(TB)/fl_replay_fast
	./$(TB)/test_echo_mic_dsp_fast
	./$(TB)/fl_replay_fast $(FL_REPLAY_ARGS) > $(TB)/fl_replay_fast.run1
	./$(TB)/fl_replay_fast $(FL_REPLAY_ARGS) > $(TB)/fl_replay_fast.run2
	cmp $(TB)/fl_replay_fast.run1 $(TB)/fl_replay_fast.run2
	grep '^GOLDEN ' $(TB)/fl_replay_fast.run1

# Replay a native recording: make replay-raw RAW=<file.s32> BOARD=cannoli|churro [RAW_CH=6]
replay-raw: $(TB)/fl_replay
	./$(TB)/fl_replay --raw-s32 "$(RAW)" --board $(or $(BOARD),cannoli) --channels $(or $(RAW_CH),5) \
		$(FL_REPLAY_ARGS) $(REPLAY_ARGS)

clean:
	rm -rf echo-micd test_echo_mic_dsp *.dSYM build
