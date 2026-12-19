// GENERATED from app/design/tokens.json by app/awva-gen: do not edit.
// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The awva design tokens (app/DESIGN.md) for the plugins' editor; the app's theme has the same.

/// a theme's colours, 0xAARRGGBB
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
	pub bg0: u32,
	pub bg1: u32,
	pub bg2: u32,
	pub bg3: u32,
	pub hairline: u32,
	pub text1: u32,
	pub text2: u32,
	pub text3: u32,
	pub sage: u32,
	pub blue: u32,
	pub butter: u32,
	pub on_sage: u32,
	pub error: u32,
	pub shadow: u32,
	pub dark: bool,
}

/// a type style: size and line in points, the weight, the letter spacing in points
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeToken {
	pub size: f32,
	pub line: f32,
	pub weight: i32,
	pub spacing: f32,
}

pub const LIGHT: Colors = Colors {
	bg0: 0xFFF6F1E7,
	bg1: 0xFFFBF8F2,
	bg2: 0xFFEEE7DA,
	bg3: 0xFFE4DCCB,
	hairline: 0xFFDDD4C2,
	text1: 0xFF2A2925,
	text2: 0xFF66625A,
	text3: 0xFF8E897E,
	sage: 0xFF5F805B,
	blue: 0xFF5E7D95,
	butter: 0xFF9A7B28,
	on_sage: 0xFFFBF8F2,
	error: 0xFFB4483C,
	shadow: 0x2E3A3020,
	dark: false,
};

pub const DARK: Colors = Colors {
	bg0: 0xFF141613,
	bg1: 0xFF1B1D1A,
	bg2: 0xFF232622,
	bg3: 0xFF2D312C,
	hairline: 0xFF343832,
	text1: 0xFFF3EEE3,
	text2: 0xFFA7A396,
	text3: 0xFF6D6A61,
	sage: 0xFF9EB69B,
	blue: 0xFF7896AD,
	butter: 0xFFDCC584,
	on_sage: 0xFF141613,
	error: 0xFFE5866F,
	shadow: 0x8C000000,
	dark: true,
};

pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S5: f32 = 24.0;
pub const S6: f32 = 32.0;
pub const S7: f32 = 48.0;
pub const HEADER: f32 = 56.0;
pub const FOOTER: f32 = 32.0;
pub const ROW: f32 = 32.0;
pub const RADIUS_SMALL: f32 = 6.0;
pub const RADIUS: f32 = 10.0;
pub const RADIUS_LARGE: f32 = 14.0;
pub const KNOB: f32 = 76.0;
pub const KNOB_STROKE: f32 = 5.0;
pub const SLIDER_STROKE: f32 = 4.0;
pub const METER_STROKE: f32 = 2.0;
pub const ICON_SMALL: f32 = 14.0;
pub const ICON_ROW: f32 = 16.0;
pub const TIP_WIDTH: f32 = 300.0;

pub const FAMILY: &str = "DM Sans";
pub const TYPE_MICRO: TypeToken = TypeToken { size: 11.0, line: 14.0, weight: 600, spacing: 0.6 };
pub const TYPE_SMALL: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 400, spacing: 0.0 };
pub const TYPE_SMALL_STRONG: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 600, spacing: 0.0 };
pub const TYPE_BODY: TypeToken = TypeToken { size: 13.0, line: 18.0, weight: 400, spacing: 0.0 };
pub const TYPE_BODY_STRONG: TypeToken = TypeToken { size: 13.0, line: 18.0, weight: 500, spacing: 0.0 };
pub const TYPE_VALUE: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 500, spacing: 0.0 };
pub const TYPE_TITLE: TypeToken = TypeToken { size: 15.0, line: 20.0, weight: 600, spacing: 0.0 };
pub const TYPE_SOUND: TypeToken = TypeToken { size: 26.0, line: 32.0, weight: 500, spacing: -0.3 };

pub const EDITOR_WIDTH: i32 = 760;
pub const EDITOR_HEIGHT: i32 = 480;
pub const EDITOR_MIN_WIDTH: i32 = 640;
pub const EDITOR_MIN_HEIGHT: i32 = 400;
pub const EDITOR_LARGE_WIDTH: i32 = 1040;
pub const EDITOR_LARGE_HEIGHT: i32 = 640;
