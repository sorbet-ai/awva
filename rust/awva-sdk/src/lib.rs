// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva's programs on the PC, and what they share: every engine is a component (nsc.h), played
//! through awva-host as the plugins and the app play it.
//!   engines.rs    the engines: awva's linked in, by name; any other by its component library
//!   input.rs      what plays one offline: controls block by block (a controls file), or MIDI at
//!                 frames (a UMP file, a Standard MIDI File: smf.rs) for the component's MIDI side
//!   regions.rs    a component's region between guards, as the suites place it
//!   render.rs     an engine played offline on awva-host's block driver, the master effects after it
//!   files.rs      a file's identity for a log, a render's hash, float32 and WAV files, numbers
//!                 as printf writes them
//!   loudness.rs   a render measured for ears (BS.1770-4): integrated loudness, true peak
//!   levels.rs     the golden renders' levels against their baselines (levels.txt): never louder
//!   presets.rs    the factory presets as files (presets/), as the engines' components save them
//!   contract/     the engine contract suite: every check on one engine (docs/conformance.md)
//!   conformance/  the component ABI's conformance checks, on any component
//!   json.rs       text as the programs write it: JSON strings, numbers as printf's %g
//! The programs (src/bin): awva_render (any engine, preset and input to a WAV, its hash: the
//! goldens), awva_controls (the controls a MIDI input gives an engine: the MIDI side alone),
//! awva_contract (the contract suite on an engine, one check a run: ctest's contract.<engine>.*),
//! awva_conformance (the conformance checks on a component library), nsc_manifest (a component
//! library's descriptor as JSON: the packager's input), awva_docs (the engines' reference pages,
//! docs/), awva_presets (the factory presets as files), awva_defaults (a C++ engine's declared
//! defaults, measured from its component library).
pub mod conformance;
pub mod contract;
pub mod engines;
pub mod files;
pub mod input;
pub mod json;
pub mod levels;
pub mod loudness;
pub mod presets;
pub mod regions;
pub mod render;
pub mod smf;

pub use awva_host;
