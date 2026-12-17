<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
# sine

<!-- awva_docs: generated from the engine's EngineInfo (sdk/tools/awva_docs.cpp); run it to update, don't edit -->

**the minimal example engine: one sine per voice, level from pressure; timbre and pressure add harmonics, pressure a vibrato**

Header `dsp/include/awva/voice_sine.h`, traits `dsp/include/awva/engines/sine.h`, component id `com.sorbet-ai.awva.sine`.

## Inputs

| input | control | from MIDI |
|---|---|---|
| note | `note`, the pitch in semitones (69 = A4), bends included | the note number, plus the channel's pitch bend (MPE) or the note's own pitch (MIDI 2.0) |
| pressure | `pressure`, 0 released .. 1 MIDI 2.0's full scale (engines take up to 1.5) | MPE: channel pressure of the note's channel; MIDI 1.0: poly or channel pressure; MIDI 2.0: Poly Pressure (full scale = 1) |
| timbre | `timbre`, -1 .. 1 | MPE: CC74 of the note's channel; MIDI 1.0: CC74 (64 = 0) or CC1; MIDI 2.0: Registered Per-Note Controller 74, CC74 (bipolar) |

An input not listed makes no difference to the sound; each listed one changes it in at least one preset (the contract suite checks both). What each does in this engine: "Playing" below. MIDI in detail: [Playing with MIDI 2.0 and MPE](../midi.md).

## Presets

None: the parameters are the sound.

## Hero parameters

`harm`, `pbright`, `pvib`, `vibhz`

## Parameters

Default: the value after `init()`. The id is the component ABI's (FNV-1a 32 of the name). Label, icon and what it does: the parameter's text for people (`param_text/sine.json`; the icons: [Parameter icons](../icons.md)).

| id | name | label | icon | group | min | max | default | kind | what it does |
|---|---|---|---|---|---|---|---|---|---|
| `edc36a07` | `harm` | Timbre harmonics | `overtone+timbre` | expression | 0 | 1 | 0.7 | continuous | How rich timbre makes the note: none at the bottom of timbre, this much at the top, towards a soft sawtooth; 0 is a pure sine. Range 0 to 1. |
| `088d5ed3` | `pbright` | Pressure brightness | `tone+press` | expression | 0 | 1 | 0.4 | continuous | How much richer the note gets as you press harder while holding; 0 is off. Range 0 to 1. |
| `2eec5d3c` | `pvib` | Pressure vibrato | `vibrato+press` | expression | 0 | 50 | 20 | continuous | The note's own vibrato as you press harder while holding, in cents at full pressure; 0 is off. Range 0 to 50 cents. |
| `00e4cc90` | `vibhz` | Vibrato speed | `vibrato+rate` | expression | 1 | 12 | 5.5 | continuous | How fast the pressure vibrato wavers. Range 1 to 12 Hz. |

## Cost and memory

| | |
|---|---|
| voices | up to 16 |
| channels | 1 (mono) |
| CPU | 16.25 instructions a voice and frame (Cortex-M7 (FPv5-D16), gcc -O3, instructions counted under QEMU: 10 voices at 48 kHz, the engine's worst preset) |
| tail | silent and idle within 1 s of the last release |
| hot (the engine object) | 1.17578 KB (1204 bytes) (on a 64-bit host) |
| stream (StreamMemory) | none |
| bulk (BulkMemory) | none |

<!-- awva_docs: end -->

## How it works

The minimal example engine: one sine per voice whose amplitude follows pressure. It shows the engine contract and the patterns that matter on a Cortex-M7: block-rate coefficients with per-sample multiply-adds, no libm at all (polynomial cos/sin), per-voice state in locals during the sample loop, and a plain-data engine object.

## Playing

The controls are the engine's inputs above ([MIDI 2.0 and MPE](../midi.md)).

- **pressure** (`pressure`: MIDI 2.0's Poly Pressure, MPE's channel pressure): the amplitude (smoothed over about 5 ms). From a light hold (0.35) to full pressure it also adds harmonics (`pbright`) and the note's own vibrato (`pvib` cents at full pressure, with the square of the pressure, at `vibhz`).
- **timbre** (`timbre`: MIDI 2.0's Registered Per-Note Controller 74, MPE's CC74): how rich the note is: a pure sine at -1, `harm`/2 at the centre, `harm` at +1. The harmonics are the 2nd to the 5th, at levels r^(n-1)/n (r = 1 is a soft sawtooth), and they fade out below the Nyquist frequency.
- **pitch bend** (`pitch`): each note bends on its own.
- `harm`, `pbright` and `pvib` are in the expression group; with all three at 0 the engine is the plain sine, exactly.
