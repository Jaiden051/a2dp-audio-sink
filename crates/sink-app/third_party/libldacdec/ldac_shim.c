#include <stdlib.h>
#include <string.h>
#include "ldacdec.h"

void *ldac_shim_new(void) {
    ldacdec_t *ctx = (ldacdec_t *)calloc(1, sizeof(ldacdec_t));
    if (!ctx) return NULL;
    ldacdecInit(ctx);
    return ctx;
}

void ldac_shim_reset(void *ptr) {
    ldacdec_t *ctx = (ldacdec_t *)ptr;
    if (!ctx) return;
    memset(ctx, 0, sizeof(ldacdec_t));
    ldacdecInit(ctx);
}

void ldac_shim_free(void *ptr) {
    free(ptr);
}

int ldac_shim_decode(
    void *ptr,
    const uint8_t *data,
    int data_len,
    int16_t *pcm_out,
    int *out_frames,
    int *out_rate,
    int *out_channels,
    int *out_used
) {
    ldacdec_t *ctx = (ldacdec_t *)ptr;
    if (!ctx || !data || data_len < 4 || !pcm_out) return -1;
    if (data[0] != 0xAA) return -2;

    int sr_id = (data[1] >> 5) & 0x07;
    int ch_id = (data[1] >> 3) & 0x03;
    int frame_len = (((data[1] & 0x07) << 6) | (data[2] >> 2)) + 1;
    if (sr_id >= 4 || ch_id >= 3) return -3;
    if (frame_len + 3 > data_len) return -4;

    int used = 0;
    int ret = ldacDecode(ctx, (uint8_t *)data, pcm_out, &used);
    if (ret != 0) return ret;

    if (out_frames) *out_frames = ctx->frame.frameSamples;
    if (out_rate) *out_rate = ldacdecGetSampleRate(ctx);
    if (out_channels) *out_channels = ldacdecGetChannelCount(ctx);
    if (out_used) *out_used = used > 0 ? used : (frame_len + 3);
    return 0;
}
