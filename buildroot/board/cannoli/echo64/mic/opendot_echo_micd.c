/* SPDX-License-Identifier: GPL-2.0-only */
#define _GNU_SOURCE
#include "echo_mic_dsp.h"
#include "echo_mic_flushlock.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/capability.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <unistd.h>

#define EXIT_USAGE 64
#define EXIT_PROTOCOL 65
#define EXIT_INTERNAL 70
#define EXIT_IO 74
#define EXIT_REFUSED 77

#define CHANNEL 0
#define VERSION 1u
#define STALL_SECONDS 10u
#define STACK_SCRUB_BYTES (512u * 1024u)
#define GROUPS_MAX 65536

#define HEADER_BYTES 24u
#define CRC_OFFSET 20u
#define FRAMES 1920u
#define MICS 3u
#define REFS 2u
#define RAW_CHANNELS (MICS + REFS)
#define CLEAN 320u
#define MICS_BYTES (FRAMES * MICS * 4u)
#define REFS_BYTES (FRAMES * REFS * 4u)
#define CLEAN_BYTES (CLEAN * 2u)

enum kind {
	AUDIO_PCM = 1,
	REF_PCM = 2,
	MUTE_RESET = 3,
	PING = 4,
	PONG = 5,
};

struct header {
	uint8_t kind;
	uint32_t length;
	uint64_t sequence;
	uint32_t crc;
};

static const uint8_t MAGIC[4] = {'O', 'D', 'M', 'I'};

static uint32_t crc_table[256];
static echo_mic_decim_t decimator;
static uint8_t head[HEADER_BYTES];
static uint8_t payload[MICS_BYTES];
static uint8_t reply[HEADER_BYTES + CLEAN_BYTES];
static int32_t raw[FRAMES * RAW_CHANNELS];
static double mics[CLEAN * MICS];
static double reference[CLEAN];
static int16_t clean[CLEAN];
static bool reference_valid;

#if defined(__SANITIZE_ADDRESS__)
const char *__asan_default_options(void);
const char *__asan_default_options(void)
{
	return "detect_leaks=0";
}
#endif

static void crc_init(void)
{
	for (uint32_t i = 0; i < 256u; i++) {
		uint32_t c = i;
		for (int k = 0; k < 8; k++)
			c = (c & 1u) ? 0xEDB88320u ^ (c >> 1) : c >> 1;
		crc_table[i] = c;
	}
}

static uint32_t crc_update(uint32_t crc, const uint8_t *data, size_t len)
{
	for (size_t i = 0; i < len; i++)
		crc = crc_table[(crc ^ data[i]) & 0xFFu] ^ (crc >> 8);
	return crc;
}

static uint32_t frame_crc(const uint8_t *header, const uint8_t *body, size_t len)
{
	uint32_t crc = crc_update(0xFFFFFFFFu, header, CRC_OFFSET);
	return ~crc_update(crc, body, len);
}

static uint32_t get32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static uint64_t get64(const uint8_t *p)
{
	return (uint64_t)get32(p) | (uint64_t)get32(p + 4) << 32;
}

static void put32(uint8_t *p, uint32_t v)
{
	for (int i = 0; i < 4; i++)
		p[i] = (uint8_t)(v >> (8 * i));
}

static void put64(uint8_t *p, uint64_t v)
{
	put32(p, (uint32_t)v);
	put32(p + 4, (uint32_t)(v >> 32));
}

static __attribute__((noinline)) void scrub_stack(void)
{
	uint8_t area[STACK_SCRUB_BYTES];
	explicit_bzero(area, sizeof(area));
}

static int engine_start(void)
{
	if (echo_mic_fl_init(ECHO_MIC_BOARD_CANNOLI) != 0)
		return -1;
	echo_mic_decim_init(&decimator, 96000u);
	echo_mic_decim_reset(&decimator);
	return 0;
}

static int engine_reset(void)
{
	explicit_bzero(payload, sizeof(payload));
	explicit_bzero(reply, sizeof(reply));
	explicit_bzero(raw, sizeof(raw));
	explicit_bzero(mics, sizeof(mics));
	explicit_bzero(reference, sizeof(reference));
	explicit_bzero(clean, sizeof(clean));
	reference_valid = false;
	scrub_stack();
	return engine_start();
}

static bool has_root_group(void)
{
	static gid_t groups[GROUPS_MAX];
	int n = getgroups(GROUPS_MAX, groups);
	if (n < 0)
		return true;
	for (int i = 0; i < n; i++)
		if (groups[i] == 0)
			return true;
	return false;
}

static bool has_capability(void)
{
	struct __user_cap_header_struct h = {.version = _LINUX_CAPABILITY_VERSION_3, .pid = 0};
	struct __user_cap_data_struct d[_LINUX_CAPABILITY_U32S_3];
	memset(d, 0, sizeof(d));
	if (syscall(SYS_capget, &h, d) != 0)
		return true;
	for (int i = 0; i < _LINUX_CAPABILITY_U32S_3; i++)
		if ((d[i].permitted | d[i].effective | d[i].inheritable) != 0u)
			return true;
	return false;
}

static bool privileged(void)
{
	uid_t ruid, euid, suid;
	gid_t rgid, egid, sgid;
	if (getresuid(&ruid, &euid, &suid) != 0 || getresgid(&rgid, &egid, &sgid) != 0)
		return true;
	return ruid == 0 || euid == 0 || suid == 0 || rgid == 0 || egid == 0 || sgid == 0 ||
	       has_root_group() || has_capability();
}

static int close_others(void)
{
	if (syscall(SYS_close_range, 3u, ~0u, 0u) == 0)
		return 0;
	if (errno != ENOSYS)
		return -1;
	long limit = sysconf(_SC_OPEN_MAX);
	if (limit < 0 || limit > 1048576)
		return -1;
	for (int fd = 3; fd < limit; fd++)
		close(fd);
	return 0;
}

static int confine(void)
{
	const struct rlimit none = {0, 0};
	const struct rlimit one = {1, 1};
	if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 || prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0)
		return -1;
	if (setrlimit(RLIMIT_CORE, &none) != 0 || close_others() != 0)
		return -1;
	if (setrlimit(RLIMIT_NOFILE, &one) != 0)
		return -1;
	int fd = open("/dev/null", O_RDONLY | O_CLOEXEC);
	if (fd >= 0) {
		close(fd);
		return -1;
	}
	return errno == EMFILE ? 0 : -1;
}

static bool is_stream_socket(void)
{
	int domain = 0, type = 0;
	socklen_t len = sizeof(domain);
	if (getsockopt(CHANNEL, SOL_SOCKET, SO_DOMAIN, &domain, &len) != 0)
		return false;
	len = sizeof(type);
	if (getsockopt(CHANNEL, SOL_SOCKET, SO_TYPE, &type, &len) != 0)
		return false;
	return domain == AF_UNIX && type == SOCK_STREAM;
}

static int receive(uint8_t *out, size_t len, bool *ended)
{
	size_t done = 0;
	while (done < len) {
		ssize_t n = recv(CHANNEL, out + done, len - done, 0);
		if (n > 0) {
			if (done == 0 && ended != NULL)
				alarm(STALL_SECONDS);
			done += (size_t)n;
			continue;
		}
		if (n < 0 && errno == EINTR)
			continue;
		if (n == 0 && done == 0 && ended != NULL) {
			*ended = true;
			return 0;
		}
		return n == 0 ? EXIT_PROTOCOL : EXIT_IO;
	}
	return 0;
}

static int transmit(uint8_t kind, uint64_t sequence, size_t len)
{
	memset(reply, 0, HEADER_BYTES);
	memcpy(reply, MAGIC, sizeof(MAGIC));
	reply[4] = VERSION;
	reply[5] = kind;
	put32(reply + 8, (uint32_t)len);
	put64(reply + 12, sequence);
	put32(reply + CRC_OFFSET, frame_crc(reply, reply + HEADER_BYTES, len));
	size_t done = 0, total = HEADER_BYTES + len;
	while (done < total) {
		ssize_t n = send(CHANNEL, reply + done, total - done, MSG_NOSIGNAL);
		if (n > 0)
			done += (size_t)n;
		else if (n == 0 || errno != EINTR)
			return EXIT_IO;
	}
	return 0;
}

static bool parse(struct header *h)
{
	if (memcmp(head, MAGIC, sizeof(MAGIC)) != 0 || head[4] != VERSION)
		return false;
	if (head[6] != 0 || head[7] != 0)
		return false;
	h->kind = head[5];
	h->length = get32(head + 8);
	h->sequence = get64(head + 12);
	h->crc = get32(head + CRC_OFFSET);
	switch (h->kind) {
	case AUDIO_PCM:
		return h->length == MICS_BYTES;
	case REF_PCM:
		return h->length == REFS_BYTES;
	case MUTE_RESET:
	case PING:
		return h->length == 0;
	default:
		return false;
	}
}

static void take(size_t offset, size_t channels)
{
	const uint8_t *p = payload;
	for (size_t f = 0; f < FRAMES; f++)
		for (size_t c = 0; c < channels; c++, p += 4)
			raw[f * RAW_CHANNELS + offset + c] = (int32_t)get32(p);
}

static int process(uint64_t sequence)
{
	const echo_mic_fl_ctrl_t control = {
		.aec_adapt = 1,
		.leveling = 1,
		.slot_disable_mask = (1u << ECHO_MIC_WAKE_SLOTS) - 1u,
	};
	echo_mic_fl_out_t meta;
	take(0, MICS);
	if (!reference_valid)
		for (size_t f = 0; f < FRAMES; f++)
			for (size_t c = 0; c < REFS; c++)
				raw[f * RAW_CHANNELS + MICS + c] = 0;
	echo_mic_decim_process(&decimator, raw, FRAMES, mics, reference);
	echo_mic_fl_process(mics, reference, reference_valid, &control, clean, &meta);
	reference_valid = false;
	for (size_t i = 0; i < CLEAN; i++) {
		uint16_t v = (uint16_t)clean[i];
		reply[HEADER_BYTES + 2u * i] = (uint8_t)v;
		reply[HEADER_BYTES + 2u * i + 1u] = (uint8_t)(v >> 8);
	}
	return transmit(AUDIO_PCM, sequence, CLEAN_BYTES);
}

static int dispatch(const struct header *h)
{
	if (reference_valid && h->kind != AUDIO_PCM)
		return EXIT_PROTOCOL;
	switch (h->kind) {
	case AUDIO_PCM:
		return process(h->sequence);
	case REF_PCM:
		take(MICS, REFS);
		reference_valid = true;
		return 0;
	case MUTE_RESET:
		if (engine_reset() != 0)
			return EXIT_INTERNAL;
		return transmit(MUTE_RESET, h->sequence, 0);
	case PING:
		return transmit(PONG, h->sequence, 0);
	default:
		return EXIT_PROTOCOL;
	}
}

static int serve(void)
{
	uint64_t expected = 1;
	for (;;) {
		struct header h;
		bool ended = false;
		int rc = receive(head, HEADER_BYTES, &ended);
		if (ended || rc != 0)
			return rc;
		if (!parse(&h) || h.sequence != expected)
			return EXIT_PROTOCOL;
		rc = receive(payload, h.length, NULL);
		if (rc != 0)
			return rc;
		if (frame_crc(head, payload, h.length) != h.crc)
			return EXIT_PROTOCOL;
		rc = dispatch(&h);
		if (rc != 0)
			return rc;
		alarm(0);
		expected++;
	}
}

int main(int argc, char **argv)
{
	(void)argv;
	if (argc != 1 || !is_stream_socket()) {
		fputs("echo-micd: started only by OpenDot's mic-ipc client, socket on descriptor 0\n",
		      stderr);
		return EXIT_USAGE;
	}
	if (privileged()) {
		fputs("echo-micd: refuses to run with root identity, groups or capabilities\n", stderr);
		return EXIT_REFUSED;
	}
	if (confine() != 0) {
		fputs("echo-micd: cannot drop access to files\n", stderr);
		return EXIT_INTERNAL;
	}
	crc_init();
	if (engine_start() != 0)
		return EXIT_INTERNAL;
	int rc = serve();
	if (engine_reset() != 0 && rc == 0)
		rc = EXIT_INTERNAL;
	return rc;
}
