/*
 * SPDX-FileCopyrightText: 2026 Sorbet AI
 * SPDX-License-Identifier: Apache-2.0
 *
 * The master effects (rust/awva-fx) as a C ABI: what comes after an engine, the same on the board
 * and on a PC. Mono in, stereo out, AWVA_FX_BLOCK frames a call, at the output's scale (nominal
 * +-1, as a component's output): drive, phaser, chorus, tremolo, delay, plate reverb, width, level
 * and a look-ahead limiter (16 frames). The board's firmware links the crate built for its CPU
 * (feature board), a PC's C or C++ program awva-rs (feature abi).
 *
 * The caller owns three regions, as an engine's (nsc.h): hot (the state; read every block), stream
 * (the delay line and the pre-delay) and bulk (the reverb ring), each of its size below at
 * AWVA_FX_ALIGN; any contents (init writes all three). Threads: init, reset, process and set_param
 * on one thread (the audio thread, once it plays); param on any thread once init has returned (the
 * values are atomic words, apart from the state the audio thread works on; no read while an init
 * runs), as nsc.h's any-thread reads.
 *
 *   awva_fx_describe()                 the parameters (nsc_param: ids, names, groups, ranges,
 *                                      defaults, and their words for people: a label and a hover
 *                                      text, no icon; a name is a short code such as "phfb", its
 *                                      label "Phaser feedback") and the heroes (NULL-terminated)
 *   awva_fx_init(hot, stream, bulk, r) from silence at sample rate r, every parameter at its
 *                                      default: 1; 0 for a rate outside 11025 .. 192000 (a
 *                                      component's; nothing written: no effect). Above 48 kHz the
 *                                      effects run at a half or a quarter of r: the same sound
 *   awva_fx_reset(hot)                 back to silence, the parameters kept
 *   awva_fx_process(hot, in, l, r)     one block (l and r distinct; in may be either of them),
 *                                      subnormals flushed inside (as a component's process), the
 *                                      caller's floating-point mode restored
 *   awva_fx_set_param(hot, i, v)       a write by the one rule (NaN ignored, clamped, rounded unless
 *                                      continuous): 1 written, 0 not (NaN, no parameter i); every
 *                                      write is smoothed (~20 ms) by process, except before the
 *                                      first block after init or reset: that block starts at them
 *   awva_fx_param(hot, i)              parameter i's value (0 for no parameter i)
 */
#ifndef AWVA_FX_H_
#define AWVA_FX_H_

#include <stdint.h>
#include "nsc/nsc.h"

#ifdef __cplusplus
extern "C" {
#endif

#define AWVA_FX_BLOCK 32
#define AWVA_FX_HOT_BYTES 6784
#define AWVA_FX_STREAM_BYTES 81920
#define AWVA_FX_BULK_BYTES 65536
#define AWVA_FX_ALIGN 64

typedef struct awva_fx_desc {
	int32_t num_params;
	const nsc_param* params;
	const char* heroes[NSC_MAX_HEROES];
} awva_fx_desc;

const awva_fx_desc* awva_fx_describe(void);
int32_t awva_fx_init(void* hot, void* stream, void* bulk, int32_t sample_rate);
void awva_fx_reset(void* hot);
void awva_fx_process(void* hot, const float* in, float* out_l, float* out_r);
int32_t awva_fx_set_param(void* hot, int32_t index, float value);
float awva_fx_param(const void* hot, int32_t index);

#ifdef __cplusplus
}
#endif

#endif
