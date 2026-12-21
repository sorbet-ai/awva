# awva, the standalone app

The awva engines as an instrument of their own, for Windows, macOS and Linux: pick an engine and a
preset, shape it with its hero knobs, play it from any MIDI 2.0, MPE or MIDI 1.0 controller. The
same design is what the plugins show in a DAW, drawn natively (`DESIGN.md`).

- **`core/`**: the devices and the threads around the sound: MIDI in, audio out, the settings, in
  Rust (the crate `awva-core`), and `awva_app_cli`. Everything without a device is awva-host's
  (`../host`), the plugins' too: loading the engines through their C ABI
  (`component/include/nsc/nsc.h`, ABI 9) from their libraries and packages, the catalog and its
  presets, the player (the engine in 32-frame blocks, the master effects, the safety chain) and
  offline renders; so the app plays what the plugins play: `ctest -L app` (the plugins' build)
  checks every engine's output against its CLAP's, bit for bit. Audio and MIDI are ioquay's (C,
  `core/third_party/ioquay`), through `core/ioquay-sys`.
- **`awva-app/`**: the UI, in Rust on [GPUI](https://github.com/zed-industries/gpui) (pinned by
  commit in the hosts' workspace, `../Cargo.toml`, with the plugins: one version, one lock). It calls the core directly and holds no logic: what it shows comes from
  the core, and what the user does goes to the core.
- **`desktop/`**: `awva-desktop`, what the app and the plugins share above awva-host: their look
  (`design`: the design tokens, generated) and awva's folders of the user's (`paths`).
- **`icons/`**: `awva-icons`, the parameters' icons (`../assets/icons`) as shapes, drawn the same by
  the app, the plugins' editor and any other product on awva (a git dependency on this crate): a
  `Draw` for any renderer; feature `gpui`, the pen the app paints with and an icon as an element;
  feature `svg`, the SVGs flattened (the generator's). Its docs (`src/lib.rs`) are the API.
- **`awva-gen/`**: the design tokens (`design/tokens.json`) as awva-desktop's `design` (the app's and
  the plugins' editor's) and the plugins' test hosts' C++, and the parameters' icons as awva-icons'
  `src/shapes.rs`, from their one source.

## What it does

- **Engines:** the built-in engines (awva's component libraries, beside the app), and your own
  engine packages from a folder (below), listed by their labels.
- **Presets:** the engine's factory presets, and a package's preset files. A saved package preset is identified by its section tag, so duplicate display titles survive a restart.
- **The heroes:** the preset's hero parameters (else the engine's) as knobs; every parameter on
  request; mono.
- **MIDI in:** each input port can be turned off in Settings. Ports with the same name show their ioquay IDs. The app remembers each ID separately and releases that port's keys and pedal on disconnect. When several inputs hold the same channel and key, the last release closes the gate.
  - Windows: WinMM, and Windows MIDI Services' MIDI 2.0 endpoints as UMP (the endpoint listed instead
    of the WinMM port the service makes for it). Where Windows MIDI Services runs (Windows 11), ports
    are multi-client, so another app can have the controller open at the same time. Without it a USB
    port is single-client: a port another app holds is shown as busy (footer and Settings) with what
    to do.
  - macOS: CoreMIDI; a MIDI 2.0 source as UMP, a MIDI 1.0 source as MIDI 1.0 (up-converted by the
    engine component, as in the plugins). Linux: the ALSA sequencer.
  - Audio and MIDI are ioquay's (`core/third_party/ioquay`, Sorbet AI's native audio and MIDI
    library).
  - MPE as the MPE spec has it: the zone from the MPE Configuration Message, each note's pitch bend
    at the bend range the controller sets (RPN 0, 48 semitones by default), channel pressure (or
    poly pressure), CC74. MIDI 2.0: per-note pitch, pressure and timbre. All of it is the engine
    component's own decoding (awva's `rust/awva-component/src/midi/ump.rs`), as in the plugins. A new engine is given the
    controller's MPE Configuration Message and bend range again.
- **Audio out:** Windows: WASAPI in shared mode by default (the Windows mixer and volume stay in
  the path), one device period queued; on the default output or the one chosen. Exclusive mode on request
  (Settings > audio output): the device to awva alone, its smallest buffer (or 256, 512 frames), its
  own format; awva then applies the Windows volume itself (the endpoint's level and mute,
  ramped, as the mixer would; left to the device where it does it in hardware), and a device whose
  volume can't be read plays shared. A Bluetooth output (its bus driver, BTHENUM or BTHLE, from the
  endpoint's devnode and topology) offers no buffer choices: its wake-ups come in the radio's bursts,
  so its buffer starts at the device's default period, doubles on its glitches (2 in 30 s), and past
  twice that period it plays shared, the reason in the footer; what it learned is kept for the next
  start ("Try exclusive again" measures it again). Wired and USB outputs play the buffer chosen.
  macOS: CoreAudio, a 128-frame buffer. Linux: ALSA (the sound server's PCM by default).
- **The output:** Settings > audio output lists System default and every output device (each
  marked Bluetooth, USB or wired: on Windows by its bus driver, on macOS by its transport type, on
  Linux by its card's driver). The choice is kept in this computer's settings; shared or exclusive
  and the buffer apply to it. Switching opens the stream again as at the start (faded in, at -12 dB
  at most). A saved output that isn't there plays the default, and a line says so; on Windows and
  macOS it plays again when it comes back.
- **The delay, key to sound:** shown part by part (Settings; the total in the footer), each figure
  measured or as the driver reports it: MIDI in to output (measured, min/mean/max: a message plays
  from the next buffer rendered, under one period from its arrival), the engine's 2 ms step and
  32-frame block, the output queued, the device's own latency. `awva_app_cli devices` asks the
  default output its bus, rates and periods and lists every output, without opening a stream.

## Safety

- The app starts at -18 dB, or at the level you left it at, but never louder than -12 dB, and fades
  in over 300 ms.
- A true-peak limiter at -1 dBTP is always on after the level (1.4 ms look-ahead, inter-sample peaks
  by 4x oversampling). Below its ceiling it passes the samples exactly.
- A hard ceiling at 0 dBFS after it.
- An engine whose own output isn't finite, or passes awva's bound (16, the conformance contract's
  loudest: the output is nominal +-1), is muted and reset at once, checked before the effects. A
  package's engine that does it is stopped until you choose another engine.
- The OS's volume applies after all of this.

## Your engines: packages (`.awvapkg`, awva-package/2)

An engine build ships as one file, `<id>-<slug>.awvapkg`. The same file is loaded by:
- this app (its PC image);
- an embedded instrument and its virtual twin (their own images, through their firmware's module
  store), to which a controller app sends it unchanged.

The app reads them from:
- Windows: `%APPDATA%\awva\engines\`
- macOS: `~/Library/Application Support/awva/engines/`
- Linux: `$XDG_DATA_HOME/awva/engines/` (`~/.local/share/awva/engines/` by default)

**The format** is awva's [docs/packages.md](../docs/packages.md): the container
(`component/include/nsc/package.h`, read and written by the crate `rust/awva-package`), the image
targets and the manifest. What the app makes of the manifest:

- `label`: the name the app lists it by. The engine's title and version come from its image.
- `awva`: the awva commit the images are built on. It must be the commit this app is built from
  (the checkout's, when the core is built); a package built on any other is refused without
  loading it, as "built for a
  different awva".
- `images`: the targets in it. An empty list makes a **presets-only** package: new presets for the
  built-in engine `id`.

**What the app checks:**
- the header and section CRCs, format 1, the ABI;
- the pin;
- that an image for this computer is present.

A refused package is listed with its reason.

**What it loads:**
- the image, from a copy, so the package can be written again while it plays;
- the factory presets, then the package's preset sections in tag order. A preset of another engine
  is listed as refused.

Each package is its own entry, even if it has the same engine id as a built-in or another package.
A package is written as `<name>.awvapkg.tmp` and then renamed, so the app never sees half of one.

**Making one:** `app/tools/iterate.sh` (below) for an engine change. Or awva's packager directly:
`awva-package host <library> <manifest.json> <tag> <toolchain> <x.nscm>`, then
`awva-package package <x.awvapkg> --image <tag>=<x.nscm> --manifest <manifest.json> --label <text> --awva <commit>`
(`rust/awva-package`, docs/packages.md).

**Checking one without the app or a device:**
- `plugins/build/app/awva_app_cli list` lists every engine and package, with why one is refused.
- `awva_app_cli check --engine package:<name> [--against builtin:<id>]` renders every preset
  offline through the app's own path, and compares them with another engine.

## The iteration loop

`app/tools/iterate.sh ENGINE [--presets-only] [--label TEXT] [--cli PATH]`:
1. It builds an engine change into `<engine>-iter<n>.awvapkg`. ENGINE is any engine of the app's
   awva commit: the commit the check's CLI is built on, as the app. The change is in this checkout
   (uncommitted, or committed after that commit); its nsc.h is checked against that commit's. The
   package is built with awva's own sdk and packager (`build/iterate`).
2. It checks the package as the app plays it (`awva_app_cli check`: every preset finite and
   sounding), and compares it with the built-in engine, preset by preset. The CLI is
   `plugins/build/app/awva_app_cli`, built first (`plugins/build.sh app`) when it isn't and the
   engines have no uncommitted change, so its built-ins are the app's, never the change.

The running app lists the package within two seconds, because it scans the folder again whenever
it changes. Ctrl+R / Cmd+R, or "Rescan your engines", rescans at once.

`--presets-only` packs `presets/<engine>/` as a presets-only package, with no build. An unchanged
checkout gives a package that plays bit for bit as the built-in engine.

## Running

```
awva [--no-audio] [--no-midi] [--hidden] [--engines-dir DIR] [--images-dir DIR] [--probe-wav FILE] [--exit-after S]
```

- `--no-audio`: no audio device; the core's null sink asks for audio in real time instead.
- `--no-midi`: no MIDI port is opened.
- `--hidden`: no window, the core alone (no display needed; no Dock icon on macOS).
- `--engines-dir DIR`: the packages folder (default: awva's, in the user's data folder).
- `--images-dir DIR`: where the packages' images are copied out and loaded from (default: awva's
  cache; a scan removes the copies no package has any more, nothing else). Tests and CI give their own.
- `--probe-wav FILE`: every output sample, after the safety chain, also written to FILE (32-bit float).
- `--exit-after S`: quit after S seconds.

Smoke runs on someone's machine use `--no-audio --no-midi --hidden`.

## Building

The built-in engines first, with the plugins (from the repository's root; they are awva's package
libraries, built with the plugins' toolchain):

```
./fetch_deps.sh                          # the submodules (ioquay among them) and the SDKs
plugins/build.sh build                         # plugins/build/app: the built-in engines, awva_app_cli, render_equal
ctest --test-dir plugins/build -L app          # a smoke run, the app against each plugin
```

(`plugins/build.sh app` builds the built-in engines and the core's executables alone, without the
plugins.) Then the app (Rust: the toolchain of `../rust-toolchain.toml`, which rustup installs; macOS
needs only the Command Line Tools, no Xcode; CMake, which builds ioquay; libclang, with which
bindgen declares ioquay's API from its headers: LLVM's on Windows, the Command Line Tools' on macOS,
libclang1 (clang's package) on Linux), whose tests take the
built-in engines from `plugins/build/app/engines` (`AWVA_BUILTIN` another folder):

```
# (in the repository's root: the hosts' workspace)
cargo test -p awva-app -p awva-core -p awva-desktop -p awva-gen -p awva-icons --release   # the core's checks, the generated files, the icons, the screen
cargo build --release -p awva-app -p awva-core   # target/release/awva and awva_app_cli (put engines/ beside them)
tools/notices.sh app                   # app/build/THIRD-PARTY-NOTICES.txt (the bundle's; below)
app/tools/package.sh windows-x64       # app/build/awva/, dist/awva-app-<version>-windows-x64.zip and .msi
app/tools/package.sh macos-universal   # app/build/awva.app, dist/...-macos-universal.zip and .dmg (from
                                       # target/universal/awva: ci/app.sh builds both architectures
                                       # and joins them)
app/tools/package.sh linux-x64         # app/build/awva/, dist/awva-app-<version>-linux-x64.tar.gz
```

`cargo test -p awva-app --test core -- --ignored write_fixtures` writes the screenshots' data
(`awva-app/fixtures`) from the real core. `ci/app.sh` is the whole job: the built-in engines, the
checks and tests, the bundle, a smoke run of it.

The bundle: Windows and Linux one folder (the app, `awva_app_cli`, `engines/`; Windows also the
Windows MIDI Services SDK's DLL and .pri and the Microsoft C++ runtime); macOS `awva.app`
(`Contents/MacOS/awva` and `awva_app_cli`, `Contents/Resources/engines/`), universal, signed with the
hardened runtime (`tools/awva.entitlements`: no library validation, since packages' engines are
anyone's), ad hoc until the certificates exist. The core is inside the app and the CLI. Each bundle
has `LICENSE`, `NOTICE` and `THIRD-PARTY-NOTICES.txt`.

### Installers

- **Windows: an `.msi`** (WiX 5, `tools/installer/awva.wxs`): per user, no administrator rights
  (`%LOCALAPPDATA%\Programs\awva`, a Start menu entry, an entry in Settings > Apps); a newer version
  replaces the older one. `msiexec /i awva-app-<v>-windows-x64.msi ALLUSERS=1` installs it for every
  user in Program Files instead. Why an MSI rather than MSIX: an MSIX installs only when signed by a
  certificate the PC trusts, so no installer could ship before the certificate exists, while an MSI
  installs unsigned (SmartScreen warns) and is signed by the same Authenticode step later; and an
  MSIX app runs in a container that redirects its writes under `%LOCALAPPDATA%` (the settings, the
  engine packages a person drops in a folder) and that the core's DLL loading from those folders
  would have to be fitted to. WiX stays at 5.0.2: from 6 on its binaries come under the Open Source
  Maintenance Fee's terms (a fee for revenue-making users).
- **macOS: a `.dmg`** with the universal `awva.app` and a link to Applications; the `.zip` beside it
  has the same app.

### Third-party licences

`../tools/notices.sh app` writes `build/THIRD-PARTY-NOTICES.txt` from `../Cargo.lock` with cargo-about
(its release binary, pinned): every crate the app links on any platform it ships for, its licence and
the licence's text, and the parts that are not Rust (`../tools/licences/app.hbs`). A crate whose
licence cannot be read, or is not one `../tools/licences/about.toml` accepts, fails it, and with it
the job "app": a new licence goes into `about.toml` only once it is known to be fine to ship. The
plugins' notices are made the same way, under the same policy (`../tools/notices.sh plugins`).

### Signing

`../tools/sign.sh`, run by `tools/package.sh` (and by the plugins' `tools/package.sh`: one signing
script for both, with the same credentials), is written in and off: `SIGNING=true` turns it on, and
then every credential below must be in the environment (it stops and names the missing ones).
`ci/local.sh` takes them from fnox (`SIGNING=true ci/local.sh`; the profile `git config
ci.fnox-profile`, default `signing`; the Mac's jobs get them over ssh's stdin); GitHub's workflow
from the repository's secrets of the same names (and `SIGNING: "true"` in `ci.yml`). None of them is
ever on a command line: the certificate's password reaches openssl through the environment, and the
notary password notarytool's own prompt (a profile in the run's temporary keychain).

- **Windows** (Authenticode, through Azure Artifact Signing: a certificate's key must live in an HSM
  now, so no `.pfx` can be had): `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` (an app
  registration with the "Artifact Signing Certificate Profile Signer" role on the profile),
  `WINDOWS_SIGNING_ENDPOINT` (the account's region, e.g. `https://eus.codesigning.azure.net`),
  `WINDOWS_SIGNING_ACCOUNT`, `WINDOWS_SIGNING_PROFILE`. The binaries are signed, then the `.msi`.
- **macOS** (Developer ID, the hardened runtime, notarized, stapled): `MACOS_CERTIFICATE_P12_BASE64`,
  `MACOS_CERTIFICATE_PASSWORD` (the "Developer ID Application" certificate with its key, as .p12),
  `MACOS_SIGNING_IDENTITY` (`Developer ID Application: <name> (<team id>)`),
  `MACOS_NOTARY_APPLE_ID`, `MACOS_NOTARY_TEAM_ID`, `MACOS_NOTARY_PASSWORD` (an app-specific
  password). The bundle is signed, then the `.dmg`, which is notarized; the `.dmg` and the app are
  stapled, and the `.zip` is made from the stapled app.

## Tests

- `ctest -L app` (the plugins' build):
  - `app.smoke`: the live path (MIDI rings, timestamps, the null sink, the probe tap) with an MPE
    controller's stream sent in real time (`awva_app_cli smoke`);
  - `app.<engine>.equals_plugin` (`render_equal`): an MPE controller's stream (MIDI 1.0) and a MIDI
    2.0 stream, the default sound and a factory preset, 48 and 44.1 kHz, host blocks of 512 and
    random sizes: the app's engine output equals the engine's CLAP plugin's, bit for bit, and so does
    the whole output through the safety chain at 0 dB wherever the plugin stays under the limiter's
    ceiling.
- `cargo test` (Rust, in `app/`):
  - `awva-core` (`core/tests/core_checks.rs` and its units): the packages (each rule above, one
    written and one removed while the core runs), a MIDI burst spread over the engine's steps, MIDI
    1.0 to UMP, ioquay's self-test, exclusive mode's volume, a Bluetooth endpoint's buffer, the
    output chosen (a fake output list); the safety chain (bit-transparent below the ceiling, the
    true-peak ceiling, the start), a broken engine's fault, a rate refused, a lost Note Off and an MPE
    setup surviving an engine switch are
    awva-host's own tests (`cd plugins && cargo test -p awva-host`), and its example
    `catalog_render` plays every built-in engine offline without the core (`ci/app.sh`);
  - `ioquay-sys`: its declarations are bindgen's from ioquay's headers, with their layout checks; the
    tests link ioquay's test build (the feature `testing` of `ioquay-sys` and `awva-core`), the app
    the library an app ships;
  - `awva-gen`: the generated tokens and icons are current (the app's and the editor's);
  - `awva-icons`: an icon drawn as its shapes, its modifier over the knockout;
  - `tests/core.rs`: the UI's side of the core against the real core (null sink, a fake output
    list, no MIDI);
  - `tests/screens.rs`: the screen against a fixed core (`src/fake.rs`, the real core's catalog and
    sounds), drawn by the OS's own renderer without a window (Direct3D 11, Metal, wgpu): the
    screenshots in both themes against their goldens (`tests/goldens/<os>/`;
    `AWVA_UPDATE_GOLDENS=1` writes them; every run writes them to `target/screens/<os>/`), every
    window size and state with long names, the Tab order and the keys, the pointer (a knob's drag,
    the wheel, the menus), the effects (their heroes and rows set the core's effects), a MIDI port
    that leaves and comes back.
