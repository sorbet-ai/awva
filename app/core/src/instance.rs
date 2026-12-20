// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The sound's engine instance: awva-host's instance and its blocks, as the plugins have theirs (UMP
// events queued at absolute frames, a 32-frame block rendered when its first frame is due, a late
// event to the next block, each block through the master effects, subnormals flushed), so the app
// plays what the plugins play, sample for sample (render_equal checks it).
//
// Threads: made, initialised and set up on the UI thread, then the audio thread's (it is moved there);
// the UI thread reads values through a View (awva-host's, any-thread reads).
use std::ops::{Deref, DerefMut};

use awva_host::fx::{self, Fx};
use awva_host::{Blocks, Component, InitError};

/// the plugins' voices
pub const MAX_VOICES: i32 = 10;

pub struct Instance {
	engine: awva_host::Instance,
	blocks: Blocks,
	nv: i32,
}

/// the component's calls on the instance (awva-host's)
impl Deref for Instance {
	type Target = awva_host::Instance;
	fn deref(&self) -> &awva_host::Instance {
		&self.engine
	}
}
impl DerefMut for Instance {
	fn deref_mut(&mut self) -> &mut awva_host::Instance {
		&mut self.engine
	}
}

impl Instance {
	/// an instance at a rate, with the plugins' voices; Err: the engine refused it
	pub fn new(c: Component, rate: i32) -> Result<Box<Self>, InitError> {
		let nv = MAX_VOICES.min(c.desc().max_voices);
		Ok(Box::new(Self { engine: awva_host::Instance::new(c, rate, nv)?, blocks: Blocks::new(c.desc().max_events), nv }))
	}
	/// init at another rate, the sound kept (as the plugin's activate()); refused: nothing changed.
	/// The events queued dropped, its frames counted on (the instance's clock never goes back: a
	/// frame placed on it stays valid)
	pub fn reinit(&mut self, rate: i32) -> Result<(), InitError> {
		self.engine.reinit(rate, self.nv)?;
		self.blocks.drop_events();
		Ok(())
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
		let e = &mut self.engine;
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
