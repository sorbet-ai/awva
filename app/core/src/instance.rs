// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The sound's engine instance: awva-host's instance and its blocks, as the plugins have theirs (UMP
// events queued at absolute frames, a 32-frame block rendered when its first frame is due, a late
// event to the next block, each block through the master effects, subnormals flushed), so the app
// plays what the plugins play, sample for sample (render_equal checks it).
//
// Threads: made, initialised and set up on the UI thread; then push(), render() and the setters on
// the audio thread only; the UI thread reads values through a View (awva-host's, any-thread reads).
use std::ops::Deref;

use awva_host::fx::{self, Fx};
use awva_host::{Blocks, Component};

/// the plugins' voices
pub const MAX_VOICES: i32 = 10;

pub struct Instance {
	engine: awva_host::Instance,
	blocks: Blocks,
	pub nv: i32,
	pub mono: bool,
}

/// the component's calls on the instance (awva-host's)
impl Deref for Instance {
	type Target = awva_host::Instance;
	fn deref(&self) -> &awva_host::Instance {
		&self.engine
	}
}

impl Instance {
	pub fn new(c: Component) -> Box<Self> {
		Box::new(Self {
			engine: awva_host::Instance::new(c),
			blocks: Blocks::default(),
			nv: MAX_VOICES.min(c.desc().max_voices),
			mono: false,
		})
	}
	/// (before any audio-thread call) false for a rate the engine doesn't take
	pub fn init(&mut self, rate: i32) -> bool {
		self.blocks.clear();
		self.engine.init(rate, self.nv)
	}
	/// init at another rate, the preset, values and mono kept (as the plugin's activate())
	pub fn reinit(&mut self, rate: i32) -> bool {
		self.blocks.clear();
		self.engine.reinit(rate, self.nv, self.mono)
	}
	pub fn set_mono(&mut self, on: bool) {
		self.mono = on;
		self.engine.set_mono(on);
	}
	/// the queue emptied (panic)
	pub fn drop_events(&mut self) {
		self.blocks.drop_events();
	}
	/// the absolute frame the next sample out has
	pub fn frame(&self) -> u64 {
		self.blocks.frame()
	}
	/// an event at an absolute frame (events in time order); 4096 ahead of the audio: dropped (the
	/// app's MIDI comes as it is played, a batch a callback: never that far ahead)
	pub fn push(&mut self, f: u64, w: &[u32; 4]) {
		let _ = self.blocks.push(f, *w, -1);
	}
	/// the next frames, each block through the master effects (the player's: they outlive an engine
	/// swap, as the board's) at these values
	pub fn render(&mut self, l: &mut [f32], r: &mut [f32], effects: &mut Fx, values: &[f32; fx::COUNT]) {
		let e = &self.engine;
		self.blocks.play(l, r, |_, _, events, out| {
			e.process(events, out);
			// (the app's notes have no ids: the ones handed back are dropped)
			let mut ids = [0i32; 32];
			while e.ended(&mut ids) == ids.len() {}
			effects.sync(values);
			effects.process(out);
		});
	}
}
