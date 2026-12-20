// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The awva app's core: what the UI (app/awva-app) calls. The UI holds no logic and no DSP;
// everything it shows comes from here, and everything it does goes through here. The engines, their
// catalog, the sound and offline renders are awva-host's (no device); the core adds the devices and
// the threads around them:
//   MIDI in   every input port, MIDI 1.0 and MPE as MIDI 1.0 in UMP (the component up-converts),
//             MIDI 2.0 UMP where the OS gives it (Windows MIDI Services, CoreMIDI)
//   audio out WASAPI (Windows), CoreAudio (macOS), ALSA (Linux): the system's default output or the
//             one chosen; or a null sink (no_audio)
//   the sound awva-host's Player on the audio thread: one engine instance, driven as the plugins
//             drive theirs (UMP in at integer frames, 32-frame blocks, at unity), the master
//             effects, the safety chain (the master level, starting at most at -12 dB and fading
//             in; a true-peak limiter at -1 dBTP; a guard against non-finite samples; a ceiling)
//   settings  what the app keeps between starts, in its data folder
// Its parts (all private; the API is what lib.rs exports):
//   core.rs      the core: its start and stop, the commands to the audio thread, the settings
//   audio.rs     the output on ioquay (ioquay-sys), midi.rs the inputs
//   spread.rs    MIDI on the engine's steps
//   settings.rs  the settings file; info.rs what the core tells the UI
//   json.rs, platform.rs  the helpers
mod audio;
mod core;
mod info;
mod json;
mod midi;
mod platform;
mod settings;
mod spread;

pub use crate::audio::{output_devices, output_offer};
pub use crate::core::{Core, Error, Options};
pub use crate::info::*;
pub use crate::platform::builtin_dir;
pub use awva_host;
