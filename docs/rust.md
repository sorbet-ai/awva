<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Engines in Rust

The engines are Rust (`rust/`): sine, reed, modal, va, clarinet, brass, ep, accordion, wind and bowed. The C++ contract (`engine.h`, `adapter.h`, `nsc/shim.h`) stays for an embedded host's own engine (the firmware's strisy), and the tests check it on engines of their own (`sdk/tests/test_engines.h`). An engine in Rust is one `no_std` crate. It builds as an embedded host's board module and as the PC's component, behind the same C ABI (`component/include/nsc/nsc.h`, ABI 9). Hosts can't tell the two kinds apart: they load components.

## The workspace

| crate | what |
|---|---|
| `rust/awva-dsp` | what every engine shares: a voice's and the instrument's controls (`controls.h`), parameters and their write rule (`params.h`), `fastpow2`/`tan0` (`dspmath.h`), the state-variable filter (`svf.h`), a bore's note glide (`note_glide.h`). It also has `sqrt`, `mul_add`, `fmax`, `fmin` and `clamp`. On the Cortex-M7 these are `vsqrt.f32`, `vfma.f32`, `vmaxnm.f32` and `vminnm.f32`; on AArch64 `fsqrt`/`fmadd`, on x86-64 `sqrtss`. Where there is no instruction they are correctly rounded in software, so every target computes the same value. |
| `rust/awva-component` | an engine as an `nsc_component` (the Rust side of `nsc/shim.h`). The `Engine` trait is what an engine gives; `nsc_tables!` and `nsc_component!` make its constant tables. Without the feature `pc` it is the embedded profile: `process_voices` and `load_values`, no MIDI side, no preset files. With `pc` it adds the MIDI side and the preset files. The MIDI side is a port of `ump.h`, `voice_allocator.h`, `mono.h`, `step_pow.h`, `note_mapper.h` and `timed_midi.h`; the preset files are a port of `preset.h`. Both are bit for bit the C++ (`component.UMP in through the component's own MIDI side…` checks it). `factory` reads an engine's factory presets from their files at compile time (`preset.h` `factory`); `conformance` is what the conformance checks allow an engine (`engine.h` `Conformance`) (the checks on every engine as its Rust type are `rust/awva-sdk`'s tests: `tests/engines.rs`). |
| `rust/awva-fx` | the master effects after an engine (drive, phaser, chorus, tremolo, delay, Dattorro plate, width, level, look-ahead limiter: mono in, stereo out), one effect for the board and every host. A firmware links it as a static library (`cargo rustc -p awva-fx --features board --crate-type staticlib --target thumbv7em-none-eabi`) through its C ABI, `component/include/awva_fx.h`; the SDK has the same ABI from `awva-rs` (`sdk::Effect`); the plugins and the app run it through `awva-host` (`host/src/fx.rs`) after the engine. |
| `rust/engines/<name>` | one engine (`awva-<name>`). The feature `module` gives a board module: `nsc_entry` and a panic handler that traps. |
| `rust/awva-rs` | every engine for the PC in one static library, so a program that links several has one copy of `core` |

The crates have no dependencies outside the workspace and allocate nothing. The toolchain is pinned (`rust-toolchain.toml`, the hosts' too), so the board's modules and the PC's libraries of one commit come from one compiler.

## Building

- **The PC.** CMake builds it: `rust/awva_rust.cmake` runs `cargo build -p awva-rs` for the C++ build's target (both of a macOS universal build, joined by `lipo`).
  - `awva_add_component()` gives each component library its `nsc_entry` over one of the engine's profiles: `awva_<name>_full` (the default MIDI tables), `awva_<name>_package` (`AWVA_PACKAGE_MIDI`'s) or `awva_<name>_embedded` (`AWVA_COMPONENT_EMBEDDED`).
  - awva's programs (`rust/awva-sdk`) link every engine's crate and play its components through awva-host. The contract suite (`awva_contract`) plays the embedded profile, and the full one for the checks of its MIDI side.
- **The board.** An embedded host builds it:
  - `cargo rustc -p awva-<name> --release --target thumbv7em-none-eabi --features module --crate-type staticlib`, with `rust/` as the current directory (`.cargo/config.toml`: `target-cpu=cortex-m7`).
  - That target passes floats in core registers, the board's softfp, and uses the FPU inside functions.
  - The firmware links the static library with its own `module.ld` and packs it with the packager `awva-package module` (`rust/awva-package`), as it does a C++ module.
- **Relocations.** LLVM builds addresses with Thumb-2 MOVW/MOVT pairs (rustc has no `-mword-relocations`). The relocation list has a kind for each (`nsc/package.h` `RELOC_MOVW`, `RELOC_MOVT`), carrying the address. The relocator patches the two halves of the instruction, and a halfword may fall in either flash word.

## Writing an engine

1. **Write the crate** `rust/engines/<name>`: copy one (`sine` is the smallest; `bowed` has both memory regions), implement `awva_component::engine::Engine`, and add it to the workspace (`rust/Cargo.toml`, `awva-rs`).
   - Rust never contracts a multiply and an add. Write `mul_add` where a fused one is meant.
   - Write `math::fmax`/`math::fmin`/`math::clamp`, not `f32::max`: LLVM expands `f32::max` with NaN checks wherever it can't prove an operand isn't a signalling NaN, such as a loop's running peak. On the board that is seven instructions instead of one.
   - Use iterators and fixed-size arrays, so the sample loop has no bounds checks. A delay line indexed through a mask is a fixed-size array too.
   - **Voices.** `init` gets 1 ..= `INFO.max_voices` voices (the component refuses any other count), so the engine's own arrays of `max_voices` voices need no check.
   - The parameters' text is generated from `param_text/<name>.json` into `src/param_text.rs` (`cmake -P tools/param_text.cmake`).
   - **Regions.** An engine with a stream or a bulk region names it as `Engine::Stream` or `Engine::Bulk` (a `#[repr(C)]` struct). It keeps the pointer `init` gets: the host's region, the engine's until the next `init`.
   - **Conformance.** What the conformance checks allow it is `Engine::CONFORMANCE`. `nsc_conformance!(Engine, awva_<name>_conformance)` lays it out as engine.h's `Conformance`; the contract suite (`awva_contract`) reads it linked in, and from a component library through its export `awva_conformance()`. The known failures are in `sdk/tests/known_failures.cmake`.
   - **Factory presets.** `cmake -P tools/presets_inc.cmake` lists the files of `presets/<name>` in the crate's `src/presets.rs`: each file's title and the file (`include_str!`). `awva_component::factory::factories` reads them in a constant evaluation into every parameter's value in the engine's order. A file that isn't a preset, lacks a parameter, has one the engine doesn't, or has a value out of its range doesn't compile. The parameters' defaults (`ParamDesc::def`) are the default preset's (`factory::with_defaults`). A test of the crate reads each file with the preset reader and checks every value bit for bit. Only the values reach the image, not the text.
   - **`INIT_WRITES_MEMORY`.** It goes into the conformance table, and the contract suite's `memory.init_writes_memory` proves it: `init` over regions of any bytes leaves the regions and plays the samples of `init` over zeros.
2. **Measure a change** against the build before it.
   - **How far a render moved.** `awva_render --out before.f32` on the build before, then the same render with `--compare before.f32` on this one: the samples that differ and the largest difference in dB re full scale. `--listen` measures its loudness and true peak.
   - **Instructions.** On the board's side, the firmware's `tools/target_render/profile.sh --modules` gives each module's instructions per block on QEMU, its image size and its stack.
   - The goldens change only if the sound does (`tools/goldens/update.sh`; say by how much in the commit). Their levels never rise unnoticed: a render's true peak more than 0.1 dB over its baseline, or its RMS more than 0.5 dB from it, fails until `update.sh --reason "<why>"` accepts it in `sdk/tests/goldens/levels.txt`.

## Measured, engine by engine

Each Rust engine against the C++ engine it replaced (the port, finished on 2026-12-19, moved each from `dsp/include/awva/voice_<name>.h` with the same arithmetic):
- **On the board:** the module as the firmware builds it, counted on QEMU by `profile.sh --modules` (10 voices, the default performance; for an engine with presets, its worst). The C++ module is built by gcc 14.2.1 with the synth DSP's flags, which contract multiply-adds; the Rust module by rustc 1.100.1.
- **On the PC:** the level gate of the port (`awva_level_gate`, deleted once every engine was ported; the goldens' levels, `sdk/tests/goldens/levels.txt`, hold the same tolerances since): each engine's C++ component against its Rust one, every preset on every scripted performance and MIDI phrase, every block and 500 Hz, polyphonic and mono; true peak within +0.1 dB and RMS within ±0.5 dB, else a stop. 80 renders for an engine without presets.

| engine | level gate | instructions a block, C++ → Rust | image, C++ → Rust | stack, C++ → Rust | board render (= the PC golden) |
|---|---|---:|---:|---:|---|
| sine | identical (0 dB, no sample different) | 4,900 → 4,788 (−2.3%) | 6,632 → 9,572 B | 116 → 224 B | `4be67babb559c48d` |
| reed | identical (0 dB, no sample different) | 20,520 → 21,716 (+5.8%) | 9,044 → 11,084 B | 276 → 416 B | `6a4019d024a53b13` |
| modal | identical, 480 renders (0 dB, no sample different) | 19,404 → 19,812 (bell, +2.1%; every preset +0.1% to +2.1%) | 24,436 → 25,280 B | 316 → 504 B | `0f9dbf4c302413a7` … `0fc1c7dde97ed5ff` (presets 0 to 5) |
| va | identical, 640 renders (0 dB, no sample different) | 23,876 → 24,248 (pad and strings, +1.6%; every preset +1.6% to +2.6%) | 26,204 → 26,612 B | 564 → 672 B | `5e7f7ec62e06c369` … `dd9e14b11b0f7e7c` (presets 0 to 7) |
| clarinet | identical, 160 renders (0 dB, no sample different); also at 11025 to 192000 Hz (the oversampled model below 44.1 kHz) | 35,572 → 38,364 (B-flat, +7.8%; bass clarinet +7.9%) | 37,244 → 35,620 B | 660 → 776 B | `df2a83acdf2766a9`, `b3791cef95fcd41b` |
| brass | identical, 720 renders (0 dB, no sample different) | 30,052 → 31,824 (harmon, +5.9%; every preset +4.0% to +5.9%) | 35,176 → 37,016 B | 516 → 592 B | `f1381b0b26062ec9` … `93f8d42c42d742fa` (presets 0 to 8) |
| ep | identical, 1,120 renders (0 dB, no sample different) | 14,408 → 14,020 (the worst presets; every preset −4.6% to +4.6%: pianet 12,208 → 12,772) | 28,656 → 32,120 B | 396 → 528 B | `f1804558d91cd30e` … `594cc38fd6ee39b7` (presets 0 to 13) |
| accordion | identical, 720 renders (0 dB, no sample different) | 32,564 → 34,280 (master, +5.3%; every preset +2.5% to +5.3%) | 28,472 → 27,796 B | 412 → 528 B | `ff119ddb99ca75cc` … `102909125dea9dc3` (presets 0 to 8) |
| wind | identical, 720 renders (0 dB, no sample different) | 17,420 → 19,068 (bass clarinet, +9.5%; every preset +3.6% to +9.5%) | 30,928 → 30,900 B | 600 → 492 B | `631946d8f5c05644` … `5a604fb7842a24ee` (presets 0 to 8) |
| bowed | identical, 720 renders (0 dB, no sample different) | 25,752 → 27,572 (pizzicato, +7.1%; every preset +6.4% to +7.1%) | 27,576 → 30,432 B | 404 → 536 B | `c907e7fbadea7326` … `3aa431a81dfd59d7` (presets 0 to 8) |

- **One golden.** A Rust module's board render hashes the same as the PC's, and so the same as the C++ engine on the PC: one golden for the board and the PC. The C++ modules' board renders differ from the PC's, because GCC contracts multiply-adds there.
- **Size against speed.** With `opt-level = "s"`, sine's image is 6,180 B, but it costs 15% more instructions, which is over the gate. So the crates build at `opt-level = 3`.
- **The board's square root and min/max** (found while porting reed). Stable Rust doesn't report ARM's FPU features to `cfg`. So `math::sqrt` ran the software fallback on the board until it chose the instruction by `target_arch` alone. reed measured +47% against the C++ with the fallback, +13% with `vsqrt` and `f32::max`, and +5.8% with `math::fmax`/`fmin`.
- **Delay lines without masks** (found while porting brass). A delay line read through a mask costs its index arithmetic on every read. brass's bore has six reads and two writes a sample: masked everywhere it measured +12% to +14% against the C++. The C++ had a fast path for the blocks in which no read wraps around the buffer's end (most blocks): plain slots from per-block offsets. The Rust has it too (`get_unchecked`, the block's bounds checked once before the loop; the tests' debug builds check every slot against the masked index), and measures +4.0% to +5.9%.

## The master effects

`rust/awva-fx` replaced the C++ `dsp/include/awva/fx.h` on 2026-12-20, with the same arithmetic: its tests render ten scenarios (the defaults, every stage on, random writes with NaN and infinities, 11025 to 192000 Hz, delay-time jumps, bypass and reset, a loud input) and held the C++'s hashes, bit for bit. Fixes have moved all but the defaults' since, each commit with its size: values written before the first block after init or reset take effect at once (no glide from the defaults), and above 48 kHz the effects run at a half or a quarter of the rate, so every rate sounds as 48 kHz. On the board (the firmware's target renderer on QEMU, strisy's default performance, 10 voices), instructions a block, C++ (gcc 14.2.1, the synth DSP's flags) → Rust: the defaults (chorus, plate) 14,640 → 14,080 (−3.8%), every stage on 19,492 → 19,440 (−0.3%), all stages off 2,812 → 2,364. The board's render through the Rust effects is the PC's, bit for bit (one golden); the C++'s differed from both by its contracted multiply-adds, by at most −80.7 dBFS (the difference's RMS −123 dBFS; peak and RMS the same to 0.0001 dB). Two loops are written for the board's registers: the chorus's in a function of its own (its buffers as arguments, which LLVM may take as not aliasing), and the parameters' glide skips a parameter already at its target (the same value: the glide and its snap give the target).

