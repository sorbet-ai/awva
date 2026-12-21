# The awva plugins

[awva](../README.md) is a set of portable, expressive per-note sound engines. The same engine code runs on PCs and on embedded devices, and is played by MIDI 2.0 and MPE. The plugins (this directory, built from the engines in this repository) bring the engines to DAWs: every engine as a CLAP, a VST3 and an Audio Unit (AUv2), also played by CLAP note expressions.

- **Formats:**
  - CLAP on Windows, macOS and Linux;
  - VST3 on Windows, macOS and Linux;
  - AUv2 on macOS.
- **Platforms:** Windows x64; macOS 11 or later, universal (arm64 and x86_64); Linux x64 (built and tested on Ubuntu 24.04; the editor loads libX11, libxcb and xkbcommon at run time, which every X11 desktop has).
- **Input:** per-note expression in every format, by each format's own events (see [Expressive input](#expressive-input)):
  - CLAP: notes with per-note pressure, tuning and brightness expressions; MIDI 2.0 (UMP, the preferred dialect); MIDI 1.0 and MPE;
  - VST3: notes with poly pressure and the tuning and brightness note expressions; MPE through the MIDI controllers of all 16 channels;
  - AU: MIDI 2.0 (the AU asks its host for it); MIDI 1.0 and MPE, which the system hands the AU as MIDI 2.0.

  CLAP notes on distinct channel and key pairs can overlap within the engine's voice limits. A new note on the same pair takes over the previous one. The allocator prefers a free voice, then a released voice, then a quieter held voice if available.
  The plug-in tracks 128 notes. It retries a refused NOTE_END at frame 0 of the next process call and keeps the slot until delivery, reset or deactivation. It also buffers up to 128 refused endings for additional notes it could not play. Beyond that limit the host must accept those immediate endings to receive them.
- **Output:** stereo: the engine through the master effects (`rust/awva-fx`, the same as the board's: drive, phaser, chorus, tremolo, delay, plate reverb, width, level, limiter; at the board's defaults, a touch of chorus and a light plate), their parameters after the engine's and mono (module `effects/<group>`), kept in the state.
- **Editor:** the awva app's screen, to `../app/DESIGN.md`: the presets, the hero knobs, every
  parameter, mono, light and dark. It is a child window of the host's (baseview: an HWND on Windows,
  an NSView on macOS, an X11 window on Linux, on a thread of its own there), painted on the CPU
  with tiny-skia, its type set from DM Sans by rustybuzz, the same pixels on every OS. Its changes
  reach the host as CLAP gestures and values. Between host flushes, repeated moves of the same parameter are combined into the latest value. This applies through the
  VST3 and AU views as well (clap-wrapper). The design tokens and the parameters' icons are
  the app's, from one source (awva-desktop's `design`, `../app/desktop`, generated from `../app/design/tokens.json`, and
  awva-icons, `../app/icons`, from `../assets/icons`), and so are the hero knobs, the values' text and the ribbons; the font
  (DM Sans, OFL) and the logo are in the binary, and nothing is installed. The theme follows the OS unless chosen in the editor (on Linux the
  OS's is taken as light), for every awva plugin (`plugin-editor.json` in awva's folder, the app's:
  `%APPDATA%\awva`, `~/Library/Application Support/awva`, `~/.local/share/awva`). `ctest -R editor_shot` renders it offscreen in both
  themes (`build/editor_shots/`: awva-plugin's example `editor_shot`).
- **Presets:** each engine's factory presets, in their order, in every format:
  - CLAP: preset-discovery, with the factory presets as the plugin's location, and preset-load;
  - VST3: the plugin's preset list, the program list of its root unit;
  - AU: its factory presets.

  A preset file (`awva-preset/1`, `.preset.json`, as in awva's `presets/`) loads through CLAP preset-load from its path.
- **State:** a project saves the sound as an `awva-preset/1` file, and a project restores it exactly. It also stores the output level, mono and the factory preset the sound started from (see below).

All the plugins come from one generic plugin in Rust, `awva-plugin/` (its parts: `awva-plugin/src/lib.rs`), which sees only CLAP (through clack) and awva's engine component ABI (`nsc.h`, as `../rust/awva-component`'s types). Each engine's plugin is a static library of it with that engine's component (`awva-plugin/engines/<engine>.rs`, an example of the crate: `awva_plugin::export!`), and CMake links it as the CLAP, and through clap-wrapper as the VST3 and the AU. The plugin takes everything it shows from the component's descriptor: the name, summary, parameters, factory presets, voices and tail.

## The standalone app

`../app/` is awva as an instrument of its own, for Windows and macOS: an engine and preset picker, the
hero knobs, MIDI 2.0, MPE and MIDI 1.0 in, and audio out behind a safety chain. It is Rust: its
core (`app/core`) and its UI on GPUI (`app/awva-app`). Its built-in engines are built here with the
plugins, and so are its checks against them (it plays what they play: `ctest -L app` checks each
engine's output against its CLAP's, bit for bit). It also plays engine packages from a
folder, so new builds of an engine can be played without rebuilding anything. See
[app/README.md](../app/README.md) and [app/DESIGN.md](../app/DESIGN.md).

## The engines

| engine | name | what it is | parameters | factory presets | voices | AU subtype |
|---|---|---|---|---|---|---|
| accordion | Accordion | free-reed accordion: registers, musette tuning, reed chambers, cassotto, a shared bellows | 43 | 9 | 10 | Acco |
| bowed | Bowed Strings | bowed strings: friction-driven waveguide strings, modal body, section | 38 | 9 | 10 | Bowe |
| brass | Brass | brass: a lip source and a physical bore, bell, mutes | 51 | 9 | 10 | Bras |
| ep | Electric Piano | electric pianos: modal tines and reeds, pickups, damper | 31 | 14 | 10 | Ep__ |
| modal | Modal | tuned percussion: banks of damped resonators, struck or rubbed | 22 | 6 | 10 | Moda |
| reed | Reed | single reed: clarinet to saxophone, one model, timbre morphs the bore | 2 | 0 | 10 | Reed |
| sine | Sine | the minimal example engine: one sine per voice, level from pressure; timbre and pressure add harmonics, pressure a vibrato | 4 | 0 | 10 | Sine |
| va | Virtual Analog | virtual analog: saw/pulse/sub oscillators, sync, ladder-style filter, envelopes | 56 | 8 | 10 | Va__ |
| wind | Wind | woodwinds: reed and jet driven bores, cylindrical and conical | 38 | 9 | 10 | Wind |

The parameters are the engine's, plus the component's `output` level (0 to 2, default 1). Every plugin also has a `mono` parameter (id 1), which switches the engine to mono: one voice, its notes slurred.

The name is the engine's title (`nsc_desc.name`); the id is its short name (`nsc_desc.id`).

**Identity:**
- The plugin id is `com.sorbet-ai.awva.<engine>`, and the vendor is "Sorbet AI".
- The files are `awva_<engine>.clap`, `.vst3` and `.component`. On Windows the `.vst3` is the VST3 folder bundle (`Contents/x86_64-win/`).
- The AU type is `aumu` and its manufacturer code is `Awva`.
- The subtype is the engine id's first four letters, the first capitalised, padded with `_`. The build stops if two engines would share a subtype.

## Presets and state

**Factory presets.** The presets come from the component's descriptor, so each plugin lists exactly its engine's factory presets, by name and in their order. clap-wrapper builds the VST3's and the AU's lists from the plugin's own preset discovery.

**The state.** A host's save and restore of the plugin use the sound as an `awva-preset/1` JSON file, as the component's `save_preset()` writes it: the engine, the title, the heroes, and every parameter by name. One more key holds the plugin's own settings, which a preset reader skips:

```json
"awva-plugin": {"output": 1, "mono": false, "factory_preset": "brass"}
```

- `output` is the component's output level. It is not part of a preset.
- `mono` is the `mono` parameter (one voice).
- `factory_preset` is the factory preset the sound started from, by its name (a preset's identity: its place in the list may change from one version of the engine to the next), or null for none.

**Restoring.**
- **A sound made from a factory preset** is restored the way it was made: the preset by its name, then the values that differ from it. The component has that preset as its own again, with its heroes and `preset()`, and a sound edited after a preset comes back bit for bit.
- **Any other sound** is read by the component's `load_preset()`.

The info proof checks that a restored project gives the same sound, bit for bit, and saves the same state text again. It does this on every engine, for four cases:
- the defaults;
- random parameters;
- a factory preset;
- a factory preset followed by random parameters.

A state from another engine, or text that isn't a preset, is refused.

## Building

You need CMake 3.25 or later, Ninja, Python 3, git and rustup (the plugins' Rust, the hosts' workspace's, is pinned by `../rust-toolchain.toml`, which rustup installs; the validators need Rust 1.95 or later), plus one of:
- **Windows:** Visual Studio 2022 (its libraries) and LLVM clang.
- **macOS:** Xcode's command line tools and Homebrew's cmake and ninja.
- **Linux:** clang, pkg-config and the X11 headers (Ubuntu: `ninja-build clang pkg-config libx11-dev`, and at run time `libx11-xcb1 libxkbcommon-x11-0`; `xvfb` to run the proofs and pluginval without a display).

From the repository's root (a clone of github.com/sorbet-ai/awva):

```
./fetch_deps.sh --validators
plugins/build.sh all          # configure, build (plugins/build/), and run the proofs (ctest -L plugin)
plugins/tools/validate.sh     # clap-validator, pluginval 10, and on macOS auval -strict
plugins/tools/package.sh windows-x64   # or macos-universal, linux-x64: dist/awva-plugins-<version>-<platform>.zip
```

`ci/plugins.sh` runs all of it as CI does, the app's build, tests and smoke run too.

**The engines** are this repository's (`rust/`, `sdk/`, `component/`, `presets/`): an engine change is in the plugins' and the app's next build, and the same commit's CI proves them against it (the proofs below, and `app.<engine>.equals_plugin`). There is no pin to bump.

**Dependencies:** `fetch_deps.sh` puts each one in its own directory under `plugins/deps/`. Each is checked against a pinned commit or SHA-256. clap-wrapper and clap-validator are git submodules under `plugins/third_party/`, pinned to commits of Sorbet AI's forks ([docs/forked_dependencies.md](docs/forked_dependencies.md)); so is the app's ioquay (`app/core/third_party/ioquay`). They are `update = none` in `.gitmodules`, so a project that takes awva as a submodule (a firmware, recursively) never fetches them: `fetch_deps.sh` checks them out (`git submodule update --init --checkout`) and builds clap-validator from its source.

**Proofs:** `ctest -L plugin` runs these on each engine.
- **info:** the plugin matches its component: the same id, name, parameters and presets. It also checks:
  - the ports;
  - preset loading, by index and from each of awva's preset files, which give their factory preset's values bit for bit;
  - a state round trip, both active and inactive;
  - that a restored project is exact, in the four cases above.
- **conformance:** awva's `awva_conformance`, the component ABI's conformance checks, one ctest per check (`plugin.<engine>.conformance.<check>`) (awva's `docs/conformance.md`), on the engine's component as the plugins build it: the same `awva_add_component`, here built as a loadable library. A component change that breaks the ABI contract fails the plugins job too. The engines' known failures are awva's own (`sdk/tests/known_failures.cmake`), and they are reported as warnings, as they are in awva.
- **vst3_presets:** a minimal VST3 host (`tests/vst3_host_test.cpp`, the VST3 SDK's hosting module) reads the VST3's preset list. It must hold the factory presets, by name and in order.
- **expressive.clap, .vst3, .au:** the same expressive performances through each format's own events, against awva_render's render of their UMP stream, bit for bit (see [Expressive input](#expressive-input)).
- **midi:** a Standard MIDI File (`tests/test_midi.h`: MPE notes with bends, pressure and CC74, a master-channel note, the pedal) in the MIDI dialect, each message at the frame `awva_render`'s MIDI file reader gives it (its time rounded to the nearest frame). The output must equal `awva_render --ftz --midi`'s, bit for bit, at 48 and 44.1 kHz and host blocks of 256, 1, 33 and random sizes. The plugin and the renderer take MIDI by the same integer-frame step rule.
- **ump:** MIDI 2.0 and MIDI 1.0 input, polyphonic and mono, at 48 and 44.1 kHz and host blocks of 256, 1, 33 and random sizes. The output must equal, bit for bit, the engine's own component library given the same UMP at the same frames.
- **notes:** CLAP notes and expressions must give the same output as their MIDI 2.0 translation, whatever the host block size, with a NOTE_END for each note.
- **many:** 20 overlapping CLAP notes, each with its own brightness:
  - every note sounds: without it, the output differs;
  - every note's brightness is its own: changing it changes the output (checked for the engines that read y);
  - the test host accepts exactly one NOTE_END with each note’s id.

None of the proofs or validators opens an audio device.

## Expressive input

The proof `plugin.<engine>.expressive.<format>` plays the same two performances (`tests/expressive.h`) through each format's own events. The output must equal, bit for bit, `awva_render --ftz --ump`'s render of the UMP stream that the format carries to the engine. It runs at 48 and 44.1 kHz, in host blocks of 128 (CLAP: 256), 1, 33 and random sizes.
- **per-note:** five overlapping notes on three channels, two of them on the same key. Each has its own pressure, tuning and brightness, and every value is exact in every format.
- **MPE:** the bend range set by RPN, five notes on member channels, each channel's pitch bend, pressure and CC74, and the master channel's bend.

Each check also confirms that the per-note pressure, tuning and brightness each change the output. Brightness is checked for the engines that read timbre.

| format | per-note | MPE | the UMP the engine gets |
|---|---|---|---|
| CLAP note expressions | notes; pressure, tuning, brightness expressions | (MIDI dialect) | MIDI 2.0 Note On/Off (16-bit velocity), Poly Pressure, Registered Per-Note Controllers 3 (Pitch 7.25) and 74 (brightness) |
| CLAP MIDI2 (UMP) | the UMP as it is | the UMP as it is | the same |
| CLAP MIDI / MIDI_MPE | (MPE) | MIDI 1.0 bytes | MIDI 1.0 in UMP |
| VST3 | notes; poly pressure events; tuning and brightness note expressions | notes; each channel's pitch bend, channel pressure and CC74 as its MIDI controllers' parameter changes (IMidiMapping) | per-note as CLAP's; MPE: notes as MIDI 2.0, controllers as MIDI 1.0 |
| AU | MIDI 2.0 event lists | MIDI 1.0 (MusicDeviceMIDIEvent, or MIDI 1.0 event lists) | per-note as it is; MPE as the UMP spec's default MIDI 1.0 to 2.0 translation |

**What a format can't carry exactly:**
- **No format lacks a per-note dimension.** Each one carries per-note pressure, pitch and timbre: through note expressions (CLAP, VST3), MIDI 2.0 per-note messages (CLAP, AU), or MPE channels (every format).
- **VST3 MPE velocities:** VST3 notes carry 32-bit float velocities, so the engine gets an MPE note's velocity as MIDI 2.0's 16 bits, not MIDI 1.0's 7. The physical models are chaotic, so this tiny change gives a different waveform: up to -65 dBFS from the MIDI 1.0 path (brass), -72 dBFS for bowed, and -98 to -106 dBFS for the others. It is not a different sound.
- **VST3 MIDI controllers:** clap-wrapper turns a host block's parameter changes into MIDI by their last point. So a channel's bend, pressure or CC74 changes at most once per host block, at that point's frame.
- **VST3 per-note values** are float32 (pressure) or double (note expressions). The proofs' values are exact in both; a host's arbitrary value is rounded to float32 before the 32-bit MIDI 2.0 word.
- **AU MIDI 1.0:** the AU asks for MIDI 2.0, so the system translates MIDI 1.0 (min-center-max scaling, the RPN as a Registered Controller). The engine then hears MPE at MIDI 2.0's resolution, not as the MIDI 1.0 bytes.

## Performance

CPU load as a % of one core, at 48 kHz in host blocks of 128. The workload is 1 / 4 / 10 notes held, each with its pressure, tuning and brightness moving every 10 ms, and each figure is the best of 5 runs of 4 s. "component" is the bare engine component given the same UMP; the formats' extra cost over it is the wrapper's.

**Windows** (the GitHub windows-2022 runner, x64):

| engine | component | CLAP | VST3 |
|---|---|---|---|
| accordion | 0.28 / 0.45 / 0.78 | 0.30 / 0.48 / 0.83 | 0.30 / 0.47 / 0.83 |
| bowed | 0.17 / 0.62 / 1.52 | 0.20 / 0.65 / 1.57 | 0.20 / 0.65 / 1.58 |
| brass | 0.22 / 0.81 / 1.97 | 0.24 / 0.84 / 2.03 | 0.25 / 0.86 / 2.05 |
| ep | 0.19 / 0.30 / 0.53 | 0.22 / 0.33 / 0.58 | 0.21 / 0.34 / 0.58 |
| modal | 0.07 / 0.20 / 0.46 | 0.08 / 0.23 / 0.51 | 0.09 / 0.23 / 0.52 |
| reed | 0.19 / 0.67 / 1.62 | 0.20 / 0.69 / 1.68 | 0.21 / 0.70 / 1.68 |
| sine | 0.04 / 0.11 / 0.26 | 0.06 / 0.14 / 0.30 | 0.06 / 0.14 / 0.30 |
| va | 0.20 / 0.70 / 1.72 | 0.22 / 0.73 / 1.76 | 0.22 / 0.74 / 1.78 |
| wind | 0.20 / 0.61 / 1.40 | 0.22 / 0.64 / 1.45 | 0.23 / 0.63 / 1.46 |

**macOS** (the GitHub macos-15 runner, arm64):

| engine | component | CLAP | VST3 | AU |
|---|---|---|---|---|
| accordion | 0.18 / 0.28 / 0.50 | 0.20 / 0.31 / 0.53 | 0.21 / 0.32 / 0.54 | 0.21 / 0.32 / 0.54 |
| bowed | 0.12 / 0.40 / 1.03 | 0.13 / 0.41 / 1.08 | 0.14 / 0.44 / 1.08 | 0.14 / 0.43 / 1.05 |
| brass | 0.14 / 0.46 / 1.12 | 0.15 / 0.47 / 1.15 | 0.16 / 0.49 / 1.16 | 0.16 / 0.46 / 1.10 |
| ep | 0.10 / 0.19 / 0.39 | 0.11 / 0.21 / 0.42 | 0.13 / 0.23 / 0.45 | 0.12 / 0.22 / 0.41 |
| modal | 0.06 / 0.17 / 0.40 | 0.08 / 0.19 / 0.43 | 0.08 / 0.20 / 0.44 | 0.08 / 0.19 / 0.43 |
| reed | 0.12 / 0.44 / 1.04 | 0.14 / 0.45 / 1.08 | 0.15 / 0.45 / 1.03 | 0.14 / 0.43 / 1.02 |
| sine | 0.04 / 0.09 / 0.19 | 0.05 / 0.11 / 0.22 | 0.05 / 0.11 / 0.23 | 0.05 / 0.11 / 0.22 |
| va | 0.21 / 0.76 / 1.81 | 0.22 / 0.78 / 1.90 | 0.22 / 0.78 / 1.93 | 0.22 / 0.80 / 1.82 |
| wind | 0.15 / 0.45 / 1.07 | 0.16 / 0.47 / 1.13 | 0.17 / 0.45 / 1.11 | 0.19 / 0.58 / 1.18 |

Every engine runs 10 voices in under 4 % of one core, in every format. Each format adds about 0.02 to 0.15 % over the bare component, within the runners' noise.

**Latency:** every format reports 0 samples, since the plugin never delays its output. A Note On takes effect at the first 32-frame boundary at or after its timestamp, so the grid adds 0 to 31 frames, plus the engine's own onset (32 for modal, 64 for ep, about 150 for brass). This is the same in every format.

`plugins/build.sh bench` makes the tables (`plugins/build/bench/table.md`). CI runs it on Windows, macOS and Linux as a regression check: every format must stay under 25 % of a core at 10 voices, and at most twice the bare component's load plus 0.5 %.

## Validators

The last run gave the same result on Windows, macOS and Linux (pluginval and the editor's tests under Xvfb there; auval is macOS's):

| engine | clap-validator (fork of 0.4.1), every test | pluginval 1.0.4, strictness 10 (VST3) | auval -strict (AU) |
|---|---|---|---|
| all 10 engines | pass | pass | pass (0 warnings) |

clap-validator runs all its tests, the preset-discovery ones included. It is built from Sorbet AI's fork, and clap-wrapper is a fork too: [docs/forked_dependencies.md](docs/forked_dependencies.md) lists their changes. The plugins refuse sample rates outside the engines' own range (`min_rate` .. `max_rate`, 11.025 to 192 kHz), as CLAP allows; the validator skips those rates, and the info proof checks the range.

## Timing

The plug-in sets control_hz to 0. The engine takes events every 32 frames, once per render block (0.667 ms at 48 kHz). A host block can end inside a 32-frame block. An event in the rest of that block then arrives after the block was rendered.
- The plugin gives such an event to the next block as a late event, with a negative frame (`nsc_event.frame`, -31 .. -1).
- The engine takes it at the step its own frame is due at.
- So any host block size gives the same samples at any sample rate. The midi and ump proofs check this at 44.1 and 48 kHz.

The supported sample rates are the engines': 11.025 to 192 kHz (`nsc_desc.min_rate` .. `max_rate`).

## Signing

The plugins are signed by the app's signing script, `../tools/sign.sh`, which `tools/package.sh` runs on the archive's bundles:
- macOS: Developer ID with the hardened runtime, each bundle; then the archive notarized and each bundle stapled;
- Windows: Authenticode through Azure Artifact Signing, each binary (a `.clap`, the binary in a `.vst3`).

It is off: `SIGNING: "false"` in the workflow, and `ci/local.sh` runs unsigned unless `SIGNING=true`. It takes the same credentials as the app, by the same names, from the repository's secrets or from fnox: [../app/README.md](../app/README.md), "Signing", lists them.

Until then, the macOS bundles are signed ad hoc (with the hardened runtime, as a signed build), and macOS will quarantine them when they are downloaded; the Windows binaries are not signed.


## Releases

A tag `v<version>` must match awva's version, the hosts' workspace's in `../Cargo.toml` (the plugins' and the app's: `plugins/CMakeLists.txt` reads it; `ci/release.sh`). It publishes a GitHub release, "awva v<version>", with:
- `awva-plugins-<version>-windows-x64.zip` (CLAP, VST3);
- `awva-plugins-<version>-macos-universal.zip` (CLAP, VST3, AU);
- `awva-plugins-<version>-linux-x64.zip` (CLAP, VST3);
- the app's: `awva-app-<version>-windows-x64.msi` and `.zip`, `awva-app-<version>-macos-universal.dmg` and `.zip`, `awva-app-<version>-linux-x64.tar.gz` ([../app/README.md](../app/README.md));
- `SHA256SUMS`.

Each plugins archive holds `THIRD-PARTY-NOTICES.txt` (the Rust crates and DM Sans: `../tools/notices.sh plugins`, the CI's licence check) and the other licence texts in `licenses/`.

## Licensing

- **The source here:** Apache-2.0 (the repository's `LICENSE`), Copyright 2026 Sorbet AI. Every file carries an SPDX header, and `NOTICE` lists what the binaries include.
- **The binaries:** every dependency they are built from is under a permissive licence (Apache-2.0, MIT, BSD-3-Clause or public domain), so none of the CLAP, VST3 or AU binaries contains GPL code.
- **VST3 binaries:** they are built with the VST3 SDK 3.8.0, which Steinberg released under the MIT licence in October 2025. That covers the whole SDK, including the parts clap-wrapper compiles (`base`, `pluginterfaces`, `public.sdk`).

| dependency | version | used in | licence |
|---|---|---|---|
| awva (engines, component, SDK) | this repository | every binary | Apache-2.0; includes fastapprox's fastpow2 (BSD-3-Clause) and Faust fast.lib coefficients (Apache-2.0) |
| CLAP SDK | 1.2.10 | every binary (headers) | MIT |
| clap-wrapper (with fmt and the PreSonus extensions header) | Sorbet AI's fork of 0.17.0 (`third_party/clap-wrapper`) | VST3, AU | MIT (fmt: MIT; PreSonus header: public domain) |
| the plugin's Rust crates: clack (CLAP), baseview (the editor's window), softbuffer, tiny-skia, rustybuzz and ttf-parser, png, and theirs | `Cargo.lock` | every binary | each one that `../tools/licences/about.toml` accepts (each crate's, with its text: the archive's `THIRD-PARTY-NOTICES.txt`) |
| DM Sans (the editor's font) | `../app/assets/fonts` | every binary | OFL-1.1 |
| VST3 SDK (base, pluginterfaces, public.sdk) | 3.8.0 (build 66) | VST3 | MIT |
| AudioUnitSDK | 1.1.0 | AU | Apache-2.0 |
| doctest | awva's `third_party/doctest` | tests only | MIT |
| clap-validator | Sorbet AI's fork of 0.4.1 (`third_party/clap-validator`) | CI only, not shipped | MIT |
| pluginval | 1.0.4 | CI only, not shipped | GPLv3 |

VST is a trademark of Steinberg Media Technologies GmbH.
