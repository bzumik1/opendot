/* SPDX-License-Identifier: GPL-2.0-only */
#include "../echo_mic_dsp.h"
#include "../echo_mic_flushlock.h"

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define FRAMES 1920u
#define CHANNELS 5u
#define LOUD_BLOCKS 200u
#define TAIL_BLOCKS 100u

enum how { FRESH, FULL, QUEUES };

static echo_mic_decim_t decimator;
static int32_t raw[FRAMES * CHANNELS];
static double mics[ECHO_MIC_CLEAN_BLOCK * ECHO_MIC_RAW_MICS];
static double reference[ECHO_MIC_CLEAN_BLOCK];
static int16_t tail[3][2][TAIL_BLOCKS * ECHO_MIC_CLEAN_BLOCK];

static uint32_t next(uint32_t *seed)
{
	*seed ^= *seed << 13;
	*seed ^= *seed >> 17;
	*seed ^= *seed << 5;
	return *seed;
}

static void fill(uint32_t *seed, uint32_t block, double level)
{
	for (uint32_t f = 0; f < FRAMES; f++) {
		double t = (double)(block * FRAMES + f) / 96000.0;
		double tone = sin(2.0 * M_PI * 440.0 * t) + sin(2.0 * M_PI * 1370.0 * t);
		for (uint32_t c = 0; c < CHANNELS; c++) {
			double noise = (double)next(seed) / 4294967296.0 - 0.5;
			double v = level * (0.3 * tone + 0.4 * noise);
			raw[f * CHANNELS + c] = (int32_t)(v * 2147483647.0);
		}
	}
}

static void step(int with_reference, int16_t *out)
{
	const echo_mic_fl_ctrl_t control = {.aec_adapt = 1, .leveling = 1, .slot_disable_mask = 15u};
	echo_mic_fl_out_t meta;
	echo_mic_decim_process(&decimator, raw, FRAMES, mics, reference);
	echo_mic_fl_process(mics, reference, with_reference, &control, out, &meta);
}

static void start(void)
{
	echo_mic_fl_init(ECHO_MIC_BOARD_CANNOLI);
	echo_mic_decim_init(&decimator, 96000u);
	echo_mic_decim_reset(&decimator);
}

static int64_t run(enum how how, int with_reference, int16_t *out)
{
	int64_t loud = 0;
	int16_t block[ECHO_MIC_CLEAN_BLOCK];
	uint32_t seed = 0x12345678u;
	start();
	if (how != FRESH) {
		for (uint32_t b = 0; b < LOUD_BLOCKS; b++) {
			fill(&seed, b, 0.7);
			step(1, block);
			for (uint32_t i = 0; i < ECHO_MIC_CLEAN_BLOCK; i++)
				loud += block[i] < 0 ? -block[i] : block[i];
		}
		if (how == FULL)
			start();
		else {
			echo_mic_fl_reset_queues();
			echo_mic_decim_reset(&decimator);
		}
	}
	seed = 0x9abcdef1u;
	for (uint32_t b = 0; b < TAIL_BLOCKS; b++) {
		fill(&seed, b, b < TAIL_BLOCKS / 2u ? 0.0 : 0.01);
		step(with_reference, out + b * ECHO_MIC_CLEAN_BLOCK);
	}
	return loud;
}

int main(void)
{
	int failed = 0;
	uint32_t hash = 2166136261u;
	for (int r = 0; r < 2; r++) {
		run(FRESH, r, tail[0][r]);
		int64_t loud = run(FULL, r, tail[1][r]);
		run(QUEUES, r, tail[2][r]);
		int same = memcmp(tail[0][r], tail[1][r], sizeof(tail[0][r])) == 0;
		int leaks = memcmp(tail[0][r], tail[2][r], sizeof(tail[0][r])) != 0;
		int stale = 0, queued = 0;
		for (uint32_t i = 0; i < TAIL_BLOCKS / 2u * ECHO_MIC_CLEAN_BLOCK; i++) {
			stale += tail[1][r][i] != 0;
			queued += tail[2][r][i] != 0;
		}
		printf("reference %d: loud %lld, full reset identical %d, nonzero samples in silence %d, "
		       "queue reset differs %d with %d\n",
		       r, (long long)loud, same, stale, leaks, queued);
		if (loud == 0 || !same || stale != 0 || !leaks)
			failed = 1;
		const uint8_t *p = (const uint8_t *)tail[1][r];
		for (size_t i = 0; i < sizeof(tail[1][r]); i++)
			hash = (hash ^ p[i]) * 16777619u;
	}
	printf("RESET %08x\n", hash);
	return failed;
}
