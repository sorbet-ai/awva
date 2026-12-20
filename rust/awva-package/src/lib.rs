// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engine package (.awvapkg, awva-package/2: docs/packages.md), the one file an awva engine
//! ships in, in one implementation: read and checked (the app, the board tool), written (the
//! packager, the binary awva-package). An embedded host's loader keeps its C++ reader,
//! component/include/nsc/package.h; the golden vectors (component/tests/packages/, written here)
//! hold the two to the same verdicts in the same words, byte for byte.
//!
//! A package is only ever seen checked: Package::parse(bytes) checks the container, every
//! section's crc and the manifest; Package::image(target) the image a target takes, as the target
//! checks it; Package::write writes only what reads back. Every refusal is an Error.
//!   package  the values: Package, Section, Manifest, Image, ModuleHeader, Target
//!   format   the wire format, function for function package.h's (private)
//!   error    Error
//!   json     the manifest's JSON (no dependency outside this workspace)
//!   pack     the packager's commands: module, host, package, show
mod error;
mod format;
pub mod json;
pub mod pack;
mod package;
#[cfg(test)]
mod vectors;

pub use error::Error;
pub use format::{BOARD_TAG, crc32};
pub use package::{Image, Kind, Manifest, ModuleHeader, PACKAGE_FORMAT, Package, Section, Target};
