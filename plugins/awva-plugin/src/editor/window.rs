// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The editor in the host's window: a baseview child window (an HWND, an NSView, an X11 window),
//! painted with tiny-skia (canvas.rs) and put on the screen with softbuffer. baseview runs it: on
//! Windows and macOS on the host's main thread, on Linux on a thread of its own with its own X
//! connection. The editor's 30 Hz tick is a window timer.
//!
//! Sizes: CLAP's units are pixels on Windows and Linux (the host's scale, set_scale, makes the
//! points), points on macOS (the backing scale makes the pixels).
use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use baseview::dpi::{LogicalSize, PhysicalSize, Size};
use baseview::{
	Event, EventStatus, HandlerError, MouseButton, MouseEvent, ScrollDelta, TimerHandle, Window, WindowContext, WindowHandler,
	WindowSettings, WindowSize,
};
use keyboard_types::Modifiers;
use raw_window_handle::HasWindowHandle;
use tiny_skia::Pixmap;

use super::canvas::{Measure, SkiaCanvas};
use super::{Editor, Host};

/// CLAP's sizes are pixels on Windows and Linux (the scale given by set_scale) and points on macOS
pub const PIXELS: bool = cfg!(not(target_os = "macos"));

/// the host's scale (pixels a point; Windows and Linux), shared with the window's thread
#[derive(Clone)]
pub struct Scale(Arc<AtomicU32>);

impl Scale {
	pub fn new(v: f64) -> Scale {
		Scale(Arc::new(AtomicU32::new((v as f32).to_bits())))
	}
	pub fn set(&self, v: f64) {
		self.0.store((v as f32).to_bits(), Ordering::Release);
	}
	pub fn get(&self) -> f32 {
		f32::from_bits(self.0.load(Ordering::Acquire))
	}
}

type Surface = softbuffer::Surface<WindowContext, WindowContext>;

/// the window's handler: the editor, its pixels and the input's state
struct Handler {
	ctx: WindowContext,
	editor: RefCell<Editor>,
	scale: Scale,
	context: RefCell<Option<softbuffer::Context<WindowContext>>>,
	surface: RefCell<Option<Surface>>,
	pixmap: RefCell<Option<Pixmap>>,
	size: Cell<PhysicalSize<u32>>,
	laid_out: Cell<bool>,
	cursor: Cell<(f32, f32)>,
	down: Cell<bool>,
	last_click: Cell<Option<(Instant, f32, f32)>>,
	timer: Option<TimerHandle>,
}

impl Handler {
	/// pixels a point
	fn k(&self) -> f32 {
		if PIXELS { self.scale.get().max(0.25) } else { self.ctx.scale_factor().max(0.25) as f32 }
	}
	/// the window's size in points
	fn points(&self) -> (f32, f32) {
		let s = self.size.get();
		(s.width as f32 / self.k(), s.height as f32 / self.k())
	}
	/// the editor laid out at the window's size (its input before a first paint)
	fn layout(&self) {
		if !self.laid_out.get() {
			let (w, h) = self.points();
			self.editor.borrow_mut().paint(&mut Measure, w, h);
			self.laid_out.set(true);
		}
	}
	fn redraw_if(&self, needed: bool) {
		if needed {
			self.ctx.request_redraw();
		}
	}
	fn present(&self) -> Option<()> {
		let PhysicalSize { width, height } = self.size.get();
		let (w, h) = (NonZeroU32::new(width)?, NonZeroU32::new(height)?);
		let (pw, ph) = self.points();
		let mut pm = self.pixmap.borrow_mut();
		if pm.as_ref().is_none_or(|p| p.width() != width || p.height() != height) {
			*pm = Pixmap::new(width, height);
		}
		let pm = pm.as_mut()?;
		self.editor.borrow_mut().paint(&mut SkiaCanvas::new(pm, self.k()), pw, ph);
		self.laid_out.set(true);
		let mut surface = self.surface.borrow_mut();
		if surface.is_none() {
			let mut context = self.context.borrow_mut();
			if context.is_none() {
				*context = softbuffer::Context::new(self.ctx.clone()).ok();
			}
			*surface = Surface::new(context.as_ref()?, self.ctx.clone()).ok();
		}
		let surface = surface.as_mut()?;
		surface.resize(w, h).ok()?;
		let mut buf = surface.buffer_mut().ok()?;
		// (premultiplied RGBA, opaque: the editor fills its background) -> 0RGB
		for (d, s) in buf.iter_mut().zip(pm.data().as_chunks::<4>().0) {
			*d = (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
		}
		buf.present().ok()
	}
}

impl WindowHandler for Handler {
	fn draw(&self) -> Result<(), HandlerError> {
		let _ = self.present();
		Ok(())
	}
	fn resized(&self, s: WindowSize) -> Result<(), HandlerError> {
		self.size.set(s.physical);
		self.laid_out.set(false);
		self.ctx.request_redraw();
		Ok(())
	}
	fn on_timer(&self, t: &TimerHandle) {
		if self.timer.as_ref() == Some(t) {
			let changed = self.editor.borrow_mut().tick();
			self.redraw_if(changed);
		}
	}
	fn on_event(&self, e: Event) -> EventStatus {
		let Event::Mouse(m) = e else { return EventStatus::Ignored };
		let k = self.k();
		match m {
			MouseEvent::CursorMoved { position, modifiers } => {
				let (x, y) = (position.x as f32 / k, position.y as f32 / k);
				self.cursor.set((x, y));
				let shift = modifiers.contains(Modifiers::SHIFT);
				self.layout();
				let mut ed = self.editor.borrow_mut();
				let r = if self.down.get() { ed.mouse_drag(x, y, shift) } else { ed.mouse_move(x, y) };
				drop(ed);
				self.redraw_if(r);
			}
			MouseEvent::ButtonPressed { button: MouseButton::Left, modifiers } => {
				let (x, y) = self.cursor.get();
				// a double click: a second press soon, near the first
				let now = Instant::now();
				let double = self.last_click.get().is_some_and(|(t, px, py)| {
					now.duration_since(t) < Duration::from_millis(500) && (x - px).abs() < 4.0 && (y - py).abs() < 4.0
				});
				self.last_click.set(if double { None } else { Some((now, x, y)) });
				self.down.set(true);
				self.layout();
				let r = self.editor.borrow_mut().mouse_down(x, y, modifiers.contains(Modifiers::SHIFT), double);
				self.redraw_if(r);
			}
			MouseEvent::ButtonReleased { button: MouseButton::Left, .. } => {
				let (x, y) = self.cursor.get();
				self.down.set(false);
				let r = self.editor.borrow_mut().mouse_up(x, y);
				self.redraw_if(r);
			}
			MouseEvent::WheelScrolled { delta, .. } => {
				let dy = match delta {
					ScrollDelta::Lines { y, .. } => y,
					ScrollDelta::Pixels { y, .. } => y / k / 40.0,
				};
				let (x, y) = self.cursor.get();
				self.layout();
				let r = self.editor.borrow_mut().wheel(x, y, dy);
				self.redraw_if(r);
			}
			MouseEvent::CursorLeft => {
				if !self.down.get() {
					let r = self.editor.borrow_mut().mouse_move(-1.0, -1.0);
					self.redraw_if(r);
				}
			}
			_ => return EventStatus::Ignored,
		}
		// (the editor's alone: not passed on to the host's window)
		EventStatus::Captured
	}
}

/// The editor's window in the host's
pub struct EditorWindow {
	window: Window,
}

/// the window's size in CLAP's units (pixels, or points on macOS)
fn size_of(w: u32, h: u32) -> Size {
	if PIXELS { Size::Physical(PhysicalSize::new(w, h)) } else { Size::Logical(LogicalSize::new(w as f64, h as f64)) }
}

impl EditorWindow {
	/// the editor as a child of the host's window parent, w x h (CLAP's units)
	pub fn open(parent: &impl HasWindowHandle, host: Box<dyn Host + Send>, scale: Scale, w: u32, h: u32) -> Option<EditorWindow> {
		let settings = WindowSettings::new().with_title("awva").with_size(size_of(w, h)).with_parent(parent).with_resizable(true);
		let window = Window::create(settings, move |ctx: WindowContext| {
			let timer = ctx.create_timer(Duration::from_millis(33)).ok();
			let size = ctx.size().physical;
			Ok(Handler {
				editor: RefCell::new(Editor::new(host)),
				scale,
				context: RefCell::new(None),
				surface: RefCell::new(None),
				pixmap: RefCell::new(None),
				size: Cell::new(size),
				laid_out: Cell::new(false),
				cursor: Cell::new((-1.0, -1.0)),
				down: Cell::new(false),
				last_click: Cell::new(None),
				timer,
				ctx,
			})
		})
		.ok()?;
		// (shown in the host's window from the start, as a host that never calls show() expects)
		let _ = window.show();
		Some(EditorWindow { window })
	}
	pub fn set_parent(&self, parent: &impl HasWindowHandle) -> bool {
		self.window.set_parent(parent).is_ok()
	}
	pub fn resize(&self, w: u32, h: u32) {
		let _ = self.window.resize(size_of(w, h));
	}
	pub fn show(&self, on: bool) {
		let _ = if on { self.window.show() } else { self.window.hide() };
	}
}
