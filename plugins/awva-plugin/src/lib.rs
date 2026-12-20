// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The generic awva plugin: one engine component (nsc.h, the C ABI) as a CLAP instrument, through
//! clack. Nothing here knows the engine: each engine's plugin is a static library that names its
//! component (`export!`, engines/<engine>.rs), and everything the plugin shows comes from the
//! component's descriptor: the id, the title and summary, the parameters, the presets, the voices,
//! the tail, the sample rates. clap-wrapper (Sorbet AI's fork) makes the same library a VST3 and
//! an AUv2 (CMakeLists.txt).
//!
//! Notes, every dialect as UMP into the component (its decoder, up-converter, voice allocator):
//!   CLAP      every note as MIDI 2.0 on its own channel (CLAP's channel 0 .. 15 is MIDI channel
//!             1 .. 16, so a VST3 host's MPE, its notes and the MIDI controllers of their channels,
//!             plays as MPE), per note: Note On/Off with 16-bit velocity and the note's id
//!             (nsc_event.note_id); pressure -> Poly Pressure, tuning -> Registered Per-Note
//!             Controller 3 (Pitch 7.25, the absolute pitch), brightness -> Registered Per-Note
//!             Controller 74 (the note's own timbre, bipolar: 0.5 is its centre). Volume, pan,
//!             vibrato and expression aren't engine inputs. A NOTE_END comes when the component's
//!             ended() hands the note back (its tail passed, the engine went idle, or a newer note
//!             took its channel and key). A choke releases its notes as a note-off does (CLAP asks
//!             for them to stop at once: the component has no call that stops one note at once,
//!             and MIDI no message for it), so a choked note plays its release, and a choke of a
//!             note already released changes nothing.
//!   MIDI      MIDI 1.0 bytes as MIDI 1.0 in UMP (type 2); MIDI_MPE the same
//!   MIDI2     UMP as it comes (types 4 and 2 play, the component ignores the others). The
//!             preferred dialect: clap-wrapper's AU then asks its host for MIDI 2.0, and gives
//!             MIDI 1.0 to the plugin as MIDI (not as CLAP notes, whose bends it fixes at +-2)
//! VST3 (clap-wrapper): notes and their expressions as CLAP notes (poly pressure -> pressure, and
//! the tuning and brightness note expressions, which the clap.plugin-info-as-vst3 extension
//! declares), and the MIDI controllers of the 16 channels (IMidiMapping: pitch bend, channel
//! pressure, CCs) as MIDI 1.0.
//! Time: the component renders 32-frame blocks and takes its events in 2 ms steps on an integer
//! frame grid (nsc.h). A block is rendered when its first frame is due, with every event queued
//! for its frames; an event that arrives after its block was rendered (a host block ending inside
//! a 32-frame block) goes to the next block with its negative frame (a late event, nsc.h), so the
//! component takes it at its own step: any host block size gives the same samples, at any rate.
//! A parameter applies from the first block at or after its time.
//! Parameters: the component's, by its stable ids, plus "mono" (the component's mono mode,
//! NSC_MODE_MONO: one voice, played by every held key), then the master effects' (awva-host fx:
//! the board's, its parameter target 1; ids FNV-1a of "fx." and the name, modules effects/<group>).
//! Presets: the factory presets through preset-discovery and preset-load (clap-wrapper makes them
//! the VST3's preset list and the AU's factory presets), and preset files (awva-preset/1, the
//! component's load_preset) through preset-load. State: the sound as an awva-preset/1 file (the
//! component's save_preset), with the plugin's own beside it in one more key ("awva-plugin": the
//! output level, mono, the factory preset it started from, the master effects by name), which a
//! preset reader skips.
//! Output: the engine (a mono engine on both channels) through the master effects (the board's:
//! chorus and a light plate at their defaults), stereo, nominal +-1, subnormals flushed. The tail is
//! the engine's and the effects' at their values.
//!
//! The parts (the component, its instance and its blocks are awva-host's, as the app's are):
//!   plugin.rs      the plugin's shared, main-thread and audio-thread parts (clack's)
//!   audio.rs       notes, expressions and MIDI into the component's queue; the blocks; process()
//!   state.rs       presets and state; the state, preset-load and preset-discovery
//!   ports.rs       the audio and note ports, parameters, voice info, tail, VST3 info, the test
//!                  extension
//!   gui.rs         the editor as the gui extension
//!   editor/        the editor: its layout and input, its painting, its window
pub mod audio;
pub mod editor;
pub mod gui;
pub mod plugin;
pub mod ports;
pub mod state;
#[cfg(test)]
mod tests;

use std::ffi::{CStr, CString};

use clack_extensions::audio_ports::PluginAudioPorts;
use clack_extensions::clap_wrapper::auv2::{PluginFactoryAsAUv2Impl, PluginFactoryAsAUv2Wrapper, PluginInfoAsAUv2};
use clack_extensions::clap_wrapper::vst3::PluginAsVST3;
use clack_extensions::gui::PluginGui;
use clack_extensions::note_ports::PluginNotePorts;
use clack_extensions::params::PluginParams;
use clack_extensions::preset_discovery::PluginPresetLoad;
use clack_extensions::preset_discovery::prelude::PresetDiscoveryFactoryWrapper;
use clack_extensions::state::PluginState;
use clack_extensions::voice_info::PluginVoiceInfo;
use clack_plugin::entry::{EntryFactories, EntryLoadError};
use clack_plugin::factory::plugin::{PluginFactoryImpl, PluginFactoryWrapper};
use clack_plugin::host::HostInfo;
use clack_plugin::plugin::features::{INSTRUMENT, STEREO, SYNTHESIZER};
use clack_plugin::plugin::{PluginDescriptor, PluginInstance};
use clack_plugin::prelude::*;

pub use awva_host;
use awva_host::Component;
use awva_host::abi::NscComponent;
pub use clack_plugin;

/// The plugin, as clack has it: its parts are plugin.rs's
pub struct AwvaPlugin;

impl Plugin for AwvaPlugin {
	type AudioProcessor<'a> = audio::Audio<'a>;
	type Shared<'a> = plugin::Shared<'a>;
	type MainThread<'a> = plugin::MainThread<'a>;

	fn declare_extensions(b: &mut PluginExtensions<Self>, _shared: Option<&plugin::Shared<'_>>) {
		b.register::<PluginAudioPorts>()
			.register::<PluginNotePorts>()
			.register::<PluginParams>()
			.register::<PluginState>()
			.register::<PluginVoiceInfo>()
			.register::<ports::Tail>()
			.register::<PluginGui>()
			.register::<PluginPresetLoad>()
			.register::<ports::VoiceControls>()
			.register::<PluginAsVST3>();
	}
}

/// the plugin id: com.sorbet-ai.awva.<the engine's id>
pub fn plugin_id(c: Component) -> String {
	format!("com.sorbet-ai.awva.{}", c.id())
}

/// the AU subtype: the id's first four letters, the first capitalised, "_" filling ("va" -> Va__);
/// CMakeLists.txt makes the same for auval and checks no two engines share one
pub fn au_subtype(c: Component) -> String {
	let mut s: String = c.id().chars().take(4).collect();
	while s.len() < 4 {
		s.push('_');
	}
	let mut ch = s.chars();
	ch.next().map(|f| f.to_ascii_uppercase().to_string() + ch.as_str()).unwrap_or(s)
}

/// The plugin factory: the one plugin, described by the component
struct Factory {
	c: Component,
	descriptor: PluginDescriptor,
}

impl PluginFactoryImpl for Factory {
	fn plugin_count(&self) -> u32 {
		1
	}
	fn plugin_descriptor(&self, index: u32) -> Option<&PluginDescriptor> {
		(index == 0).then_some(&self.descriptor)
	}
	fn create_plugin<'a>(&'a self, host: HostInfo<'a>, id: &CStr) -> Option<PluginInstance<'a>> {
		if Some(id) != self.descriptor.id() {
			return None;
		}
		let c = self.c;
		Some(PluginInstance::new::<AwvaPlugin>(
			host,
			&self.descriptor,
			move |host| plugin::Shared::new(host, c).map_err(|e| PluginError::Error(Box::new(e))),
			|host, shared| Ok(plugin::MainThread::new(host, shared)),
		))
	}
}

/// clap-wrapper's AU description: the AU's codes; its name and version are the CLAP descriptor's
struct Auv2 {
	subtype: String,
}

impl PluginFactoryAsAUv2Impl for Auv2 {
	fn get_auv2_info(&self, index: u32) -> Option<PluginInfoAsAUv2> {
		(index == 0).then(|| PluginInfoAsAUv2::new("aumu", &self.subtype))
	}
}

/// The module's entry: the factories, over the engine's component
pub struct Entry {
	plugins: PluginFactoryWrapper<Factory>,
	presets: PresetDiscoveryFactoryWrapper<state::Presets>,
	auv2: PluginFactoryAsAUv2Wrapper<Auv2>,
}

impl Entry {
	/// the entry over a component: refused when its descriptor isn't one this plugin reads
	pub fn new(c: &'static NscComponent) -> Result<Entry, EntryLoadError> {
		let c = Component::new(c).map_err(|_| EntryLoadError)?;
		let id = plugin_id(c);
		let description = format!("{} (awva {})", c.summary(), c.version());
		let descriptor = PluginDescriptor::new(&id, c.name())
			.with_vendor(plugin::VENDOR)
			.with_version(plugin::VERSION)
			.with_description(&description)
			.with_features([INSTRUMENT, SYNTHESIZER, STEREO]);
		let cid = CString::new(id).map_err(|_| EntryLoadError)?;
		Ok(Entry {
			plugins: PluginFactoryWrapper::new(Factory { c, descriptor }),
			presets: PresetDiscoveryFactoryWrapper::new(state::Presets::new(c, &cid)),
			auv2: PluginFactoryAsAUv2Wrapper::new(c"Awva", c"Sorbet AI", Auv2 { subtype: au_subtype(c) }),
		})
	}
}

impl clack_plugin::entry::Entry for Entry {
	/// (an engine's plugin makes its entry with its component: export!)
	fn new(_bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
		Err(EntryLoadError)
	}
	fn declare_factories<'a>(&'a self, b: &mut EntryFactories<'a>) {
		b.register_factory(&self.plugins).register_factory(&self.presets).register_factory(&self.auv2);
	}
}

/// An engine's plugin: `awva_plugin::export!(awva_<engine>::awva_<engine>_full);` makes the module's
/// clap_entry over that component
#[macro_export]
macro_rules! export {
	($component:path) => {
		$crate::clack_plugin::clack_export_entry!($crate::Entry, |_bundle_path| $crate::Entry::new(&$component));
	};
}
