// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdio.h>
#include <string.h>

#include "opendot_stamp.h"

static unsigned long checks;
static unsigned long failures;

#define CHECK(cond)                                                        \
	do {                                                               \
		checks++;                                                  \
		if (!(cond)) {                                             \
			failures++;                                        \
			fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, \
				#cond);                                    \
		}                                                          \
	} while (0)

int main(void)
{
	struct od_stamp stamp;
	char hex[OD_STAMP_HEX_SIZE];
	char want[OD_STAMP_HEX_SIZE];
	size_t i;
	int bit;

	CHECK(sizeof(stamp) == 64);
	CHECK(offsetof(struct od_stamp, sequence) == 16);
	CHECK(offsetof(struct od_stamp, slot) == 20);
	CHECK(offsetof(struct od_stamp, label) == 21);
	CHECK(offsetof(struct od_stamp, id) == 32);

	memset(&stamp, 0xff, sizeof(stamp));
	memset(stamp.id, 0, sizeof(stamp.id));
	CHECK(!od_stamp_hex(&stamp, hex));

	for (i = 0; i < OD_STAMP_ID_SIZE; i++) {
		for (bit = 0; bit < 8; bit++) {
			memset(stamp.id, 0, sizeof(stamp.id));
			stamp.id[i] = (u8)(1U << bit);
			memset(want, '0', sizeof(want) - 1);
			want[sizeof(want) - 1] = '\0';
			want[2 * i + (bit < 4)] = (char)('0' + (1 << (bit % 4)));
			CHECK(od_stamp_hex(&stamp, hex));
			CHECK(!strcmp(hex, want));
		}
	}

	for (i = 0; i < OD_STAMP_ID_SIZE; i++)
		stamp.id[i] = (u8)(0x1f + 7 * i);
	CHECK(od_stamp_hex(&stamp, hex));
	for (i = 0; i < OD_STAMP_ID_SIZE; i++) {
		char pair[3];

		snprintf(pair, sizeof(pair), "%02x", stamp.id[i]);
		CHECK(!memcmp(hex + 2 * i, pair, 2));
	}
	CHECK(strlen(hex) == 2 * OD_STAMP_ID_SIZE);

	printf("opendot_stamp: %lu checks, %lu failures\n", checks, failures);
	return failures != 0;
}
