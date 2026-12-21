// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An awva component (nsc.h, the C ABI) as its hosts have it, from loading it to playing it, with
//! no device: the plugins (plugins/awva-plugin), the app (app/core, which adds the audio and MIDI
//! devices) and awva's programs (rust/awva-sdk: awva_render, the suites) are built on this one
//! crate, so what they play and show is the same.
//!   component.rs   the component: its descriptor read as Rust, its heroes
//!   library.rs     a shared library opened for the process
//!   load.rs        a component from its shared library, or from a package (.awvapkg) whose image
//!                  for this computer is copied out and loaded
//!   catalog.rs     the engines of a folder of libraries and a folder of packages, their presets
//!   instance.rs    an instance of it (its three regions) and the component's calls on them
//!   blocks.rs      the instance's time: UMP events at absolute frames, played in 32-frame blocks at
//!                  any host buffer size (an event late for its block goes to the next, nsc.h)
//!   fx.rs          the master effects after the engine (awva-fx, the board's): their parameters,
//!                  the values a host keeps, the effect the audio thread runs
//!   safety.rs      the output's safety chain: the master level, a true-peak limiter, a ceiling
//!   player.rs      the engine (an instance and its blocks, each block through the effects: every
//!                  host's one composition, with its rules for a full queue and a broken engine);
//!                  the app's sound: the engine, the effects, the safety chain, the controller's
//!                  MIDI setup replayed into a new engine
//!   offline.rs     an engine rendered offline (awva's one renderer: the programs', the goldens',
//!                  the app's checks): through the player, block by block, from MIDI or from the
//!                  voices' controls, tapped at the engine, the effects or the output; an MPE
//!                  controller's performance
//!   param.rs       a parameter as people see it: its label, its value as text, where its ribbon starts
//!   ring.rs        a single-producer single-consumer ring between two threads (its two ends), nothing allocated
//!   paths.rs       awva's folders of the user's (the app's settings and packages, the editor's theme)
//!   files.rs       a file read up to a limit, written whole and durably
//!   float.rs       floats compared as C++ compares them (std::min, max, clamp); an f32 in an atomic
//!   wav.rs         the WAV writer (stereo float: the samples exact)
//!   design/        the hosts' look: the design tokens (generated; the icons are awva-icons')
pub mod blocks;
pub mod catalog;
pub mod component;
pub mod design;
pub mod files;
pub mod float;
pub mod fx;
pub mod instance;
pub mod library;
pub mod load;
pub mod offline;
pub mod param;
pub mod paths;
pub mod player;
pub mod ring;
pub mod safety;
pub mod wav;

pub use awva_component::abi;
/// the MIDI 2.0 packets a host sends (note_on, note_off, poly_pressure, pitch_bend, ...), as UMP words
pub use awva_component::midi::ump;
/// the engine package (.awvapkg): read and checked
pub use awva_package::Package;
pub use blocks::Blocks;
pub use catalog::{Catalog, Entry, Folders, Packages, Preset, Refused};
pub use component::{Component, cstr, text};
pub use instance::{InitError, Instance, PresetError, PresetLoad, View};
pub use library::Library;
pub use load::LoadError;
pub use offline::{Offline, Render, RenderError, Tap, TimedUmp};
pub use player::{Engine, Player};
pub use ring::{Consumer, Producer};
