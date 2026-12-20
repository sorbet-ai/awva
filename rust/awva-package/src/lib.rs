// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engine package (.awvapkg, awva-package/2: docs/packages.md), the one file an awva engine
//! ships in, in one implementation: read and checked (the app, the board tool), written (the
//! packager, the binary awva-package). An embedded host's loader keeps its C++ reader,
//! component/include/nsc/package.h; the golden vectors (component/tests/packages/, written here)
//! hold the two to the same verdicts in the same words, byte for byte.
//!   format   the container, its checks, the relocator, the writer
//!   json     the manifest's and the preset files' JSON (no dependency outside this workspace)
//!   pack     the packager's commands: module, host, package, show
pub mod format;
pub mod json;
pub mod pack;

pub use format::*;
