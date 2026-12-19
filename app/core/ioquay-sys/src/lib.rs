// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// ioquay's C ABI (../third_party/ioquay/include: ioquay.h, ioquay_midi.h, ioquay_util.h), the part
// awva's core uses: the backends, the device list, output streams and their status and events, the
// clock, MIDI in as UMP, the self-test. The layouts are ioquay's (IOQ_API_VERSION 1,
// IOQ_MIDI_API_VERSION 2), checked against the library's own sizes by the tests.
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

pub const IOQ_API_VERSION: i32 = 1;
pub const IOQ_MIDI_API_VERSION: i32 = 2;

pub const IOQ_BACKEND_SYSTEM: i32 = 0;
pub const IOQ_BACKEND_NULL: i32 = 1;

pub const IOQ_OK: i32 = 0;
pub const IOQ_ERR_NOT_FOUND: i32 = -2;
pub const IOQ_ERR_LOST: i32 = -6;

pub const IOQ_BUS_UNKNOWN: i32 = 0;
pub const IOQ_BUS_USB: i32 = 1;
pub const IOQ_BUS_BLUETOOTH: i32 = 2;

pub const IOQ_STREAM_RUNNING: i32 = 1;
pub const IOQ_STREAM_FAILED: i32 = 3;

pub const IOQ_EXCL_NONE: i32 = 0;
pub const IOQ_EXCL_BUSY: i32 = -17;
pub const IOQ_EXCL_NO_VOLUME: i32 = -1000;
pub const IOQ_EXCL_POLICY: i32 = -1001;
pub const IOQ_EXCL_NA: i32 = -1002;

pub const IOQ_NOTE_BT_SHARED: i32 = 3;

pub const IOQ_EV_LATE: i32 = 1;
pub const IOQ_EV_SLOW: i32 = 2;
pub const IOQ_EV_STALL: i32 = 3;
pub const IOQ_EV_FAILED: i32 = 4;

pub const IOQ_ERR_MIDI_IN_USE: i32 = -20;
pub const IOQ_MIDI_MAX: usize = 64;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_device {
	pub name: [c_char; 256],
	pub id: [c_char; 256],
	pub capture: i32,
	pub is_default: i32,
	pub bus: i32,
	pub usb_vid: i32,
	pub usb_pid: i32,
	pub native_bits: i32,
	pub native_rate: i32,
	pub native_channels: i32,
	pub period_min: i32,
	pub period_default: i32,
	pub shared_rate: i32,
	pub exclusive_rate: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_stream_config {
	pub capture: i32,
	pub device: [c_char; 256],
	pub period: i32,
	pub exclusive: i32,
	pub channels: i32,
	pub rate: i32,
	pub shared_queue: i32,
	pub fade_in_ms: i32,
	pub reopen_on_storm: i32,
	pub keep_running: i32,
	pub learned: i32,
	pub whole_buffers: i32,
	pub null_device: i32,
	pub fake: i32,
	pub fake_bus: i32,
	pub fake_wake_us: i32,
	pub test_volume_on: i32,
	pub test_volume: f32,
	pub paused: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_block {
	pub host_ns: i64,
	pub frame: i64,
	pub dev_pos: i64,
	pub dev_us: i64,
	pub frames: i32,
	pub channels: i32,
	pub rate: i32,
	pub flags: i32,
	pub session: i32,
	pub reserved: i32,
}

pub type ioq_fn = unsafe extern "C" fn(user: *mut c_void, data: *mut f32, b: *const ioq_block);
pub type ioq_post_fn = unsafe extern "C" fn(user: *mut c_void, data: *const f32, b: *const ioq_block);
pub type ioq_packet_fn = unsafe extern "C" fn(user: *mut c_void, frames: i32, flags: i32, dev_pos: i64, dev_us: i64);

#[repr(C)]
pub struct ioq_callbacks {
	pub r#fn: Option<ioq_fn>,
	pub post: Option<ioq_post_fn>,
	pub packet: Option<ioq_packet_fn>,
	pub user: *mut c_void,
}

#[repr(C)]
pub struct ioq_stream {
	_private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_stream_status {
	pub state: i32,
	pub error: i32,
	pub os_result: i32,
	pub capture: i32,
	pub device_id: [c_char; 256],
	pub device_name: [c_char; 256],
	pub rate: i32,
	pub channels: i32,
	pub bits: i32,
	pub exclusive: i32,
	pub period: i32,
	pub buffer: i32,
	pub stream_latency: i32,
	pub period_min: i32,
	pub period_default: i32,
	pub bus: i32,
	pub excl_result: i32,
	pub learned: i32,
	pub note: i32,
	pub tried: i32,
	pub volume: f32,
	pub clock: i32,
	pub rt: i32,
	pub callbacks: u32,
	pub glitches: u32,
	pub late: u32,
	pub slow: u32,
	pub stalls: u32,
	pub failures: u32,
	pub recoveries: u32,
	pub discontinuities: u32,
	pub nominal_us: u32,
	pub max_gap_us: u32,
	pub recent_gap_us: u32,
	pub burst: u32,
	pub burst_max: u32,
	pub ahead: f32,
	pub session: i32,
	pub stream_latency_us: i32,
	pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_event {
	pub seq: u32,
	pub r#type: i32,
	pub stream: i32,
	pub capture: i32,
	pub t_us: i64,
	pub a: i32,
	pub b: i32,
	pub c: i32,
	pub reserved: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ioq_midi_device {
	pub name: [c_char; 256],
	pub id: [c_char; 256],
	pub open: i32,
	pub error: i32,
	pub messages: u32,
	pub slot: i32,
	pub last_us: i64,
	pub present: i32,
	pub is_virtual: i32,
	pub os_error: i32,
	pub protocol: i32,
	pub link: [c_char; 256],
}

pub type ioq_midi1_fn = unsafe extern "C" fn(user: *mut c_void, packets: *const u8, n: i32) -> i32;
pub type ioq_ump_fn = unsafe extern "C" fn(user: *mut c_void, words: *const u32, n: i32) -> i32;

macro_rules! zeroed {
	($($t:ty),*) => {$(
		impl Default for $t {
			fn default() -> Self {
				// SAFETY: a plain C struct of integers, floats and arrays of them: all zeros is valid
				unsafe { std::mem::zeroed() }
			}
		}
	)*};
}
zeroed!(ioq_device, ioq_stream_config, ioq_block, ioq_stream_status, ioq_event, ioq_midi_device);

unsafe extern "C" {
	pub fn ioq_api_version() -> i32;
	pub fn ioq_sizeof(which: i32) -> i32;
	pub fn ioq_init(backend: i32) -> i32;
	pub fn ioq_shutdown();
	pub fn ioq_backend() -> i32;
	pub fn ioq_enumerate() -> u32;
	pub fn ioq_device_count(capture: i32) -> i32;
	pub fn ioq_device_get(capture: i32, i: i32, out: *mut ioq_device) -> i32;
	pub fn ioq_default_changed() -> i32;
	pub fn ioq_devices_changed() -> i32;
	pub fn ioq_stream_open(c: *const ioq_stream_config, cb: *const ioq_callbacks) -> *mut ioq_stream;
	pub fn ioq_stream_close(s: *mut ioq_stream);
	pub fn ioq_stream_status_get(s: *mut ioq_stream, out: *mut ioq_stream_status) -> i32;
	pub fn ioq_events(after_seq: u32, out: *mut ioq_event, max: i32) -> i32;
	pub fn ioq_stream_number(s: *mut ioq_stream) -> i32;
	pub fn ioq_selftest(report: *mut c_char, report_size: i32) -> i32;
	pub fn ioq_clock_us() -> i64;
	pub fn ioq_clock_ns() -> i64;

	pub fn ioq_midi_api_version() -> i32;
	pub fn ioq_midi_sizeof_device() -> i32;
	pub fn ioq_midi_init(client_name: *const c_char) -> i32;
	pub fn ioq_midi_refresh() -> u32;
	pub fn ioq_midi_count() -> i32;
	pub fn ioq_midi_get(i: i32, out: *mut ioq_midi_device) -> i32;
	pub fn ioq_midi_open(id: *const c_char) -> i32;
	pub fn ioq_midi_close(id: *const c_char) -> i32;
	pub fn ioq_midi_close_all();
	pub fn ioq_midi_set_sinks(midi1: Option<ioq_midi1_fn>, ump: Option<ioq_ump_fn>, user: *mut c_void);
	pub fn ioq_midi_current(slot: *mut i32, t_us: *mut i64) -> i32;
}

/// a fixed C string field as text (up to its NUL)
pub fn text(f: &[c_char]) -> String {
	let bytes: Vec<u8> = f.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
	String::from_utf8_lossy(&bytes).into_owned()
}

/// text into a fixed C string field, cut to fit, NUL-terminated (snprintf's "%s")
pub fn set_text(f: &mut [c_char], s: &str) {
	let n = s.len().min(f.len().saturating_sub(1));
	for (d, b) in f.iter_mut().zip(s.as_bytes()[..n].iter()) {
		*d = *b as c_char;
	}
	if let Some(z) = f.get_mut(n) {
		*z = 0;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_layouts_are_the_librarys() {
		// SAFETY: plain queries of the library
		unsafe {
			assert_eq!(ioq_api_version(), IOQ_API_VERSION);
			assert_eq!(ioq_midi_api_version(), IOQ_MIDI_API_VERSION);
			assert_eq!(ioq_sizeof(0) as usize, size_of::<ioq_device>());
			assert_eq!(ioq_sizeof(1) as usize, size_of::<ioq_stream_config>());
			assert_eq!(ioq_sizeof(2) as usize, size_of::<ioq_block>());
			assert_eq!(ioq_sizeof(3) as usize, size_of::<ioq_stream_status>());
			assert_eq!(ioq_sizeof(4) as usize, size_of::<ioq_event>());
			assert_eq!(ioq_midi_sizeof_device() as usize, size_of::<ioq_midi_device>());
		}
	}
}
