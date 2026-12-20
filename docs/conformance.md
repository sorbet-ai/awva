<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Conformance

Every engine gets the same checks, at two levels, without a line of its own:

- **The engine contract** (`awva_contract`, `rust/awva-sdk/src/contract`). It plays the engine's component through awva-host as every host plays it, and tests it as `contract.<engine>.<check>`.
- **The component ABI** (`awva_conformance`, `rust/awva-sdk/src/conformance`). It loads a component library through `nsc.h`, awva's or anyone else's, and tests it as `conformance.<engine>.<check>`.

Run both with the rest of the tests:

```
cmake -S sdk -B build/sdk -G Ninja && cmake --build build/sdk && ctest --test-dir build/sdk -LE "example|soak"
ctest --test-dir build/sdk -R "^contract\.va\."        # one engine's contract
ctest --test-dir build/sdk -L soak                     # the long soak (AWVA_SOAK_SECONDS, default 60)
```

or the suite itself, on an engine linked in or on any component library:

```
awva_contract --engine va                                  # every check but the soak
awva_contract --engine va --voices 16 --check tuning,rates
awva_contract --engine path/to/engine.so --known tuning    # a component library, its known failures
awva_contract --list                                       # the checks
```

## What the suite plays

- **The engine under test** is its component as a board runs it: an engine linked in is its embedded profile, a library is what it is. The checks give its voices their controls (`process_voices`), in the host's floating-point mode (`NSC_MODE_KEEP_DENORMALS` 1: subnormals kept), except where a check is about the host's guard.
- **Its MIDI side** is played by the checks that need one (`blocks`): an engine linked in has its PC component; a library has its own if it takes events (`nsc_desc.max_events` above 0). An embedded component has none, and those checks are skipped with that reason (ctest reports them skipped).
- **Its conformance table** is what the checks allow it (below): an engine linked in has its crate's, and a library exports it as `awva_conformance()`, engine.h's `Conformance` (every library `awva_add_component` builds does). A library without it is held to engine.h's defaults, and the suite says so.

## How a new engine opts in

Add its crate, `rust/engines/<name>` ([rust.md](rust.md)), and configure again. The build links it into `awva_contract`, builds its component library, and registers every check of both levels for it (the contract's with `awva_contract_tests()`, `rust/awva_rust.cmake`, which a host's own CMake can call on its own components too). A project's own engine in C++, written to `engine.h` as an embedded host builds one, takes its traits header the same way (its `AWVA_ENGINE_<name>_TRAITS`); the suite plays its embedded component library. The checks read what they need from the component's descriptor and its conformance table:

- **its limits:** `tail_seconds` (how soon it is silent and idle after the last release) and `max_voices`;
- **its inputs:** an input it declares must change its sound in some preset, and an input it doesn't declare must make no difference;
- **its rates:** `min_rate` .. `max_rate`; `min_rate` is 11025 unless its traits declare a higher one (`static constexpr int min_rate = 22050;` for an engine unstable or out of tune below it). Its component refuses other rates and the checks don't play them;
- **its conformance settings** (engine.h `Conformance`), each with a default.

| setting | default | what it allows |
|---|---|---|
| `tuning.cents` | 10 | the sustained pitch against its note's |
| `tuning.low`, `tuning.high` | 48, 84 | the notes the tuning is checked on |
| `preset_tuning[]` | none | another tuning for named presets (another range, tolerance or partial) |
| `tuning.partial`, `tuning.why` | 0, none | an inharmonic preset (a bell, a glass) has no period to compare: its partial at this ratio of the note is measured instead, as a spectral peak; `why` says why the preset is checked so |
| `rate_cents` | 3 | the sustained pitch at every rate from `min_rate` to `max_rate` against 48 kHz |
| `rate_tolerances[]` | none | a looser bound at named rates, each a known fault with its reason (and `may_not_sound`) |
| `fuzz_peak`, `fuzz_peak_why` | 16, none | the peak with extreme but legal parameter writes (the fuzz, the presets going round, the soak): only blow-ups fail. An engine louder there declares its measured peak with a small margin, and why |
| `init_writes_memory` | false | `init()` writes every byte of its regions: a host may hand it memory another engine used without zeroing it. The memory check proves it |

An engine sets them in its traits, only where it differs:

```cpp
static constexpr Conformance conformance = {.tuning = {.cents = 8.0f}};
static constexpr PresetTuning preset_tuning[] = {{"bell", {.cents = 2.0f, .partial = 1.0f, .why = "inharmonic: the prime is the note"}}};
static constexpr bool init_writes_memory = true; // (adapter.h puts it in the table)
```

An engine in Rust sets them in `Engine::CONFORMANCE` (`rust/awva-component` `conformance.rs`), the same fields, and `Engine::INIT_WRITES_MEMORY`:

```rust
const CONFORMANCE: Conformance = Conformance { rate_tolerances: &[RateTolerance { rate: 11025, cents: 39.0, may_not_sound: false, why: c"..." }], ..Conformance::DEFAULT };
```

## Known failures

A check that an engine fails today is listed in `sdk/tests/known_failures.cmake`, with its numbers and its owner. Both levels report it as a warning instead of failing (`awva_contract --known`, `awva_conformance --known`), so the suite stays green while the owner fixes it. The warning also says when the check passes again; the entry then goes.

- **The tag** names a check (`silence`) or a check on one preset (`tuning:flute`).
- **The scope** is one engine: `set(AWVA_KNOWN_<engine> <tag>...)`. `AWVA_KNOWN16_<engine>` adds to an engine's list at 16 voices (`contract16.<engine>.*`).
- **At the component ABI** a known failure covers the note ids (`note_ids`, `note_ids.presets`, `note_ids.reset`, `note_ids.queue`) and `silence`; the other checks fail whatever the list says.
- **The current list** is in the file itself. Keep it short.

## Exact, or within a tolerance

- **Bit for bit** wherever the contract promises the same samples: determinism, independent instances, reset against a fresh instance, the host's call or block size, late events, the output level at 1, `init_writes_memory`, an undeclared input, a preset file against its preset. A regression shows as one changed bit.
- **Within a tolerance** where two paths legitimately differ by inaudible amounts, or where a level is what matters. Flushing subnormals against IEEE arithmetic must give the same 24-bit PCM (the FTZ guard check). Silence means below -92 dBFS after the tail (2.5e-5), and under the guard below -132 dBFS.
- **In cents** for pitch, against the engine's declared tolerance.

## The engine contract (`contract.<engine>.*`)

The suite runs at 10 voices, and again at 16 (`contract16.<engine>.*`): at as many as the engine has (`max_voices`). Each check is one ctest; the long soak is `contract.<engine>.soak`, label `soak`.

| check | what it guarantees |
|---|---|
| info | the declaration is complete: name, summary, short name, colour, channels, voices, tail, cost, inputs, the hot region, the parameters ending with `output`; after `init()` its voices and its preset |
| profile | it fits the host profile (`--profile`; default a 480 MHz Cortex-M7, 10 voices at 48828 Hz, 128, 256 and 512 KB for the hot, stream and bulk regions): its regions, its share of the processor at its declared cost |
| init | silent and idle with no input; a note sounds, every preset |
| release | silent (below 2.5e-5) and idle within `tail_seconds` after the last release, every preset |
| reset | back to silence with the preset and the parameter values kept; afterwards it plays exactly as a fresh engine with them loaded at once (`load_values`: nothing glides, as nothing sounded since the reset) |
| determinism | the same input gives the same output, bit for bit |
| independence | two instances, interleaved block by block, play as each alone (no globals) |
| fuzz | random playing and parameter writes, NaN and Inf included, in every preset: finite and bounded |
| parameters | a sane table (names, groups, ranges, kinds); writes clamp, round and ignore NaN (and say so); every preset's values inside the ranges |
| parameters.extremes | a parameter taken to its extremes and back reads back exactly and sounds as untouched (within -60 dB), the first and the last preset (a free-running oscillator's rate is held to its readback only: modal's `tremrate`) |
| heroes | every hero is one of the parameters, without gaps or repeats, the engine's and each preset's own |
| text | every parameter has a label, a hover text and an icon, and a range its hover text states is its own (skipped for a component built without the text) |
| presets | names and numbering; switching while notes sound stays finite and bounded |
| presets.files | each factory preset is its file (`presets/<engine>/`, `--presets`), loaded by name (preset.h resolve, then `load_values`, as a host that reads preset files does): exact, every value and the sound bit for bit as the preset, its title and heroes the preset's |
| presets.saved | the values of a played-with engine saved as a preset file, read and loaded again: the same values and sound |
| voice_stealing | note jumps on held voices, instant re-strikes, every voice at once: bounded, then silent within the tail |
| inputs.undeclared | an undeclared input makes no difference, bit for bit |
| inputs.declared | a declared input changes the sound in some preset |
| cpu | the worst case (every voice at full pressure) runs well under real time on the PC |
| ftz_guard | with the host's denormal guard (`NSC_MODE_KEEP_DENORMALS` 0, `nsc/no_denormals.h`): finite, silent after the release, the same in 24-bit PCM as without it |
| denormals | under the guard: after the tail, no subnormal sample and nothing above -132 dBFS. Without it, the subnormal tail and its cost are reported (`denormals.raw`), not failed, since the guard is the agreed design |
| blocks | through awva-host's block driver (`Blocks::play`, as a plugin plays a component) into the engine's MIDI side: MIDI 2.0 and MPE events played in calls of 1, 7, 32, 256 and random frames give the same samples, bit for bit. Skipped without a MIDI side |
| memory | the component's state and regions placed in guarded buffers: init, playing, presets, parameters, reset and init at `min_rate` and `max_rate` write nothing outside them |
| memory.init_writes_memory | with `init_writes_memory`, init over regions of any bytes leaves the same bytes as over zeros and plays the same samples |
| tuning | in every preset, a held note's sustained pitch is its note's (12-TET, A4 = 440 Hz) or an octave of it, within `tuning.cents`, on the notes from `tuning.low` to `tuning.high`; for a preset with `tuning.partial`, that partial's frequency |
| repress | every preset, on the middle of its tuning range, soft and firm: a note held, released, and pressed again 60 or 150 ms later on its voice, still sounding, speaks as a fresh press does. It comes within 12 dB of the fresh note's sustain at most 50 ms later than the fresh note does (a strike, a rise and an attack over the tail, not the held note going on) |
| slur | every preset, through the host's mono player (`awva-component` `mono.rs`, the engine's `nsc_desc.mono` family), on the middle of its tuning range: lines of slurs up and down by 1, 2, 3, 5, 7 and 12 semitones, soft (0.25) and firm (0.7), the next key pressed gently (over 25 ms) while the last is held (louder or softer than it) and the last let go 30 ms later. From each slur's press to 50 ms after the last key lets go, no click: no 1 ms block whose largest sample-to-sample jump is over 3x every jump from 2 to 20 ms on both sides and over 1 % of the render's peak (a struck engine's 20 ms after the new key takes over are its attack) |
| roll | every preset, through the same player, by 2, 5 and 12 semitones up and down: the fingers rolling from one key to the next over 300 ms and 20 ms, both keys held at one pressure for 400 ms, and the next key pressed hard (a strike: re-articulated) while the last is held. From the press to 400 ms after it, no click (a hard press's first 20 ms are its attack, as are a struck engine's 20 ms after its takeover) |
| rates | at 11025, 22050, 44100, 48000, 48828, 88200, 96000 and 192000 Hz, those from the engine's `min_rate` to its `max_rate`, every preset: finite, bounded, sounds, silent within the tail, and note 69 within `rate_cents` of its pitch at 48 kHz (or the rate's tolerance) |
| soak | (label `soak`) every preset: random playing with parameter writes, every voice held, the decay. Finite and bounded throughout, then silent and idle; the peaks, subnormals and cost of each phase are reported |

The measures themselves (a tone's detune by its period and by a partial, a note's frequency) are checked on synthetic tones by `rust/awva-sdk`'s own tests.

## The component ABI (`awva_conformance`)

`awva_conformance` checks any library that exports `nsc_entry()`: a PC's component, or an embedded host's (`max_events` 0, no MIDI side), such as a board module built for the PC. It is a Rust program of `rust/awva-sdk`, which builds offline with nothing from outside awva, so a plugin or an embedded host can run it in its own CI on the components it ships:

```
cd rust && cargo build --release -p awva-sdk --bin awva_conformance
target/release/awva_conformance path/to/engine.so                    # every check
target/release/awva_conformance path/to/engine.so --check note_ids   # one (repeatable)
target/release/awva_conformance --list                               # the checks' tags; --help: what each guarantees
```

It prints each check's verdict, then its failures, warnings and notes; it exits 1 if a check failed, 2 for bad arguments or a library that isn't a component of this ABI.

- **`--known=TAG,...`:** the component's known failures, reported as warnings instead of failed, and said when one passes again.
- **`--expect=HASH`:** pin the render hash.
- **A host's own CMake** can call `awva_conformance_tests(<prefix> <library> [KNOWN <tag>...] [LABELS <label>...])` from any of its directories, once awva's `component/` is part of its build or it includes `component/conformance/conformance.cmake` (which builds awva's programs: `awva_programs()`, `rust/awva_rust.cmake`). The call registers one ctest per check, named `<prefix><check>`. `<library>` may be a generator expression such as `$<TARGET_FILE:...>`. The checks are listed when ctest runs (`awva_conformance --list`), so the library and the program only need to be built by then. A plugin built with `awva_add_component` can check its own component this way, as `component/tests/external` does.
- **Configured on its own,** `cmake -S component/conformance -B build/conformance -DAWVA_CONFORMANCE_LIBRARIES="a.so;b.so"` builds the program with cargo and does the same: `ctest --test-dir build/conformance`.

awva runs it on every engine's libraries: the full one (`conformance.<engine>.*`), the embedded one (`conformance.<engine>_embedded.*`), and sine built with small MIDI tables (`conformance.sine_small.*`).

The checks play the component through the way it takes notes. A component with a MIDI side gets the events in `process()`. An embedded host's component has none, so it gets a host's voices: the same events through awva's MIDI side (`awva-component`'s, every awva host's) into `process_voices()`. An awva engine's embedded library therefore renders the standard performance bit for bit as its full library does, and its `hash` is the same. The checks of the MIDI side itself (`blocks`, `frames`, `note_ids*`, `ended`, `preset_files`) pass on it with a note, and `embedded` checks what it does instead.

| check | what it guarantees |
|---|---|
| descriptor | complete and consistent: ids, titles, version; parameter names and ids unique, ranges finite, kinds valid, defaults inside their ranges; presets named; heroes name parameters; `param_index` finds every id and refuses an unknown one |
| rates | `init()` takes every rate in `min_rate .. max_rate` (the standard rates among them, and both ends) and returns -1 outside, and returns -1 for voices outside `1 .. max_voices`. At each rate a chord is finite, bounded and sounds, and is silent and idle within `tail_seconds` |
| init | silent and idle with no input; a note sounds, every preset |
| reset | back to silence with the parameters and the preset kept; then exactly as a fresh instance with them loaded at once (`load_values`, then `output`) |
| parameters | the declared defaults are the values after `init()`, bit for bit; writes clamp (infinities too), round by kind, ignore NaN, refuse an index out of range; every preset's values are inside the ranges |
| presets | each preset is set and reads back; switching every 0.1 s while notes sound stays finite and bounded |
| determinism | the same events give the same samples; two instances interleaved share nothing |
| blocks | a host with blocks of 1, 7, 33, 256 frames and random sizes gives each event when it sees it, late ones at their negative frames. The result is bit for bit the render with every event on time, at 44.1 and 48 kHz. A negative frame in the very first block is frame 0 |
| frames | `process()` at any frame count: calls of 1, 33, 256, 480 frames and random sizes, each with the events in it at their frames, give the samples of 32-frame calls, bit for bit, at 44.1 and 48 kHz, with MIDI taken every block and at 500 Hz |
| note_ids | every Note On's id comes back from `ended()` exactly once (no id lost, none twice, none unknown) through voice stealing, re-struck keys, MIDI 1.0 Note On with velocity 0, and more notes than the descriptor's `max_note_ids`. `note_ids.presets`: while the presets change under the notes. `note_ids.reset`: when `reset()` comes while notes sound. `note_ids.queue`: when `max_events` Note Ons wait for a control step (MIDI at 500 Hz) and more come before it |
| ended | an id comes back when its note has ended, not before: never while its key is held; within the tail after its release; at once when another Note On takes its key, or when more notes come than the component holds (`max_notes`) or tracks (`max_note_ids`) |
| output | (with a parameter `output`) its default is 1; at 1 the samples are untouched, at 0.5 and 2 exactly half and double |
| silence | after the tail, no subnormal sample (a subnormal tail costs a host time for nothing heard) and nothing above -120 dBFS; whether it is exactly 0 is reported |
| memory | random events, parameter writes (extremes, NaN) and preset changes at `min_rate`, 48 kHz and `max_rate`. In host blocks of random sizes the output is finite and bounded, and nothing is written outside the three regions (guards before and after each) |
| voices | `process_voices()`: silent at rest, a pressed voice sounds, the same controls give the same samples |
| load_values | `load_values()` takes `num_params - 1` values and refuses any other count, nothing changed. Each preset's values load as they read back; on a component with preset files, bit for bit as the preset's own file loads (values and sound) |
| preset_files | `save_preset()` writes each preset (and the defaults) whole with its NUL, or returns 0 when it doesn't fit. `load_preset()` of it is exact: the report says so, the values are the preset's, saving again gives the same file, the sound is the same. Another engine's preset ("another engine's preset"), text that isn't a preset, and no text are refused with nothing changed |
| embedded | (an embedded host's component, `max_events` 0) it says it has no MIDI side (`max_note_ids`, `max_notes` 0); `process()` is silence at any frame count, a Note On included; `ended()` gives nothing; mono is refused; presets as text are refused and none is saved |
| hash | the standard performance's render hash (FNV-1a 64 of the float bits, as `awva_render`'s), printed; with `--expect`, checked |

The standard performance is about 4 s at the rate under test:

- MIDI 2.0 notes on 8 channels, each with its velocity, pressure, pitch bend and CC74;
- a key struck again while it sounds;
- MPE in MIDI 1.0, with one Note Off sent as a Note On of velocity 0;
- the sustain pedal.

Its events are off the control grids and off block starts. Every Note On carries an id.

## Render hashes

The render goldens stay where they are: a project that embeds awva pins its commit and checks `awva_render --expect HASH` (or writes with `--golden-name N` and `AWVA_GOLDEN_OUT`), and `examples/` pins its own hashes on every OS. Hashes are FNV-1a 64 of the float bits. `awva_conformance`'s `hash` check uses the same function, so a host can pin a component's render in its own CI with `--expect`.
