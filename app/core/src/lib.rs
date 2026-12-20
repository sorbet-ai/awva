// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The awva app's core: what the UI (app/awva-app) calls. The UI holds no logic and no DSP;
// everything it shows comes from here, and everything it does goes through here.
//   engines   the built-in engines (nsc components beside the app) and the user's packages
//             (.awvapkg files, awva-package/2, app/README.md), listed by Core::catalog()
//   the sound one engine instance, driven as the plugins drive theirs: UMP in at integer frames,
//             32-frame blocks, at unity (awva's output is nominal +-1), subnormals flushed
//   MIDI in   every input port, MIDI 1.0 and MPE as MIDI 1.0 in UMP (the component up-converts),
//             MIDI 2.0 UMP where the OS gives it (Windows MIDI Services, CoreMIDI)
//   audio out WASAPI (Windows), CoreAudio (macOS), ALSA (Linux): the system's default output or the
//             one chosen; or a null sink (no_audio)
//   safety    the master level (it starts at most at -12 dB and fades in), a true-peak limiter at
//             -1 dBTP with a 1.4 ms look-ahead, a guard against non-finite samples, a hard ceiling
// Its parts:
//   core.rs      the core: its start and stop, the commands to the audio thread, the settings
//   audio.rs     the output on ioquay (ioquay-sys), midi.rs the inputs
//   catalog.rs   the engines and packages (awva-package: the .awvapkg container; a component's
//                library loaded by awva-host, NSC_ABI 8)
//   instance.rs  one engine instance; player.rs its MIDI setup and the safety chain (safety.rs);
//                spread.rs MIDI on the engine's steps
//   offline.rs   the offline render (the same Player), the MPE controller performance, MIDI 1.0 bytes
//   info.rs      what the core tells the UI; json.rs, platform.rs, wav.rs the helpers
pub mod audio;
pub mod catalog;
pub mod core;
pub mod info;
pub mod instance;
pub mod json;
pub mod midi;
pub mod offline;
pub mod platform;
pub mod player;
pub mod safety;
pub mod settings;
pub mod spread;
pub mod wav;

pub use crate::core::{Core, Options};
pub use crate::info::*;
pub use awva_host;
