// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// ioquay (../third_party/ioquay, a submodule pinned by commit: plugins/fetch_deps.sh checks it out;
// IOQ_DIR another checkout of it) built by its own CMake build as its static library, and linked
// with what it needs from the system. Windows: its MIDI 2.0 part (Windows MIDI Services' SDK,
// fetched by its build, pinned by its hash) needs the SDK's DLL and .pri beside the executable: they
// are copied into the profile's folder (target/<profile>/), from which the app's bundle takes them.
use std::path::{Path, PathBuf};

fn main() {
	let dir = std::env::var_os("IOQ_DIR").map(PathBuf::from).unwrap_or_else(|| {
		PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("the manifest's folder")).join("../third_party/ioquay")
	});
	println!("cargo:rerun-if-env-changed=IOQ_DIR");
	for p in ["CMakeLists.txt", "include", "src"] {
		println!("cargo:rerun-if-changed={}", dir.join(p).display());
	}
	assert!(
		dir.join("third_party/miniaudio/miniaudio.h").exists(),
		"{}: no ioquay with its miniaudio (plugins/fetch_deps.sh checks the submodules out)",
		dir.display()
	);
	let target = std::env::var("CARGO_CFG_TARGET_OS").expect("the target's OS");
	// (always the release build of the C: the C runtime Rust links, and the speed of the audio thread)
	let mut c = cmake::Config::new(&dir);
	c.profile("Release").define("IOQ_SHARED", "OFF").define("IOQ_CHECK", "OFF").build_target("ioquay_static");
	if target == "macos" {
		c.define("CMAKE_OSX_DEPLOYMENT_TARGET", std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into()));
	}
	let out = c.build().join("build");
	// the library: with a multi-config generator (Visual Studio) under Release/
	let lib_dir = if out.join("Release").exists() { out.join("Release") } else { out.clone() };
	println!("cargo:rustc-link-search=native={}", lib_dir.display());
	println!("cargo:rustc-link-lib=static=ioquay_static");
	match target.as_str() {
		"windows" => {
			for l in ["cfgmgr32", "ole32", "shell32", "winmm", "user32", "advapi32"] {
				println!("cargo:rustc-link-lib={l}");
			}
			let midi2 = out.join("midi2/pkg/runtimes/win-x64/native");
			if midi2.join("Windows.Devices.Midi2.dll").exists() {
				println!("cargo:rustc-link-lib=windowsapp");
				copy_beside_executables(&midi2, &["Windows.Devices.Midi2.dll", "Windows.Devices.Midi2.pri"]);
				println!("cargo:midi2_dir={}", midi2.display());
			}
		}
		"macos" => {
			for f in ["CoreFoundation", "CoreAudio", "AudioToolbox", "AVFoundation", "CoreMIDI"] {
				println!("cargo:rustc-link-lib=framework={f}");
			}
			println!("cargo:rustc-link-lib=objc");
		}
		_ => {
			for l in ["asound", "pthread", "dl", "m"] {
				println!("cargo:rustc-link-lib={l}");
			}
		}
	}
}

/// the files into the profile's folder, beside the executables (OUT_DIR is
/// target/[<triple>/]<profile>/build/<crate>[-/]<hash>/out)
fn copy_beside_executables(from: &Path, files: &[&str]) {
	let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
	let Some(profile) = out.ancestors().find(|a| a.file_name().is_some_and(|n| n == "build")).and_then(Path::parent) else {
		return;
	};
	for f in files {
		if let Err(e) = std::fs::copy(from.join(f), profile.join(f)) {
			println!("cargo:warning={f}: not copied beside the executables: {e}");
		}
	}
}
