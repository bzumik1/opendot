// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_ab.h"

static int hex_bytes(const char *hex, uint8_t *out, size_t max)
{
	size_t n = 0;
	unsigned int byte;

	while (hex[0] && hex[1] && hex[0] != '\n' && n < max) {
		if (sscanf(hex, "%2x", &byte) != 1)
			return -1;
		out[n++] = (uint8_t)byte;
		hex += 2;
	}

	return (int)n;
}

static void print_decision(const struct od_decision *d)
{
	printf("%d %d %d %d %d %d %u %u %u %u %u %u", d->action, d->reason,
	       d->slot, d->committed, d->trial, d->record_valid, d->flags,
	       d->tried, d->state, d->fail_count, d->seq, d->reg);
}

static void run_decide(const char *args)
{
	struct od_inputs in = { 0 };
	struct od_decision d;
	unsigned int el, reg, key, rv, seq, active, flags, max_fail;
	int i;

	if (sscanf(args, "%u %x %u %u %x %u %u %u", &el, &reg, &key, &rv, &seq,
		   &active, &flags, &max_fail) != 8) {
		printf("E\n");
		return;
	}
	in.el = el;
	in.reg = reg;
	in.key = (enum od_key)key;
	in.record_valid = rv != 0;
	in.record.seq = seq;
	in.record.active_slot = (uint8_t)active;
	in.record.flags = (uint8_t)flags;
	in.record.max_fail = (uint8_t)max_fail;

	od_decide(&in, &d);
	print_decision(&d);
	for (i = 0; i < 3; i++) {
		od_load_failed(&d);
		printf("|");
		print_decision(&d);
	}
	printf("\n");
}

static void run_parse(const char *args)
{
	uint8_t buf[4096];
	struct od_record rec = { 0 };
	int n = hex_bytes(args, buf, sizeof(buf));

	if (n < 0) {
		printf("E\n");
		return;
	}
	if (od_record_parse(buf, (size_t)n, &rec))
		printf("1 %u %u %u %u\n", rec.seq, rec.active_slot, rec.flags,
		       rec.max_fail);
	else
		printf("0\n");
}

static void run_select(const char *args)
{
	struct od_record r0 = { 0 }, r1 = { 0 }, out = { 0 };
	unsigned int v0, s0, v1, s1;
	int chosen;

	if (sscanf(args, "%u %x %u %x", &v0, &s0, &v1, &s1) != 4) {
		printf("E\n");
		return;
	}
	r0.seq = s0;
	r1.seq = s1;
	chosen = od_record_select(v0 != 0, &r0, v1 != 0, &r1, &out);
	printf("%d %u\n", chosen, chosen < 0 ? 0 : out.seq);
}

static void run_boot(const char *args)
{
	char hex[2][2 * OD_RECORD_LENGTH + 1];
	struct od_record copies[2];
	bool valid[2] = { false, false };
	struct od_inputs in = { 0 };
	struct od_decision d;
	uint8_t buf[OD_RECORD_LENGTH];
	unsigned int el, reg, key, loads;
	int i, n, chosen;

	if (sscanf(args, "%u %x %u %u %128s %128s", &el, &reg, &key, &loads,
		   hex[0], hex[1]) != 6) {
		printf("E\n");
		return;
	}
	for (i = 0; i < 2; i++) {
		if (hex[i][0] == '-')
			continue;
		n = hex_bytes(hex[i], buf, sizeof(buf));
		if (n != OD_RECORD_LENGTH) {
			printf("E\n");
			return;
		}
		valid[i] = od_record_parse(buf, sizeof(buf), &copies[i]);
	}
	in.el = el;
	in.reg = reg;
	in.key = (enum od_key)key;
	chosen = od_record_select(valid[0], &copies[0], valid[1], &copies[1],
				  &in.record);
	in.record_valid = chosen >= 0;

	od_decide(&in, &d);
	while (d.action != OD_ACTION_STOP && !(loads & (1U << d.slot)))
		od_load_failed(&d);
	printf("%d ", chosen);
	print_decision(&d);
	printf("\n");
}

static void run_crc(const char *args)
{
	uint8_t buf[4096];
	int n = hex_bytes(args, buf, sizeof(buf));

	if (n < 0) {
		printf("E\n");
		return;
	}
	printf("%08x\n", od_crc32(buf, (size_t)n));
}

int main(void)
{
	static char line[16384];

	while (fgets(line, sizeof(line), stdin)) {
		switch (line[0]) {
		case 'D':
			run_decide(line + 2);
			break;
		case 'B':
			run_boot(line + 2);
			break;
		case 'P':
			run_parse(line + 2);
			break;
		case 'S':
			run_select(line + 2);
			break;
		case 'C':
			run_crc(line + 2);
			break;
		case 'N':
			printf("%s\n", od_reason_name((enum od_reason)atoi(line + 2)));
			break;
		default:
			printf("E\n");
		}
		if (line[0] == 'B')
			fflush(stdout);
	}

	return 0;
}
