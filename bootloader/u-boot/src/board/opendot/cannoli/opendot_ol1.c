// SPDX-License-Identifier: GPL-2.0-or-later

#ifdef __UBOOT__
#include <limits.h>
#include <stdio.h>
#include <linux/string.h>
#else
#include <stdio.h>
#include <string.h>
#endif

#include "opendot_ab.h"
#include "opendot_ol1.h"

#define OD_OL1_PREFIX "ol1 "
#define OD_OL1_PREFIX_LEN 4
#define OD_OL1_CRC_LEN 8
#define OD_OL1_NUMBER_MAX 20
#define OD_OL1_BOOT_TAG "opendot-boot"
#define OD_OL1_BOOT_TAG_LEN 12
#define OD_OL1_BOOT_INPUT (OD_OL1_BOOT_TAG_LEN + 8 + 8 + 4)

struct od_ol1_token {
	const char *text;
	size_t len;
};

struct od_ol1_request {
	const char *session;
	uint32_t id;
	struct od_ol1_token command;
	struct od_ol1_token args[2];
	unsigned int argc;
};

struct od_ol1_reply {
	char *text;
	size_t len;
};

static const char od_ol1_digits[] = "0123456789abcdef";

static const char *const od_ol1_nand_names[] = {
	[OD_OL1_NAND_UNTOUCHED] = "untouched",
	[OD_OL1_NAND_BUSY] = "busy",
	[OD_OL1_NAND_READ] = "read",
};

static bool od_ol1_is_hex(const char *s, size_t len)
{
	size_t i;

	for (i = 0; i < len; i++)
		if (!(s[i] >= '0' && s[i] <= '9') &&
		    !(s[i] >= 'a' && s[i] <= 'f'))
			return false;

	return true;
}

static void od_ol1_hex(char *out, const uint8_t *in, size_t len)
{
	size_t i;

	for (i = 0; i < len; i++) {
		out[2 * i] = od_ol1_digits[in[i] >> 4];
		out[2 * i + 1] = od_ol1_digits[in[i] & 15];
	}
}

static void od_ol1_crc(char out[OD_OL1_CRC_LEN], const char *text, size_t len)
{
	uint32_t crc = od_crc32((const uint8_t *)text, len);
	uint8_t raw[4] = { (uint8_t)(crc >> 24), (uint8_t)(crc >> 16),
			   (uint8_t)(crc >> 8), (uint8_t)crc };

	od_ol1_hex(out, raw, sizeof(raw));
}

static bool od_ol1_number(const struct od_ol1_token *t, uint64_t *out)
{
	uint64_t v = 0;
	size_t i;

	if (!t->len || (t->len > 1 && t->text[0] == '0'))
		return false;

	for (i = 0; i < t->len; i++) {
		if (t->text[i] < '0' || t->text[i] > '9')
			return false;
		if (i < OD_OL1_NUMBER_MAX - 1)
			v = v * 10 + (uint64_t)(t->text[i] - '0');
		else
			v = UINT64_MAX;
	}
	*out = v;

	return true;
}

static bool od_ol1_is(const struct od_ol1_token *t, const char *name)
{
	return t->len == strlen(name) && !memcmp(t->text, name, t->len);
}

static bool od_ol1_next(const char **at, const char *end,
			struct od_ol1_token *t)
{
	if (*at == end || **at != ' ')
		return false;

	t->text = ++*at;
	while (*at != end && **at != ' ')
		++*at;
	t->len = (size_t)(*at - t->text);

	return true;
}

static bool od_ol1_parse(const char *line, size_t len,
			 struct od_ol1_request *rq)
{
	const char *at = line + OD_OL1_PREFIX_LEN - 1;
	const char *end;
	struct od_ol1_token session;
	struct od_ol1_token id;
	struct od_ol1_token extra;
	char crc[OD_OL1_CRC_LEN];
	uint64_t number;

	if (len < OD_OL1_PREFIX_LEN + OD_OL1_CRC_LEN + 1)
		return false;
	end = line + len - OD_OL1_CRC_LEN - 1;
	if (*end != ' ')
		return false;
	od_ol1_crc(crc, line, (size_t)(end - line));
	if (memcmp(crc, end + 1, sizeof(crc)))
		return false;

	if (memcmp(line, OD_OL1_PREFIX, OD_OL1_PREFIX_LEN) ||
	    !od_ol1_next(&at, end, &session) ||
	    session.len != OD_OL1_SESSION_LEN ||
	    !od_ol1_is_hex(session.text, session.len) ||
	    !od_ol1_next(&at, end, &id) || !od_ol1_number(&id, &number) ||
	    number > UINT32_MAX || !od_ol1_next(&at, end, &rq->command))
		return false;

	rq->session = session.text;
	rq->id = (uint32_t)number;
	rq->argc = 0;
	while (at != end)
		if (od_ol1_next(&at, end, rq->argc < 2 ? &rq->args[rq->argc] :
							 &extra))
			rq->argc++;

	return true;
}

static void od_ol1_put(struct od_ol1_reply *r, const char *text, size_t len)
{
	if (len > OD_OL1_ANSWER_SIZE - r->len)
		len = OD_OL1_ANSWER_SIZE - r->len;
	memcpy(r->text + r->len, text, len);
	r->len += len;
}

static void od_ol1_puts(struct od_ol1_reply *r, const char *text)
{
	od_ol1_put(r, text, strlen(text));
}

static void od_ol1_putu(struct od_ol1_reply *r, uint32_t v)
{
	char text[12];

	snprintf(text, sizeof(text), "%u", (unsigned int)v);
	od_ol1_puts(r, text);
}

static void od_ol1_begin(struct od_ol1_reply *r, char *text,
			 const struct od_ol1_request *rq)
{
	r->text = text;
	r->len = 0;
	od_ol1_puts(r, "OL1 ");
	od_ol1_put(r, rq->session, OD_OL1_SESSION_LEN);
	od_ol1_puts(r, " ");
	od_ol1_putu(r, rq->id);
	od_ol1_puts(r, " ");
}

static void od_ol1_end(struct od_ol1_reply *r)
{
	char crc[OD_OL1_CRC_LEN];

	od_ol1_crc(crc, r->text, r->len);
	od_ol1_puts(r, " ");
	od_ol1_put(r, crc, sizeof(crc));
	od_ol1_puts(r, "\n");
}

static void od_ol1_send(struct od_ol1 *o, const char *text, size_t len)
{
	o->setup.ops->send(o->setup.ctx, text, len);
}

static void od_ol1_refuse(struct od_ol1 *o, const struct od_ol1_request *rq,
			  const char *code)
{
	char text[OD_OL1_ANSWER_SIZE];
	struct od_ol1_reply r;

	od_ol1_begin(&r, text, rq);
	od_ol1_puts(&r, "ERR ");
	od_ol1_puts(&r, code);
	od_ol1_end(&r);
	od_ol1_send(o, r.text, r.len);
}

static void od_ol1_error(struct od_ol1_reply *r, const char *code)
{
	od_ol1_puts(r, "ERR ");
	od_ol1_puts(r, code);
}

static void od_ol1_error_offset(const struct od_ol1 *o, struct od_ol1_reply *r)
{
	od_ol1_error(r, "OFFSET ");
	od_ol1_putu(r, o->next);
}

static void od_ol1_put_state(const struct od_ol1 *o, struct od_ol1_reply *r)
{
	switch (o->state) {
	case OD_OL1_EMPTY:
		od_ol1_puts(r, "empty");
		break;
	case OD_OL1_LOADING:
		od_ol1_puts(r, "loading");
		break;
	case OD_OL1_READY:
		od_ol1_puts(r, "ready:");
		od_ol1_put(r, o->sha256, sizeof(o->sha256));
		break;
	case OD_OL1_BOOTING:
		od_ol1_puts(r, "booting");
		break;
	case OD_OL1_FAILED:
		od_ol1_puts(r, "failed");
		break;
	}
}

static void od_ol1_put_dryrun(const struct od_ol1 *o, struct od_ol1_reply *r)
{
	const char *c;

	if (o->nand == OD_OL1_NAND_UNTOUCHED) {
		od_ol1_puts(r, "-");
		return;
	}
	if (!o->fields[0]) {
		od_ol1_puts(r, "failed");
		return;
	}
	for (c = o->fields; *c; c++)
		od_ol1_put(r, *c == ' ' ? "," : c, 1);
}

static void od_ol1_hello(struct od_ol1 *o, struct od_ol1_reply *r)
{
	od_ol1_puts(r, "OK boot=");
	od_ol1_puts(r, o->boot);
	od_ol1_puts(r, " product=cannoli build=");
	od_ol1_puts(r, o->setup.build);
	od_ol1_puts(r, " el=3 max=");
	od_ol1_putu(r, o->setup.max);
	od_ol1_puts(r, " line=");
	od_ol1_putu(r, o->setup.line);
	od_ol1_puts(r, " state=");
	od_ol1_put_state(o, r);
	od_ol1_puts(r, " nand=");
	od_ol1_puts(r, od_ol1_nand_names[o->nand]);
	od_ol1_puts(r, " dryrun=");
	od_ol1_put_dryrun(o, r);
}

static bool od_ol1_is_sha256(const struct od_ol1_token *t)
{
	return t->len == OD_OL1_SHA256_HEX && od_ol1_is_hex(t->text, t->len);
}

static void od_ol1_load(struct od_ol1 *o, const struct od_ol1_request *rq,
			struct od_ol1_reply *r)
{
	uint64_t size;

	if (rq->argc != 2 || !od_ol1_number(&rq->args[0], &size) ||
	    !od_ol1_is_sha256(&rq->args[1])) {
		od_ol1_error(r, "ARGS");
	} else if (o->nand != OD_OL1_NAND_UNTOUCHED) {
		od_ol1_error(r, "POWER");
	} else if (o->state == OD_OL1_BOOTING) {
		od_ol1_error(r, "STATE");
	} else if (!size || size > o->setup.max) {
		od_ol1_error(r, "SIZE");
	} else {
		o->state = OD_OL1_LOADING;
		o->size = (uint32_t)size;
		o->next = 0;
		memcpy(o->sha256, rq->args[1].text, sizeof(o->sha256));
		od_ol1_puts(r, "OK 0");
	}
}

static int od_ol1_sextet(char c)
{
	if (c >= 'A' && c <= 'Z')
		return c - 'A';
	if (c >= 'a' && c <= 'z')
		return c - 'a' + 26;
	if (c >= '0' && c <= '9')
		return c - '0' + 52;
	if (c == '+')
		return 62;
	if (c == '/')
		return 63;

	return -1;
}

static bool od_ol1_base64_size(const struct od_ol1_token *t, size_t *out)
{
	size_t digits = t->len;
	size_t i;

	*out = 0;
	if (t->len % 4)
		return false;
	while (digits && t->len - digits < 2 && t->text[digits - 1] == '=')
		digits--;
	for (i = 0; i < digits; i++)
		if (od_ol1_sextet(t->text[i]) < 0)
			return false;
	if (digits % 4 == 3 && (od_ol1_sextet(t->text[digits - 1]) & 3))
		return false;
	if (digits % 4 == 2 && (od_ol1_sextet(t->text[digits - 1]) & 15))
		return false;
	*out = digits / 4 * 3 + (digits % 4 ? digits % 4 - 1 : 0);

	return true;
}

static void od_ol1_base64(uint8_t *out, size_t size, const char *text)
{
	uint32_t bits = 0;
	unsigned int have = 0;

	while (size) {
		bits = bits << 6 | (uint32_t)od_ol1_sextet(*text++);
		have += 6;
		if (have < 8)
			continue;
		have -= 8;
		*out++ = (uint8_t)(bits >> have);
		size--;
	}
}

static void od_ol1_data(struct od_ol1 *o, const struct od_ol1_request *rq,
			struct od_ol1_reply *r)
{
	uint64_t offset;
	size_t size;

	if (rq->argc != 2 || !od_ol1_number(&rq->args[0], &offset)) {
		od_ol1_error(r, "ARGS");
	} else if (o->state != OD_OL1_LOADING) {
		od_ol1_error(r, "STATE");
	} else if (offset != o->next) {
		od_ol1_error_offset(o, r);
	} else if (!od_ol1_base64_size(&rq->args[1], &size)) {
		od_ol1_error(r, "DATA");
	} else if (!size || size > o->size - o->next) {
		od_ol1_error(r, "SIZE");
	} else {
		od_ol1_base64(o->setup.image + o->next, size, rq->args[1].text);
		o->next += (uint32_t)size;
		od_ol1_puts(r, "OK ");
		od_ol1_putu(r, o->next);
	}
}

static void od_ol1_check(struct od_ol1 *o, const struct od_ol1_request *rq,
			 struct od_ol1_reply *r)
{
	uint8_t digest[OD_OL1_SHA256_LEN];
	char hex[OD_OL1_SHA256_HEX];

	if (rq->argc) {
		od_ol1_error(r, "ARGS");
		return;
	}
	if ((o->state != OD_OL1_LOADING && o->state != OD_OL1_READY) ||
	    o->next != o->size) {
		od_ol1_error(r, "STATE");
		return;
	}

	o->setup.ops->sha256(o->setup.ctx, o->setup.image, o->size, digest);
	od_ol1_hex(hex, digest, sizeof(digest));
	if (memcmp(hex, o->sha256, sizeof(hex))) {
		o->state = OD_OL1_FAILED;
		od_ol1_error(r, "HASH");
		return;
	}
	o->state = OD_OL1_READY;
	od_ol1_puts(r, "OK ");
	od_ol1_put(r, hex, sizeof(hex));
}

static void od_ol1_boot(struct od_ol1 *o, const struct od_ol1_request *rq,
			struct od_ol1_reply *r)
{
	if (rq->argc != 1 || !od_ol1_is_sha256(&rq->args[0])) {
		od_ol1_error(r, "ARGS");
	} else if (o->nand != OD_OL1_NAND_UNTOUCHED) {
		od_ol1_error(r, "POWER");
	} else if (o->state != OD_OL1_READY) {
		od_ol1_error(r, "STATE");
	} else if (memcmp(rq->args[0].text, o->sha256, sizeof(o->sha256))) {
		od_ol1_error(r, "HASH");
	} else if (!o->setup.ops->bootable(o->setup.ctx, o->setup.image,
					   o->size)) {
		o->state = OD_OL1_FAILED;
		od_ol1_error(r, "BOOT");
	} else {
		o->state = OD_OL1_BOOTING;
		od_ol1_puts(r, "OK");
	}
}

static bool od_ol1_fields_fit(const char *fields)
{
	const char *c;

	for (c = fields; c < fields + OD_OL1_FIELDS_MAX && *c; c++)
		if (*c < ' ' || *c > '~' || *c == ',')
			return false;

	return c != fields && c < fields + OD_OL1_FIELDS_MAX;
}

static void od_ol1_dryrun(struct od_ol1 *o, const struct od_ol1_request *rq,
			  struct od_ol1_reply *r)
{
	if (rq->argc) {
		od_ol1_error(r, "ARGS");
		return;
	}
	if (o->state == OD_OL1_BOOTING) {
		od_ol1_error(r, "STATE");
		return;
	}

	if (o->nand == OD_OL1_NAND_UNTOUCHED) {
		o->nand = OD_OL1_NAND_BUSY;
		if (!o->setup.ops->dryrun(o->setup.ctx, o->fields,
					  sizeof(o->fields)) ||
		    !od_ol1_fields_fit(o->fields))
			o->fields[0] = '\0';
		o->nand = OD_OL1_NAND_READ;
	}
	if (!o->fields[0]) {
		od_ol1_error(r, "POWER");
		return;
	}
	od_ol1_puts(r, "OK ");
	od_ol1_puts(r, o->fields);
}

static void od_ol1_open(struct od_ol1 *o, const char *session)
{
	memcpy(o->session, session, sizeof(o->session));
	o->open = true;
	if (o->state == OD_OL1_LOADING)
		o->state = OD_OL1_EMPTY;
}

static void od_ol1_execute(struct od_ol1 *o, const struct od_ol1_request *rq)
{
	struct od_ol1_reply r;

	od_ol1_begin(&r, o->answer, rq);
	if (od_ol1_is(&rq->command, "HELLO"))
		od_ol1_hello(o, &r);
	else if (od_ol1_is(&rq->command, "LOAD"))
		od_ol1_load(o, rq, &r);
	else if (od_ol1_is(&rq->command, "DATA"))
		od_ol1_data(o, rq, &r);
	else if (od_ol1_is(&rq->command, "CHECK"))
		od_ol1_check(o, rq, &r);
	else if (od_ol1_is(&rq->command, "BOOT"))
		od_ol1_boot(o, rq, &r);
	else if (od_ol1_is(&rq->command, "DRYRUN"))
		od_ol1_dryrun(o, rq, &r);
	else
		od_ol1_error(&r, "COMMAND");
	od_ol1_end(&r);
	o->answer_len = r.len;
	od_ol1_send(o, o->answer, o->answer_len);
}

static void od_ol1_line(struct od_ol1 *o, size_t len)
{
	struct od_ol1_request rq;
	char *line = o->line;
	bool hello;

	if (!od_ol1_parse(line, len, &rq))
		return;
	hello = od_ol1_is(&rq.command, "HELLO");

	if (o->open && !memcmp(rq.session, o->session, sizeof(o->session))) {
		if (rq.id == o->id && len == o->last_len &&
		    !memcmp(line, o->last, len)) {
			od_ol1_send(o, o->answer, o->answer_len);
			return;
		}
		if (hello || o->id == UINT32_MAX || rq.id != o->id + 1) {
			od_ol1_refuse(o, &rq, "ID");
			return;
		}
	} else if (!hello) {
		od_ol1_refuse(o, &rq, "SESSION");
		return;
	} else if (rq.id != 1) {
		od_ol1_refuse(o, &rq, "ID");
		return;
	} else if (rq.argc) {
		od_ol1_refuse(o, &rq, "ARGS");
		return;
	} else {
		od_ol1_open(o, rq.session);
	}

	o->id = rq.id;
	o->line = o->last;
	o->last = line;
	o->last_len = len;
	od_ol1_execute(o, &rq);
}

void od_ol1_input(struct od_ol1 *o, const uint8_t *data, size_t len)
{
	size_t i;

	for (i = 0; i < len; i++) {
		if (data[i] == '\n') {
			size_t fill = o->fill;
			bool skip = o->skip;

			o->fill = 0;
			o->skip = false;
			if (!skip)
				od_ol1_line(o, fill);
		} else if (data[i] < ' ' || data[i] > '~' ||
			   o->fill == o->setup.line - 1) {
			o->skip = true;
		} else if (!o->skip) {
			o->line[o->fill++] = (char)data[i];
		}
	}
}

uint32_t od_ol1_boot_size(const struct od_ol1 *o)
{
	return o->state == OD_OL1_BOOTING ? o->size : 0;
}

static void od_ol1_le(uint8_t *out, uint64_t v, size_t len)
{
	size_t i;

	for (i = 0; i < len; i++)
		out[i] = (uint8_t)(v >> (8 * i));
}

static void od_ol1_boot_id(struct od_ol1 *o)
{
	const struct od_ol1_setup *s = &o->setup;
	uint8_t input[OD_OL1_BOOT_INPUT];
	uint8_t digest[OD_OL1_SHA256_LEN];

	memcpy(input, OD_OL1_BOOT_TAG, OD_OL1_BOOT_TAG_LEN);
	od_ol1_le(input + OD_OL1_BOOT_TAG_LEN, s->reset_ticks, 8);
	od_ol1_le(input + OD_OL1_BOOT_TAG_LEN + 8, s->config_ticks, 8);
	od_ol1_le(input + OD_OL1_BOOT_TAG_LEN + 16, s->starts, 4);
	s->ops->sha256(s->ctx, input, sizeof(input), digest);
	od_ol1_hex(o->boot, digest, OD_OL1_BOOT_LEN / 2);
}

static bool od_ol1_build_fits(const char *build)
{
	size_t len = strlen(build);
	size_t i;

	for (i = 0; i < len; i++)
		if (build[i] <= ' ' || build[i] > '~')
			return false;

	return len && len <= OD_OL1_BUILD_MAX;
}

bool od_ol1_init(struct od_ol1 *o, const struct od_ol1_setup *setup)
{
	memset(o, 0, sizeof(*o));
	if (setup->el != 3 || setup->max < OD_OL1_IMAGE_MIN ||
	    setup->line < OD_OL1_LINE_MIN ||
	    setup->line > setup->lines_size / 2 ||
	    !od_ol1_build_fits(setup->build))
		return false;

	o->setup = *setup;
	o->line = setup->lines;
	o->last = setup->lines + setup->line;
	od_ol1_boot_id(o);

	return true;
}
