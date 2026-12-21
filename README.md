<p align="center"><img src="docs/logo/awva.svg" alt="awva" width="480"></p>

# awva

Portable, expressive per-note sound engines for PCs and embedded devices. Each engine is one `no_std` Rust crate with no heap, no globals and no OS: the same code runs on a Cortex-M7-class MCU as a board module and on a desktop as a component library, behind one C ABI. The engines are played by MIDI 2.0 and MPE (and MIDI 1.0): one decoder reads both, each at its own resolution. (github.com/sorbet-ai/awva; ids under com.sorbet-ai.awva.)

**Building:** the engines, the SDK, the component, awva-host and awva-package build from this checkout alone (`cargo`, or CMake for the SDK). The plugins and the app need one step first, `./fetch_deps.sh` (the submodules, Sorbet AI's pinned forks, and the plugins' SDKs).

Ways to host and play them:

- **On the PC, the SDK** (`sdk/`): one library per engine, MIDI in, MIDI files, the renderer (`awva_render`) and the checks (awva's programs: `rust/awva-sdk`).
- **The component** (`component/`): a C ABI that loads each engine from its own library.
- **In a DAW, the plugins** (`plugins/`): every engine as a CLAP, a VST3 and an Audio Unit, built on the component ([plugins/README.md](plugins/README.md)).
- **On its own, the app** (`app/`): the engines as an instrument for Windows, macOS and Linux, a UI in Rust on GPUI over its core in Rust ([app/README.md](app/README.md)).
- **Your own firmware:** take this repository as a git submodule, pinned by commit, and build each engine's crate as a board module (`cargo rustc --target thumbv7em-none-eabi --features module --crate-type staticlib`, packed by the packager `awva-package`: [docs/rust.md](docs/rust.md)); your firmware plays it through the same C ABI. Each engine declares its three memory regions by how they are used (hot, stream, bulk), so you place them in your RAMs, and its cost in instructions a voice and frame on a reference core; you check it against your own limits with a host profile (`awva_contract --profile`, [docs/conformance.md](docs/conformance.md)). An engine of your own in C++ is written to `dsp/include/awva/engine.h` and made a component by `nsc/shim.h`.

| | |
|---|---|
| `dsp/` | the C++ kit for an embedded host's own engine (the firmware's strisy), header only: the contract (`engine.h`), the shared helpers, the UMP decoder, the voice allocator, mono (the player), the preset format (`preset.h`); awva's engines are Rust (`rust/`) |
| `rust/` | the engines in Rust (`sine`, `reed`, `modal`, `va`, `clarinet`, `brass`, `ep`, `accordion`, `wind` and `bowed`), each one `no_std` crate built as a board module and as the PC's component; the master effects after an engine (`awva-fx`: drive, phaser, chorus, tremolo, delay, plate reverb, limiter), the same on a board and in every host, with a C ABI (`component/include/awva_fx.h`): [docs/rust.md](docs/rust.md); the engine package (`awva-package`: its reader, checks and writer, the packager): [docs/packages.md](docs/packages.md); and awva's programs on the PC (`awva-sdk`: the renderer `awva_render`, `awva_controls`, the docs generator `awva_docs`, `awva_presets`) |
| `sdk/` | the build of awva's C++ and of every check: the goldens, the contract suite (`awva_contract`) and the conformance (`awva_conformance`) on every engine, the C++ host kit's and the shim's tests (`dsp/`, `component/`) |
| `presets/` | the factory presets, one file each: `<engine>/NN-<name>.preset.json` (below) |
| `docs/` | the engines' reference pages and how they work, and playing them with MIDI 2.0 and MPE: [docs/README.md](docs/README.md) |
| `examples/` | using an engine in your own program: from plain C (`c_host`), and from Rust, a MIDI file through an engine in an audio loop (`mpe_file`) |
| `tools/harness/` | the scripted performances, `harness_util.h` |
| `tools/goldens/` | the golden renders' MIDI phrases (`make_phrases.py`) and their update (`update.sh`) |
| `third_party/doctest` | the test framework |
| `plugins/` | the CLAP, VST3 and AU plugins: their source, proofs, validators and dependency scripts ([plugins/README.md](plugins/README.md)) |
| `app/` | the standalone app, in Rust: its core (`app/core/`), its UI (`app/awva-app/`) and what it shares with the plugins (`app/desktop/`: the look, awva's folders of the user's) ([app/README.md](app/README.md), [app/DESIGN.md](app/DESIGN.md)) |
| `host/` | awva-host: a component as its hosts have it, with no device (loaded from its library or a package, the catalog of engines, an instance played in 32-frame blocks: the one block driver, the master effects and the safety chain, offline renders, the parameters as people see them), which the plugins, the app and awva's programs (`rust/awva-sdk`) are all built on; the app's core adds only the audio and MIDI devices |
| `Cargo.toml` | the hosts' Rust workspace (`host/`, the plugins, the app): awva's one version (the release tag's), one lock, one toolchain (`rust-toolchain.toml`) |
| `ci/` | the CI jobs, one script each, as GitHub runs them and as `ci/local.sh` runs them on a PC (below) |

**The component (ABI 9).** `component/include/nsc/nsc.h` is a C ABI that loads one engine from its own shared library. It takes UMP in, at integer frames, in calls of any frame count. Parameters have stable ids, declared defaults and, for people, a label, a hover text and an icon (`docs/icons.md`); an `output` level follows the engine's own. Notes carry host ids, handed back by `ended()`. The descriptor gives a title, a short name, a colour, the heroes, the presets and the sample rates (11025 .. 192000). `awva_add_component()` builds an engine as a component library inside another project. See `component/README.md`, and `docs/writing_a_host.md` for a host: a plugin or an embedded instrument.

Build and test on their own:

```
cmake -S sdk -B build/sdk -G Ninja && cmake --build build/sdk && ctest --test-dir build/sdk
```

You need CMake 3.25 or later, Ninja, git, rustup (the build's Rust is pinned by `rust-toolchain.toml`, which rustup installs on first use) and a C and C++ compiler that is GCC or Clang:
- Linux: GCC or Clang;
- macOS: the Command Line Tools' clang;
- Windows: LLVM's clang with Visual Studio's C++ libraries (its x64 build tools), from a shell that has them (a Developer prompt, or Git Bash after `vcvars64.bat`), and `-DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++` on the line above (`ci/test.sh` does all of this). MSVC's `cl` is refused: it ignores `-ffp-contract=off`, which the golden renders need (a C++ file contracted into fused multiply-adds renders other samples).

The plugins and the app build on the engines of the same checkout, so an engine change reaches them in the same commit, with no pin to bump: their proofs check each plugin bit for bit against `awva_render` and the component, and the app against each plugin (`app.<engine>.equals_plugin`). Their dependencies (`fetch_deps.sh`: the CLAP, VST3 and AU SDKs; the submodules, Sorbet AI's forks of clap-wrapper, clap-validator and ioquay) are fetched only for them: the submodules are `update = none`, so a firmware that takes awva as a submodule, recursively, never fetches them.

```
./fetch_deps.sh && plugins/build.sh all   # the plugins and the app's core, and the proofs
ci/plugins.sh                                     # everything the plugins job runs: the app built and tested too
```

## CI, and running it before a push

Each job of `.github/workflows/ci.yml` is one script, `ci/<job>.sh`, which the workflow calls after setting up the runner's tools. `ci/local.sh` runs every job on the commit checked out, each in a clean clone of its own, before a push: the Linux jobs in Docker (`ci/linux.Dockerfile`, `ci/plugins-linux.Dockerfile`: the runners' OS and tools), the Windows jobs on a Windows PC, the macOS jobs on a Mac (`git config ci.mac <ssh host>` from another machine). The plugins jobs (`ci/plugins.sh`) run when the commit changes the plugins, the app, or what they are built from (`ci/changes.sh`), on GitHub and in `ci/local.sh` alike; name them to run them anyway (`ci/local.sh plugins-windows`).
Jobs from every repository's runs take turns through one queue per machine, a lane each (`ci/local_lib.sh`), so runs at once don't slow each other down (run by run, each run's longest job first); to stop a run, stop its `ci/local.sh`, never a job by a pattern. `ci/local.sh --affected [<base>]` runs only the jobs whose inputs changed since `<base>` (default: upstream main), for iterating; the full run is the one before a push.

## Use an engine in your own program

Two ways in, each with a small example in `examples/` that the tests build and run:

- **From any language, through the component ABI.** Each engine is also a shared library (`build/sdk/components/<engine>.dll`, `.so` or `.dylib`) with one exported C function, `nsc_entry()`, declared in [`component/include/nsc/nsc.h`](component/include/nsc/nsc.h). The host allocates the memory the engine asks for, calls `init()`, and calls `process()` once per 32-frame block with that block's MIDI 2.0 messages (Universal MIDI Packets). [`examples/c_host/c_host.c`](examples/c_host/c_host.c) does all of it in plain C: it loads an engine at run time, checks the ABI, lists the presets and parameters, plays a phrase with per-note pitch and pressure, tags each note with its own id and hears back from `ended()` when each is over, and writes a WAV.

  ```
  build/sdk/examples/c_host build/sdk/components va va.wav
  ```

- **From Rust, through awva-host.** A crate of your own depends, by path to an awva checkout, on `awva-host` (an engine's component as every awva host has it: an instance, and its block driver, which plays 32-frame blocks at any buffer size; the offline renderer; WAV) and `awva-sdk` (awva's engines linked in, by name, or any component library by its path; MIDI files). The component takes MIDI 2.0, MIDI 1.0 and MPE itself. [`examples/mpe_file`](examples/mpe_file/src/main.rs), a crate of its own, plays a standard MIDI file, MPE or plain, through an engine in an audio loop of 512-frame buffers, as a sound card's callback would, sample for sample as `awva_render --midi IN.mid --ftz` renders it; `--demo` writes an MPE file to try.

  ```
  cargo run --release --manifest-path examples/mpe_file/Cargo.toml -- --demo demo.mid
  cargo run --release --manifest-path examples/mpe_file/Cargo.toml -- demo.mid demo.wav va
  ```

How the MIDI messages map to the engines' controls: [docs/midi.md](docs/midi.md).

## Presets

A preset is one JSON file, `awva-preset/1` (`dsp/include/awva/preset.h`): the engine's id and its parameter schema hash, a title, description, tags, the hero parameters, every parameter **by name**, and the modes. The same format is used by the factory presets, the component (`load_preset` / `save_preset`, `rust/awva-component/src/preset.rs`: load with a report, save), awva's programs (`awva_presets`) and an embedded host's preset store (`preset.h`).

A preset survives an engine's versions by name, with no migration code. A value out of range is clamped, a name the engine no longer has is skipped, and a parameter the preset doesn't name gets its default; each is reported. Another engine's preset is refused.

The factory presets are the files in `presets/`, and nothing else: each engine reads its files at compile time (`rust/engines/<engine>/src/presets.rs` lists them, `include_str!`). A file that lacks a parameter or has one out of range doesn't compile. To change one, edit the file; to add, remove or retitle one, run `cmake -P tools/presets_inc.cmake` too (the test `presets_inc` fails if that was forgotten). The contract proves that each file, loaded by name, plays bit for bit as the engine's preset, and each file is the bytes its engine saves (`save_preset`, without a version: `awva_presets export presets` writes them so).

The golden renders (`sdk/tests/goldens/renders.txt`, the tests `golden.*`) hash every engine and preset on the scripted performances and on the MIDI phrases (`sdk/tests/goldens/*.ump`: MPE, MIDI 2.0 and a controller's own sensors), and every engine on the phrases in mono and at a control rate of 500 Hz too: a change of any engine's output, or of the MIDI mapping, fails them. They hold their levels too, never louder (`sdk/tests/goldens/levels.txt`): a render fails when its true peak is more than 0.1 dB over its baseline's or its RMS more than 0.5 dB from it. The baselines are a log of sections, each with the reason it was accepted. After an intended change, `tools/goldens/update.sh <build dir>` rewrites the hashes, with `--reason "<why>"` when some render's levels moved past those (it appends a section with their new baselines), and `awva_render --compare <old.f32>` says by how much the sound moved.

Licence: Apache-2.0 (`LICENSE`, `NOTICE`). `PROVENANCE.md` says where each file comes from. Apache-2.0 code can be included in GPL-3.0 projects (the FSF lists Apache-2.0 as GPLv3-compatible), not the other way round.
