# The engine component (C ABI)

`include/nsc/nsc.h` is the ABI. `include/nsc/shim.h` makes any `awva::VoiceEngine` a component; the engine itself is unchanged. `include/nsc/load.h` is the host's loader. Each engine builds as its own shared library, `<build>/components/<id>.dll|.dylib|.so`, next to `<id>.json`, the manifest written by `nsc_manifest` (a program of `rust/awva-sdk`) from the built library.

```
cmake -S sdk -B build/sdk -G Ninja && cmake --build build/sdk && ctest --test-dir build/sdk -R "^(component|conformance)\."
```

## The interface

- **One export, `nsc_entry()`.** It returns a descriptor and the functions.
- **The descriptor** is static and readable before any instance exists. It holds:
  - id, title, summary, version (the repository commit) and the ABI;
  - the parameters (stable id, name, group, range, kind);
  - the factory presets, by name, each with its hero parameters, and the engine's own heroes;
  - the budget: Cortex-M7 instructions per block (counted under QEMU), max voices, tail;
  - the three memory regions and the stack.
- **Memory** is the host's. It provides state, fast and large regions, zero-filled and 64-byte aligned. No call allocates, blocks or throws, and nothing is global.
- **`process(events)`** takes UMP events at frames within the 32-frame block and renders one block. Inside the component are:
  - the decoder (`ump.h`);
  - the voice allocator;
  - mono (`mode(NSC_MODE_MONO, 1)`: one voice, played by every held key; `dsp/include/awva/mono.h`).
- **Presets as text.** `load_preset(json)` takes an `awva-preset/1` file (`awva/preset.h`) by name. The report counts what was clamped, skipped (names this engine lacks) and missing (set to their values after `init()`). Another engine's preset, or text that isn't a preset, is refused with nothing changed. `save_preset(title)` writes the current values as such a file. ABI 2 added these two calls.
- **`process_voices(controls)`** is for a host that allocates voices itself, such as an embedded instrument: the engine's own `process()` on the host's controls.

## The plugin lane's findings (ABI 2)

- **Late events:** `nsc_event.frame` is signed. An event that came after its block was rendered is given at its frame before the block, down to -32, and is taken at its own step: exact at every rate, no added latency.
- **The version:** `AWVA_VERSION`, set at configure time (`-DAWVA_VERSION=...`). Otherwise it is `git describe` of awva's own checkout (a submodule's too), never an enclosing repository's; an export without `.git` gives "unknown".
- **A title:** `nsc_desc.name` is a title for people ("Electric Piano", "Virtual Analog"), from the engine's traits (`title`). `id` stays the short name.
- **A static component:** `awva_add_component(<target> <engine> STATIC|SHARED|MODULE)` builds an engine as a component library: the entry, the shim, the MIDI side, the defaults. A plugin project links it and copies no glue; the libraries here are built with it too.
- **An output level:** every component has the parameter `output` after the engine's own (0..2, default 1). At 1 the samples are the engine's, bit for bit. reed and sine thus have a parameter too. An engine in Rust is a component the same way (its own `nsc_entry` over the Rust tables: [docs/rust.md](../docs/rust.md)).
- **Sample rates:** `min_rate` .. `max_rate` in the descriptor: 11025 .. 192000, or from a higher `min_rate` where the engine's traits declare one (an engine unstable or out of tune below some rate). `init()` returns -1 for a rate outside them and does nothing; hosts refuse such rates. Outside its range an engine may go silent or loud.
- **A colour:** `nsc_desc.colour` (0xrrggbb, never 0) is the engine's colour, from its traits' `led`.

## Answers to the CLAP prototype's questions

| # | question | answer |
|---|---|---|
| 1 | time in integer frames | An event carries its frame within the call (`process()` takes any frame count). The control steps are on an integer grid: every block (step k at frame 32k, `nsc_config.control_hz` 0), or at a control rate of h Hz step k at frame ceil(k × sr / h); an event is taken at the first step at or after its frame. One rule, in the component (`rust/awva-component/src/midi/timed.rs`), so every host's and the renderer's (`awva_render`: a MIDI file event at its time rounded to the nearest frame). No ties are decided in floating point. |
| 2 | the MIDI control step | The component owns it, in `process()`, on the grid above. At 500 Hz and 44.1 kHz the steps are 88 or 89 frames apart, never accumulating drift. The voices' level decay and the strike's fade a step follow from their time constants. The host only places events by frame. |
| 3 | voice-ended callback with the host's note id | `nsc_event.note_id` carries the host's id on a Note On (-1: none). `ended(state, ids, max)`, polled after `process()`, hands out the ids of the notes that ended: released, then either the engine's `tail_seconds` passed, or the engine went idle, or another note took their key. |
| 4 | note ids end to end | The host's id goes in with the Note On (`note_id`) and comes back from `ended()`. Inside, a note is (channel, key) → a slot, as before. |
| 5 | per-note timbre without a channel per note | The decoder (`ump.h`) takes MIDI 2.0 per-note timbre: Registered Per-Note Controller 74 (brightness), or a sensor's Assignable Per-Note Controller 2, bipolar. A note with its own timbre keeps it; the channel's CC74 moves only the others. One channel carries every note. |
| 6 | denormals | `process()` and `process_voices()` run with subnormals flushed (`nsc/no_denormals.h`: MXCSR FTZ+DAZ on x86-64, FPCR.FZ on AArch64; the host's mode saved and restored around the call, as JUCE's ScopedNoDenormals). Several engines' decaying states otherwise reach the subnormal range and stay there, which costs a PC 10 to 50 times an idle block. Only tails far below hearing change (under 1e-34 on the engines here), and nothing at all in 24-bit PCM (the contract suite's `ftz_guard` checks that on every engine). On 32-bit Arm the guard does nothing: its samples and the target goldens are unchanged. The host needn't set anything. |
| 7a | parameter ids | Each `nsc_param.id` is FNV-1a of its name, frozen. A renamed parameter keeps its old id: the engine then declares it explicitly (ABI 2 adds an `id` override to the engine's table). `schema_hash` covers ids, ranges and kinds. |
| 7b | defaults | Declared: `nsc_param.def` is the value after `init()`, checked bit for bit by the tests. An engine in Rust declares it in its parameters; a C++ engine's is measured at build time from its component built without it (`awva_component_defaults(<engine> <out.h>)`: the measuring library, then `awva_defaults`, `rust/awva-sdk`, writes the header the real one compiles in; `awva_add_component` does both). |
| 7c | "a preset rewrote the parameters" | After `set_preset()` every parameter may have changed: the host rescans (CLAP: `rescan(CLAP_PARAM_RESCAN_VALUES)`). |
| 7d | which calls run where | **Audio thread only**, never concurrently with each other: `process`, `process_voices`, `set_param`, `set_preset`, `mode`, `reset`. **Any thread:** `desc`, `param_index`, and `param`, which reads a float. **`init` on the main thread**, before any audio-thread call. |
| 8 | level and channels | The engines are mono (`channels` = 1). The output is nominal ±1 at full scale 1 (`OUTPUT_SCALE`: the engines' own scale ×0.25, exact), never above 2 (the render tests' limit). The master effects (`rust/awva-fx`: stereo, their limiter at 4.5 of the engines' scale, 1.125 of the output's) are not part of an engine component: a host runs them after it (the plugins and the app through awva-host, a C or C++ program through `awva_fx.h`). A plugin plays it at unity. |
| 9 | sample-rate changes | Call `init()` again at the new rate: the regions are reused, nothing is carried over, the notes end. The host re-applies its parameter values and preset after `init()`. The cost is one engine init: milliseconds. |
| 10 | state and its version | The state is a preset file: `save_preset()` writes it, `load_preset()` reads it back (`awva-preset/1`, parameters by name under `params_hash`: the engine's parameters, without the component's `output`). Across versions a value is clamped to its range, an unknown name is skipped, and a missing one gets its value after `init()`. The report says which happened. A host that wants the factory preset index as well stores `preset()` beside it. |
| 11 | UMP coverage | Types 4 (MIDI 2.0 channel voice) and 2 (MIDI 1.0 channel voice) play. All groups are taken as one; the group is ignored. Types 0, 1, 3, 5 and 0xD/0xF (utility, system, SysEx, stream) are ignored. |

## Proof

`ctest -R "^(component|conformance)\."` checks:
- each engine's library renders its engine's goldens (the scripted default performance through `process_voices()`, a MIDI 2.0 phrase through `process()`), and its embedded library the performance: `component.<engine>.*`;
- the ABI on every library, the full one, the embedded one and sine with small MIDI tables: `conformance.<engine>.*`, `conformance.<engine>_embedded.*`, `conformance.sine_small.*`;
- the package reader (`include/nsc/package.h`) against the shared vectors and this build's packages.

`awva_conformance <library>` checks the ABI on any component library, this repository's or another's (`rust/awva-sdk`; [docs/conformance.md](../docs/conformance.md)). What holds for awva's own components beyond the ABI (their text and rates, the embedded profile as the full one without its MIDI side, the one write rule, the factory preset files, glides that arrive) is tested on the engines linked in: `cargo test -p awva-sdk` (`rust/awva-sdk/tests/components.rs`).
