<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
# awva documentation

awva's engines are per-note sound engines: each note gets a pitch and its own continuous controls (pressure, the pressure's rate, a per-note timbre: MIDI 2.0's Registered Per-Note Controller 74, MPE's CC74), and the engine gets global inputs: the sustain pedal and, from a host with a motion sensor, the instrument's motion. They are Rust (`rust/engines/`, [rust.md](rust.md)), one `no_std` crate each: the same code, and the same samples, on an embedded device and on a PC.

- **[Playing with MIDI 2.0 and MPE](midi.md):** how MIDI 2.0, MPE and plain MIDI 1.0 reach the engines' controls.
- **The engine contract:** the Rust `Engine` trait (`rust/awva-component/src/engine.rs`: `EngineInfo`, the parameters, the memory regions; [rust.md](rust.md)), which every awva engine implements. The contract suite (`awva_contract`, `rust/awva-sdk/src/contract`) checks every engine's component against it. `dsp/include/awva/engine.h` (the `VoiceEngine` concept) is the C++ kit's, for an embedded host's own engine in C++.
- **[Conformance](conformance.md):** the checks every engine gets, at the engine contract and at the component ABI (`awva_conformance`, for any component and any host's CI), how a new engine opts in, and the known failures.
- **The component ABI:** [`component/README.md`](../component/README.md), each engine as its own library through a C interface.
- **Using an engine in your own program:** from plain C or through the SDK, with the examples in [`examples/`](../examples/): the repository's [README](../README.md#use-an-engine-in-your-own-program).
- **The plugins (CLAP, VST3, AU) and the app:** [`plugins/README.md`](../plugins/README.md) (with the plugins' forked dependencies, [`plugins/docs/forked_dependencies.md`](../plugins/docs/forked_dependencies.md)), [`app/README.md`](../app/README.md) and the app's design, [`app/DESIGN.md`](../app/DESIGN.md).
- **Building and testing:** the repository's [README](../README.md).

## The engines

Each page has a reference part generated from the engine's component (its descriptor: inputs, presets, parameters, hero parameters, cost and memory) by `awva_docs` (`rust/awva-sdk/src/bin/awva_docs.rs`), followed by a hand-written account of how it works and how it plays. The test `docs.up_to_date` fails when the generated parts are stale; to update them, run `cargo run --release --manifest-path rust/Cargo.toml -p awva-sdk --bin awva_docs -- docs` (or a build's `awva_docs docs`).

<!-- awva_docs: generated from the engine's component (rust/awva-sdk/src/bin/awva_docs.rs); run it to update, don't edit -->

| engine | what it is | presets | parameters |
|---|---|---|---|
| [accordion](engines/accordion.md) | free-reed accordion: registers, musette tuning, reed chambers, cassotto, a shared bellows (9 presets) | 9 | 43 |
| [bowed](engines/bowed.md) | bowed strings: friction-driven waveguide strings, modal body, section (9 presets) | 9 | 38 |
| [brass](engines/brass.md) | brass: a lip source and a physical bore, bell, mutes (9 presets) | 9 | 51 |
| [clarinet](engines/clarinet.md) | physical clarinets: a single reed on a cylindrical bore with register hole and tone-hole lattice, fitted to recordings (2 presets) | 2 | 45 |
| [ep](engines/ep.md) | electric pianos: modal tines and reeds, pickups, damper (14 presets) | 14 | 31 |
| [modal](engines/modal.md) | tuned percussion: banks of damped resonators, struck or rubbed (6 presets) | 6 | 22 |
| [reed](engines/reed.md) | single reed: clarinet to saxophone, one model, timbre morphs the bore | 0 | 2 |
| [sine](engines/sine.md) | the minimal example engine: one sine per voice, level from pressure; timbre and pressure add harmonics, pressure a vibrato | 0 | 4 |
| [va](engines/va.md) | virtual analog: saw/pulse/sub oscillators, sync, ladder-style filter, envelopes (8 presets) | 8 | 56 |
| [wind](engines/wind.md) | woodwinds: reed and jet driven bores, cylindrical and conical (9 presets) | 9 | 38 |

<!-- awva_docs: end -->

- [Writing a host](writing_a_host.md): a plugin or an embedded instrument, on the engine component (ABI 9).
- [Parameter icons](icons.md): the icons and the words a host shows for each parameter (its label, hover text and icon).
