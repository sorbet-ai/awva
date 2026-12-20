// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// ioquay (../third_party/ioquay, a submodule pinned by commit: plugins/fetch_deps.sh checks it out;
// IOQ_DIR another checkout of it) built by its own CMake build as its static library (the feature
// "testing": its test build), and everything else taken from ioquay itself, so nothing of it is
// written twice:
//   - what the library needs from the system: its build's pkgconfig/Release/<library>.pc (Libs: the
//     library, then the system's libraries; Windows: runtime_dir and runtime_files, the Windows MIDI Services SDK's DLL and
//     .pri, which go beside the executable: they are copied into the profile's folder,
//     target/<profile>/, from which the app's bundle takes them);
//   - its C API: declared by bindgen from its headers (libclang, loaded at build time).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn main() {
	let dir = std::env::var_os("IOQ_DIR").map(PathBuf::from).unwrap_or_else(|| {
		PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("the manifest's folder")).join("../third_party/ioquay")
	});
	println!("cargo:rerun-if-env-changed=IOQ_DIR");
	println!("cargo:rerun-if-env-changed=INCLUDE");
	for p in ["CMakeLists.txt", "include", "src"] {
		println!("cargo:rerun-if-changed={}", dir.join(p).display());
	}
	assert!(
		dir.join("third_party/miniaudio/miniaudio.h").exists(),
		"{}: no ioquay with its miniaudio (plugins/fetch_deps.sh checks the submodules out)",
		dir.display()
	);
	let testing = std::env::var_os("CARGO_FEATURE_TESTING").is_some();
	let (lib, pc) = if testing { ("ioquay_testing_static", "ioquay_testing") } else { ("ioquay_static", "ioquay") };

	// (always the release build of the C: the C runtime Rust links, and the speed of the audio thread)
	let mut c = cmake::Config::new(&dir);
	c.profile("Release").define("IOQ_TEST_BUILD", if testing { "ON" } else { "OFF" }).build_target(lib);
	for off in ["IOQ_SHARED", "IOQ_OBJECTS", "IOQ_CHECK", "IOQ_INSTALL"] {
		c.define(off, "OFF");
	}
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
		c.define("CMAKE_OSX_DEPLOYMENT_TARGET", std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into()));
	}
	let out = c.build().join("build");
	let pc = PkgConfig::read(&out.join("pkgconfig/Release").join(format!("{pc}.pc")));
	println!("cargo:rustc-link-search=native={}", pc.var("libdir"));
	link(pc.field("Libs"), lib);
	if let Some(files) = pc.vars.get("runtime_files") {
		copy_beside_executables(Path::new(pc.var("runtime_dir")), files.split_whitespace());
	}

	let include = dir.join("include");
	let mut header = String::from("#include \"ioquay.h\"\n#include \"ioquay_midi.h\"\n#include \"ioquay_util.h\"\n");
	if testing {
		header.push_str("#include \"ioquay_test.h\"\n");
	}
	let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
	let bindings = bindgen::Builder::default()
		.header_contents("ioquay_sys.h", &header)
		.clang_arg(format!("-I{}", include.display()))
		// (MSVC: not the include paths of the `clang` on the PATH, which may be another LLVM than the
		// libclang loaded, Visual Studio's own on GitHub's runners: its compiler headers break the
		// other's parse; libclang's own and MSVC's headers only)
		.detect_include_paths(!msvc)
		.clang_args(if msvc { msvc_includes() } else { Vec::new() })
		.clang_arg("-DIOQ_STATIC")
		.allowlist_function("ioq_.*")
		.allowlist_type("ioq_.*")
		.allowlist_var("IOQ_.*")
		.derive_default(true)
		.merge_extern_blocks(true)
		.rust_edition(bindgen::RustEdition::Edition2024)
		.parse_callbacks(Box::new(Int32))
		.parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
		.generate()
		.unwrap_or_else(|e| {
			panic!("bindgen over ioquay's headers ({}): {e} (it loads libclang: LLVM, Xcode's tools, libclang1)", include.display())
		});
	let rs = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("ioquay.rs");
	bindings.write_to_file(&rs).unwrap_or_else(|e| panic!("{}: {e}", rs.display()));
}

/// MSVC: the C library's headers (the Windows SDK's, Visual Studio's) for libclang: none when the
/// environment has INCLUDE (a developer prompt, CI's vcvars), which libclang reads itself; else
/// where cc finds them for MSVC's cl.exe (its INCLUDE), whatever compiler CC names
fn msvc_includes() -> Vec<String> {
	if std::env::var_os("INCLUDE").is_some() {
		return Vec::new();
	}
	let target = std::env::var("TARGET").expect("TARGET");
	let Some(cl) = cc::windows_registry::find_tool(&target, "cl.exe") else { return Vec::new() };
	let include = cl.get_envs().into_iter().find(|(k, _)| k.eq_ignore_ascii_case("INCLUDE")).map(|(_, v)| v);
	include.map(|v| std::env::split_paths(v).map(|p| format!("-isystem{}", p.display())).collect()).unwrap_or_default()
}

/// ioquay's #define'd numbers as i32, the type its functions take and return them in
#[derive(Debug)]
struct Int32;

impl bindgen::callbacks::ParseCallbacks for Int32 {
	fn int_macro(&self, _name: &str, _value: i64) -> Option<bindgen::callbacks::IntKind> {
		Some(bindgen::callbacks::IntKind::I32)
	}
}

/// a .pc file of ioquay's build: its variables (name=value) and fields (Name: value), a ${name} in
/// a value replaced by that variable's
struct PkgConfig {
	path: PathBuf,
	vars: HashMap<String, String>,
	fields: HashMap<String, String>,
}

impl PkgConfig {
	fn read(path: &Path) -> PkgConfig {
		let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e} (ioquay's build writes it)", path.display()));
		let mut pc = PkgConfig { path: path.to_path_buf(), vars: HashMap::new(), fields: HashMap::new() };
		for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
			let Some(at) = line.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')) else { continue };
			let (name, rest) = line.split_at(at);
			let value = pc.expand(rest[1..].trim());
			match rest.as_bytes()[0] {
				b'=' => pc.vars.insert(name.to_string(), value),
				b':' => pc.fields.insert(name.to_string(), value),
				_ => None,
			};
		}
		pc
	}

	fn expand(&self, v: &str) -> String {
		let mut out = String::new();
		let mut rest = v;
		while let Some(i) = rest.find("${") {
			out.push_str(&rest[..i]);
			let end = rest[i..].find('}').map(|e| i + e).unwrap_or_else(|| panic!("{}: an unclosed ${{ in {v}", self.path.display()));
			out.push_str(self.var(&rest[i + 2..end]));
			rest = &rest[end + 1..];
		}
		out.push_str(rest);
		out
	}

	fn var(&self, name: &str) -> &str {
		self.vars.get(name).unwrap_or_else(|| panic!("{}: no variable {name}", self.path.display()))
	}

	fn field(&self, name: &str) -> &str {
		self.fields.get(name).unwrap_or_else(|| panic!("{}: no {name}", self.path.display()))
	}
}

/// a field's libraries for rustc: -l<name> (the static library `lib` itself static, the system's
/// the default kind) and -framework <name>; its -L is libdir, given apart
fn link(libs: &str, lib: &str) {
	let mut words = libs.split_whitespace();
	while let Some(w) = words.next() {
		if w == "-framework" {
			let f = words.next().expect("a framework's name after -framework");
			println!("cargo:rustc-link-lib=framework={f}");
		} else if let Some(l) = w.strip_prefix("-l") {
			let kind = if l == lib { "static=" } else { "" };
			println!("cargo:rustc-link-lib={kind}{l}");
		}
	}
}

/// the files into the profile's folder, beside the executables (OUT_DIR is
/// target/[<triple>/]<profile>/build/<crate>[-/]<hash>/out)
fn copy_beside_executables<'a>(from: &Path, files: impl Iterator<Item = &'a str>) {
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
