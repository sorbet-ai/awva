// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// Windows: the app's icon and its version information in the executable.
fn main() {
	println!("cargo:rerun-if-changed=../assets/icon/awva.ico");
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
		return;
	}
	let version = std::env::var("CARGO_PKG_VERSION").expect("the version");
	let mut r = winresource::WindowsResource::new();
	r.set_icon("../assets/icon/awva.ico")
		.set("ProductName", "awva")
		.set("FileDescription", "awva")
		.set("CompanyName", "Sorbet AI")
		.set("LegalCopyright", "Copyright 2026 Sorbet AI")
		.set("ProductVersion", &version)
		.set("FileVersion", &version);
	r.compile().expect("the Windows resources");
}
