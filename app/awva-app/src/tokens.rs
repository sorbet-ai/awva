// GENERATED from app/design/tokens.json by app/awva-gen: do not edit.
// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
use crate::theme::{Colors, TypeToken};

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
pub const MICRO: TypeToken = TypeToken { size: 11.0, line: 14.0, weight: 600, spacing: 0.6 };
pub const SMALL: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 400, spacing: 0.0 };
pub const SMALL_STRONG: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 600, spacing: 0.0 };
pub const BODY: TypeToken = TypeToken { size: 13.0, line: 18.0, weight: 400, spacing: 0.0 };
pub const BODY_STRONG: TypeToken = TypeToken { size: 13.0, line: 18.0, weight: 500, spacing: 0.0 };
pub const VALUE: TypeToken = TypeToken { size: 12.0, line: 16.0, weight: 500, spacing: 0.0 };
pub const TITLE: TypeToken = TypeToken { size: 15.0, line: 20.0, weight: 600, spacing: 0.0 };
pub const SOUND: TypeToken = TypeToken { size: 26.0, line: 32.0, weight: 500, spacing: -0.3 };
