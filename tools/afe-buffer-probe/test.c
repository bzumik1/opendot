#include <errno.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define __iomem
#define __force
#define GFP_KERNEL 0
#define PREALLOC (256 * 1024)
#define SRAM 4096

typedef int32_t s32;

enum { SNDRV_PCM_STREAM_PLAYBACK, SNDRV_PCM_STREAM_CAPTURE };
enum { SNDRV_DMA_TYPE_UNKNOWN, SNDRV_DMA_TYPE_DEV = 2 };

struct mutex {
	int held;
};
struct device {
	int unused;
};
struct snd_card {
	int number;
};
struct snd_pcm {
	struct snd_card *card;
	int device;
	const char *name;
};
struct snd_dma_buffer {
	struct {
		int type;
		struct device *dev;
	} dev;
	unsigned char *area;
	uint64_t addr;
	size_t bytes;
};
struct snd_pcm_runtime {
	unsigned char *dma_area;
	uint64_t dma_addr;
	size_t dma_bytes;
	struct snd_dma_buffer *dma_buffer_p;
};
struct snd_pcm_substream {
	struct snd_pcm *pcm;
	int stream, number;
	struct snd_dma_buffer dma_buffer;
	size_t dma_max;
	struct snd_pcm_runtime *runtime;
	int dai;
};
struct snd_pcm_hw_params {
	size_t bytes;
};
struct mtk_base_memif_data {
	const char *name;
};
struct mtk_base_afe_memif {
	const struct mtk_base_memif_data *data;
};
struct mtk_base_afe {
	struct device *dev;
	struct mtk_base_afe_memif *memif;
	void *platform_priv;
};
struct snd_soc_dai {
	int id;
	struct mtk_base_afe *afe;
};
struct snd_soc_pcm_runtime {
	struct snd_soc_dai cpu;
};

#include "data.inc"

struct mt8519_afe_private {
	struct mt8519_fe_dai_data fe_data[3];
	int block_dpidle_ref_cnt;
	struct mutex block_dpidle_mutex;
};

static struct {
	int qos, unbalanced, dirty_frees, live, refuse;
} seen;
static int qos_request;
static struct snd_soc_pcm_runtime rtds[3] = { { { 0, NULL } }, { { 1, NULL } }, { { 2, NULL } } };

#define snd_soc_substream_to_rtd(s) (&rtds[(s)->dai])
#define snd_soc_rtd_to_cpu(rtd, n) (&(rtd)->cpu)
#define snd_soc_dai_get_drvdata(d) ((d)->afe)
#define params_buffer_bytes(p) ((p)->bytes)
#define pr_debug(...) ((void)0)
#define PCM_RUNTIME_CHECK(s) (!(s)->runtime)
#define snd_BUG_ON(x) (x)
#define kzalloc(size, flags) calloc(1, size)
#define kfree free

static void mutex_lock(struct mutex *m)
{
	seen.unbalanced += m->held++;
}

static void mutex_unlock(struct mutex *m)
{
	seen.unbalanced += --m->held;
}

static void cpu_latency_qos_add_request(int *request, int value)
{
	*request = value;
	seen.unbalanced += seen.qos++;
}

static void cpu_latency_qos_remove_request(int *request)
{
	*request = 0;
	seen.unbalanced += --seen.qos != 0;
}

static void dev_info(struct device *dev, const char *format, ...)
{
	(void)dev;
	(void)format;
}

static bool is_filled(const unsigned char *area, size_t bytes, unsigned char value)
{
	for (size_t i = 0; i < bytes; i++)
		if (area[i] != value)
			return false;
	return true;
}

static int do_alloc_pages(struct snd_card *card, int type, struct device *dev,
			  int stream, size_t size, struct snd_dma_buffer *dmab)
{
	(void)card;
	(void)stream;
	if (seen.refuse)
		return -ENOMEM;
	dmab->dev.type = type;
	dmab->dev.dev = dev;
	dmab->area = calloc(1, size);
	dmab->bytes = size;
	seen.live++;
	return 0;
}

static void do_free_pages(struct snd_card *card, struct snd_dma_buffer *dmab)
{
	(void)card;
	seen.dirty_frees += !is_filled(dmab->area, dmab->bytes, 0);
	free(dmab->area);
	seen.live--;
}

int snd_pcm_lib_free_pages(struct snd_pcm_substream *substream);

#include "core.inc"
#include "driver.inc"

static struct device device;
static struct snd_card card;
static struct snd_pcm pcm = { &card, 0, "afe" };
static const struct mtk_base_memif_data names[3] = { { "UL9" }, { "DL2" }, { "UL2" } };
static struct mtk_base_afe_memif memifs[3] = { { &names[0] }, { &names[1] }, { &names[2] } };
static unsigned char areas[3][PREALLOC], sram[SRAM];
static struct mt8519_afe_private priv;
static struct mtk_base_afe afe = { &device, memifs, &priv };
static struct snd_pcm_runtime runtimes[3];
static struct snd_pcm_substream streams[3];
static struct snd_soc_dai dais[3];

enum { MIC, SPEAKER, REFERENCE };

static void reset(void)
{
	memset(&seen, 0, sizeof(seen));
	memset(&priv, 0, sizeof(priv));
	memset(runtimes, 0, sizeof(runtimes));
	memset(areas, 0x5a, sizeof(areas));
	memset(sram, 0x5a, sizeof(sram));
	for (int i = 0; i < 3; i++) {
		streams[i] = (struct snd_pcm_substream) {
			.pcm = &pcm,
			.stream = i == SPEAKER ? SNDRV_PCM_STREAM_PLAYBACK : SNDRV_PCM_STREAM_CAPTURE,
			.dma_buffer = { { SNDRV_DMA_TYPE_DEV, &device }, areas[i], 0x1000, PREALLOC },
			.dma_max = PREALLOC,
			.runtime = &runtimes[i],
			.dai = i,
		};
		dais[i] = (struct snd_soc_dai) { i, &afe };
	}
}

static int hw_params(int i, size_t bytes)
{
	struct snd_pcm_hw_params params = { bytes };

	return mt8519_alloc_dmabuf(&streams[i], &params, &dais[i]);
}

static int hw_free(int i)
{
	return mt8519_free_dmabuf(&streams[i], &dais[i]);
}

static bool released(int i)
{
	return !runtimes[i].dma_area && !runtimes[i].dma_buffer_p && !runtimes[i].dma_bytes;
}

static bool blocks(int count)
{
	return priv.block_dpidle_ref_cnt == count && seen.qos == !!count && !seen.unbalanced;
}

static bool capture_cleared(void)
{
	bool ok = !hw_params(MIC, 30720) && runtimes[MIC].dma_area == areas[MIC] &&
		  is_filled(areas[MIC], PREALLOC, 0x5a);

	return ok && !hw_free(MIC) && released(MIC) && is_filled(areas[MIC], PREALLOC, 0) &&
	       is_filled(areas[REFERENCE], PREALLOC, 0x5a);
}

static bool playback_kept(void)
{
	return !hw_params(SPEAKER, 30720) && !hw_free(SPEAKER) && released(SPEAKER) &&
	       is_filled(areas[SPEAKER], PREALLOC, 0x5a);
}

static bool second_free_touches_nothing(void)
{
	bool ok = !hw_params(MIC, 30720) && !hw_free(MIC);

	memset(areas[MIC], 0x5a, PREALLOC);
	return ok && !hw_free(MIC) && released(MIC) && is_filled(areas[MIC], PREALLOC, 0x5a);
}

static bool capture_cleared_after_smaller_params(void)
{
	bool ok = !hw_params(MIC, PREALLOC) && !hw_params(MIC, 4096) &&
		  runtimes[MIC].dma_bytes == 4096 && is_filled(areas[MIC], PREALLOC, 0x5a);

	return ok && !hw_free(MIC) && released(MIC) && is_filled(areas[MIC], PREALLOC, 0);
}

static bool heap_buffer_cleared(void)
{
	bool ok;

	streams[MIC].dma_buffer.area = NULL;
	streams[MIC].dma_buffer.bytes = 0;
	ok = !hw_params(MIC, 30720) && seen.live == 1;
	memset(runtimes[MIC].dma_area, 0x5a, 30720);
	return ok && !hw_free(MIC) && released(MIC) && !seen.live && !seen.dirty_frees;
}

static bool grown_heap_buffer_cleared(void)
{
	bool ok;

	streams[MIC].dma_buffer.area = NULL;
	streams[MIC].dma_buffer.bytes = 0;
	ok = !hw_params(MIC, 4096) && seen.live == 1;
	memset(runtimes[MIC].dma_area, 0x5a, 4096);
	return ok && !hw_params(MIC, 30720) && runtimes[MIC].dma_bytes == 30720 &&
	       seen.live == 1 && !seen.dirty_frees && !hw_free(MIC) && !seen.live;
}

static bool failed_growth_clears_heap_buffer(void)
{
	bool ok;

	streams[MIC].dma_buffer.area = NULL;
	streams[MIC].dma_buffer.bytes = 0;
	ok = !hw_params(MIC, 4096) && seen.live == 1;
	memset(runtimes[MIC].dma_area, 0x5a, 4096);
	seen.refuse = 1;
	return ok && hw_params(MIC, 30720) == -ENOMEM && released(MIC) && !seen.live &&
	       !seen.dirty_frees && !hw_free(MIC) && blocks(0);
}

static bool growth_clears_preallocated_buffer(void)
{
	bool ok;

	streams[MIC].dma_buffer.bytes = 4096;
	ok = !hw_params(MIC, 4096) && !hw_params(MIC, 30720) &&
	     runtimes[MIC].dma_area != areas[MIC] && is_filled(areas[MIC], 4096, 0);
	return ok && !hw_free(MIC) && !seen.live;
}

static bool failed_growth_clears_preallocated_buffer(void)
{
	bool ok;

	streams[MIC].dma_buffer.bytes = 4096;
	ok = !hw_params(MIC, 4096);
	seen.refuse = 1;
	return ok && hw_params(MIC, 30720) == -ENOMEM && released(MIC) &&
	       is_filled(areas[MIC], 4096, 0) && !hw_free(MIC) && blocks(0);
}

static bool grown_playback_kept(void)
{
	streams[SPEAKER].dma_buffer.bytes = 4096;
	return !hw_params(SPEAKER, 4096) && !hw_params(SPEAKER, 30720) && !hw_free(SPEAKER) &&
	       is_filled(areas[SPEAKER], 4096, 0x5a);
}

static bool one_use_counts_once(void)
{
	return !hw_params(MIC, 30720) && blocks(1) && !hw_params(SPEAKER, 30720) && blocks(2) &&
	       !hw_free(MIC) && blocks(1) && !hw_free(SPEAKER) && blocks(0);
}

static bool params_twice_count_once(void)
{
	return !hw_params(SPEAKER, 30720) && !hw_params(MIC, 30720) && !hw_params(MIC, 4096) &&
	       blocks(2) && !hw_free(MIC) && blocks(1) && !hw_free(SPEAKER) && blocks(0);
}

static bool free_without_params_keeps_other_stream(void)
{
	return !hw_params(MIC, 30720) && !hw_free(SPEAKER) && !hw_free(REFERENCE) && blocks(1) &&
	       !hw_free(MIC) && blocks(0);
}

static bool second_free_keeps_other_stream(void)
{
	return !hw_params(MIC, 30720) && !hw_params(SPEAKER, 30720) && blocks(2) &&
	       !hw_free(SPEAKER) && blocks(1) && !hw_free(SPEAKER) && blocks(1) &&
	       !hw_free(MIC) && blocks(0) && !hw_params(SPEAKER, 30720) && blocks(1) &&
	       !hw_free(SPEAKER) && blocks(0);
}

static bool failed_alloc_takes_nothing(void)
{
	streams[MIC].dma_buffer.area = NULL;
	streams[MIC].dma_buffer.bytes = 0;
	seen.refuse = 1;
	return hw_params(MIC, 30720) == -ENOMEM && blocks(0);
}

static bool sram_is_not_cleared(void)
{
	priv.fe_data[MIC].sram_size = SRAM;
	priv.fe_data[MIC].sram_vir_addr = sram;
	return !hw_params(MIC, SRAM) && runtimes[MIC].dma_area == sram && blocks(0) &&
	       !hw_free(MIC) && released(MIC) && blocks(0) && is_filled(sram, SRAM, 0x5a);
}

static bool sram_after_dram_drops_block_on_free(void)
{
	priv.fe_data[MIC].sram_size = SRAM;
	priv.fe_data[MIC].sram_vir_addr = sram;
	return !hw_params(MIC, 30720) && !hw_params(MIC, SRAM) && blocks(1) && !hw_free(MIC) &&
	       released(MIC) && blocks(0);
}

#define CASE(name) { #name, name }

int main(void)
{
	static const struct {
		const char *name;
		bool (*run)(void);
	} cases[] = {
		CASE(capture_cleared),
		CASE(capture_cleared_after_smaller_params),
		CASE(heap_buffer_cleared),
		CASE(grown_heap_buffer_cleared),
		CASE(failed_growth_clears_heap_buffer),
		CASE(growth_clears_preallocated_buffer),
		CASE(failed_growth_clears_preallocated_buffer),
		CASE(playback_kept),
		CASE(grown_playback_kept),
		CASE(second_free_touches_nothing),
		CASE(one_use_counts_once),
		CASE(params_twice_count_once),
		CASE(free_without_params_keeps_other_stream),
		CASE(second_free_keeps_other_stream),
		CASE(failed_alloc_takes_nothing),
		CASE(sram_is_not_cleared),
		CASE(sram_after_dram_drops_block_on_free),
	};

	for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
		reset();
		if (!cases[i].run())
			puts(cases[i].name);
	}
	return 0;
}
