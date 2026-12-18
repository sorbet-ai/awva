<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Engines in Rust

The engines are moving from C++ (`dsp/include/awva`) to Rust (`rust/`), one engine at a time; `sine` is the first. An engine in Rust is one `no_std` crate. It builds as an embedded host's board module and as the PC's component, behind the same C ABI (`component/include/nsc/nsc.h`, ABI 8). Hosts can't tell the two kinds apart: they load components.

## The workspace

| crate | what |
|---|---|
| `rust/awva-dsp` | what every engine shares: a voice's and the instrument's controls (`controls.h`), parameters and their write rule (`params.h`), `fastpow2`/`tan0` (`dspmath.h`). It also has `sqrt` and `mul_add`. On the Cortex-M7 these are `vsqrt.f32`/`vfma.f32`, on AArch64 `fsqrt`/`fmadd`, on x86-64 `sqrtss`. Where there is no instruction they are correctly rounded in software, so every target computes the same value. |
| `rust/awva-component` | an engine as an `nsc_component` (the Rust side of `nsc/shim.h`). The `Engine` trait is what an engine gives; `nsc_tables!` and `nsc_component!` make its constant tables. Without the feature `pc` it is the embedded profile: `process_voices` and `load_values`, no MIDI side, no preset files. With `pc` it adds the MIDI side and the preset files. The MIDI side is a port of `ump.h`, `voice_allocator.h`, `mono.h`, `step_pow.h`, `note_mapper.h` and `timed_midi.h`; the preset files are a port of `preset.h`. Both are bit for bit the C++ (`component.UMP in through the component's own MIDI side…` checks it). |
| `rust/engines/<name>` | one engine (`awva-<name>`). The feature `module` gives a board module: `nsc_entry` and a panic handler that traps. |
| `rust/awva-rs` | every engine for the PC in one static library, so a program that links several has one copy of `core` |

The crates have no dependencies outside the workspace and allocate nothing. The toolchain is pinned (`rust/rust-toolchain.toml`), so the board's modules and the PC's libraries of one commit come from one compiler.

## Building

- **The PC.** CMake builds it: `rust/awva_rust.cmake` runs `cargo build -p awva-rs` for the C++ build's target (both of a macOS universal build, joined by `lipo`).
  - `awva_add_component()` gives each component library its `nsc_entry` over one of the engine's profiles: `awva_<name>_full` (the default MIDI tables), `awva_<name>_package` (`AWVA_PACKAGE_MIDI`'s) or `awva_<name>_embedded` (`AWVA_COMPONENT_EMBEDDED`).
  - The SDK's registry (`awva_engine_<name>`) is the embedded profile (`sdk/src/component_entry.h`), so `awva_render`, the contract suite and the goldens drive it as they drive an engine compiled in.
- **The board.** An embedded host builds it:
  - `cargo rustc -p awva-<name> --release --target thumbv7em-none-eabi --features module --crate-type staticlib`, with `rust/` as the current directory (`.cargo/config.toml`: `target-cpu=cortex-m7`).
  - That target passes floats in core registers, the board's softfp, and uses the FPU inside functions.
  - The firmware links the static library with its own `module.ld` and packs it with `component/tools/nsc_pack.py`, as it does a C++ module.
- **Relocations.** LLVM builds addresses with Thumb-2 MOVW/MOVT pairs (rustc has no `-mword-relocations`). The relocation list has a kind for each (`nsc/package.h` `RELOC_MOVW`, `RELOC_MOVT`), carrying the address. The relocator patches the two halves of the instruction, and a halfword may fall in either flash word.

## Porting an engine

1. **Write the crate.** Port `voice_<name>.h` into `rust/engines/<name>` with the same arithmetic in the same order.
   - Rust never contracts a multiply and an add. Write `mul_add` only where the C++ wants a fused one.
   - Use iterators and fixed-size arrays, so the sample loop has no bounds checks.
   - The parameters' text is generated from `param_text/<name>.json` into `src/param_text.rs` (`cmake -P tools/param_text.cmake`).
2. **Measure it against the C++ engine.**
   - **The level gate.** `awva_level_gate <C++ library> <Rust library> sdk/tests/goldens sdk/tests/performances` plays every preset on every scripted performance and MIDI phrase: every block and 500 Hz, polyphonic and mono. Every render must be finite and within awva's bound, with its true peak at most the C++'s + 0.1 dB and its RMS within ±0.5 dB. A render over these is a stop, never "close enough".
   - **Instructions.** On the board's side, the firmware's `tools/target_render/profile.sh --modules` gives each module's instructions per block on QEMU, its image size and its stack. The gate is the C++ module's instructions + 10%.
3. **Replace the C++ engine.** Delete its header, traits and `.inc` files in the same change: there is no parallel version. The goldens change only if the sound does.

## What the pilot measured (sine, 2026-12-18)

| | C++ module (gcc 14.2.1) | Rust module (rustc 1.100.1) |
|---|---:|---:|
| image | 6,632 B | 9,568 B |
| instructions per block (10 voices, the default performance) | 4,900 | 4,788 (−2.3%) |
| stack | 116 B | 224 B |
| board render | `7f845b759e879a02` (GCC contracts multiply-adds) | `4be67babb559c48d` |

- **One golden.** The Rust module's board render hashes the same as the PC's (`golden.sine.default`, `4be67babb559c48d`), and so the same as the C++ engine on the PC: one golden for the board and the PC.
- **The level gate.** 80 renders, every one identical to the C++ sine (0 dB, no sample different).
- **Size against speed.** With `opt-level = "s"` the image is 6,180 B, but it costs 15% more instructions, over the gate. So the crates build at `opt-level = 3`.
