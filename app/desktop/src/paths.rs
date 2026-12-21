// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva's folders of the user's, one place for the app and the plugins alike.
use std::path::PathBuf;

fn env_dir(k: &str) -> Option<PathBuf> {
	std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}
fn home() -> PathBuf {
	env_dir("HOME").unwrap_or_else(|| PathBuf::from("."))
}

/// %APPDATA%\awva, ~/Library/Application Support/awva, $XDG_DATA_HOME/awva: the app's settings and
/// packages, the plugins' editor's theme
pub fn data_dir() -> PathBuf {
	if cfg!(windows) {
		env_dir("APPDATA").unwrap_or_else(|| home().join("AppData/Roaming")).join("awva")
	} else if cfg!(target_os = "macos") {
		home().join("Library/Application Support/awva")
	} else {
		env_dir("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share")).join("awva")
	}
}

/// %LOCALAPPDATA%\awva\cache, ~/Library/Caches/awva, $XDG_CACHE_HOME/awva
pub fn cache_dir() -> PathBuf {
	if cfg!(windows) {
		env_dir("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData/Local")).join("awva/cache")
	} else if cfg!(target_os = "macos") {
		home().join("Library/Caches/awva")
	} else {
		env_dir("XDG_CACHE_HOME").unwrap_or_else(|| home().join(".cache")).join("awva")
	}
}

/// the user's packages (.awvapkg): data_dir()/engines
pub fn packages_dir() -> PathBuf {
	data_dir().join("engines")
}

/// the packages' images copied out (catalog::Packages::images): cache_dir()/engines
pub fn images_dir() -> PathBuf {
	cache_dir().join("engines")
}
