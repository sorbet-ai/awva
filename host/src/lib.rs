// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An awva component (nsc.h, the C ABI) as its hosts have it: the plugins (plugins/awva-plugin), the
//! app (app/core) and awva's programs (rust/awva-sdk: the renderer, the suites) are built on this
//! one crate, so what they play and show is the same.
//!   component.rs   the component: its descriptor read as Rust, its heroes
//!   instance.rs    an instance of it (its three regions) and the component's calls on them
//!   blocks.rs      the instance's time: UMP events at absolute frames, played in 32-frame blocks at
//!                  any host buffer size (an event late for its block goes to the next, nsc.h)
//!   fx.rs          the master effects after the engine (awva-fx, the board's): their parameters,
//!                  the values a host keeps, the effect the audio thread runs
//!   param.rs       a parameter as people see it: its label, its value as text, where its ribbon starts
//!   library.rs     a shared library opened for the process, and a component library's component
//!   ring.rs        a single-producer single-consumer ring between two threads, nothing allocated
//!   paths.rs       awva's folder of the user's (the app's settings and packages, the editor's theme)
//!   design/        the hosts' look: the design tokens and the parameters' icons (generated)
pub mod blocks;
pub mod component;
pub mod design;
pub mod fx;
pub mod instance;
pub mod library;
pub mod param;
pub mod paths;
pub mod ring;

pub use awva_component::abi;
pub use blocks::Blocks;
pub use component::{Component, cstr, text};
pub use instance::{Instance, PresetLoad, View};
pub use library::{Library, LoadError, load};
pub use ring::Ring;
