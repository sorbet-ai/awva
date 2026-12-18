// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The parameters' icons (assets/icons/*.svg) as shapes on their 24 grid (main.rs says how they
// are encoded), for the app's Rust and the plugins' editor's C++.
use std::collections::HashMap;
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::path::Path;

use regex::Regex;

/// name -> shapes, every icon of the folder, by name
pub type Icons = Vec<(String, Vec<f64>)>;

pub fn read(dir: &Path) -> Icons {
	let mut files: Vec<_> = std::fs::read_dir(dir)
		.unwrap_or_else(|e| panic!("{}: no icons ({e})", dir.display()))
		.map(|e| e.expect("a directory entry").path())
		.filter(|p| p.extension().is_some_and(|x| x == "svg"))
		.collect();
	files.sort();
	files
		.iter()
		.map(|f| {
			let name = f.file_stem().expect("a name").to_string_lossy().into_owned();
			let svg = std::fs::read_to_string(f).expect("an SVG").replace("\r\n", "\n");
			let shapes = shapes_of(&svg, &name);
			(name, shapes)
		})
		.collect()
}

fn attrs(tag: &str) -> HashMap<String, String> {
	let re = Regex::new(r#"([a-z-]+)="([^"]*)""#).expect("a regex");
	re.captures_iter(tag).map(|m| (m[1].to_string(), m[2].to_string())).collect()
}

fn n(a: &HashMap<String, String>, k: &str) -> f64 {
	a.get(k).map(String::as_str).unwrap_or("0").parse().expect("a number")
}

fn round3(v: f64) -> f64 {
	(v * 1000.0).round() / 1000.0
}

/// one SVG's shapes
pub fn shapes_of(svg: &str, name: &str) -> Vec<f64> {
	let mut out = Vec::new();
	let poly = |out: &mut Vec<f64>, pts: &[[f64; 2]]| {
		if pts.len() < 2 {
			return;
		}
		out.push(0.0);
		out.push(pts.len() as f64);
		for p in pts {
			out.push(round3(p[0]));
			out.push(round3(p[1]));
		}
	};
	let tag = Regex::new(r"<(path|circle|rect)\b([^>]*)/?>").expect("a regex");
	let dash_re = Regex::new(r"[ ,]+").expect("a regex");
	for m in tag.captures_iter(svg) {
		let a = attrs(&m[2]);
		let filled = a.get("fill").is_some_and(|f| f != "none");
		let stroked = a.get("stroke").is_none_or(|s| s != "none");
		let lines = match &m[1] {
			"circle" => {
				let (cx, cy, r) = (n(&a, "cx"), n(&a, "cy"), n(&a, "r"));
				if filled {
					out.extend([2.0, cx, cy, r]);
				}
				if stroked {
					out.extend([1.0, cx, cy, r]);
				}
				continue;
			}
			"rect" => {
				let (x, y, w, h) = (n(&a, "x"), n(&a, "y"), n(&a, "width"), n(&a, "height"));
				let rx = n(&a, "rx").min(w.min(h) / 2.0);
				path(
					&format!(
						"M{} {y}H{}A{rx} {rx} 0 0 1 {} {}V{}A{rx} {rx} 0 0 1 {} {}H{}A{rx} {rx} 0 0 1 {x} {}V{}A{rx} {rx} 0 0 1 {} {y}Z",
						x + rx,
						x + w - rx,
						x + w,
						y + rx,
						y + h - rx,
						x + w - rx,
						y + h,
						x + rx,
						y + h - rx,
						y + rx,
						x + rx,
					),
					name,
				)
			}
			_ => path(a.get("d").map(String::as_str).unwrap_or(""), name),
		};
		assert!(!filled, "{name}: a filled {} (only discs are filled)", &m[1]);
		match a.get("stroke-dasharray") {
			None => lines.iter().for_each(|l| poly(&mut out, l)),
			Some(dash) => {
				let pattern: Vec<f64> = dash_re.split(dash).map(|s| s.parse().expect("a dash length")).collect();
				for l in &lines {
					for d in dashed(l, &pattern) {
						poly(&mut out, &d);
					}
				}
			}
		}
	}
	assert!(!out.is_empty(), "{name}: nothing drawn");
	out
}

/// the subpaths of a path's d, flattened to points
fn path(d: &str, name: &str) -> Vec<Vec<[f64; 2]>> {
	let tokens: Vec<String> =
		Regex::new(r"[A-Za-z]|-?(?:\d+\.?\d*|\.\d+)(?:e-?\d+)?").expect("a regex").find_iter(d).map(|m| m.as_str().to_string()).collect();
	let is_cmd = |t: &str| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic();
	let mut subs = Vec::new();
	let mut cur: Vec<[f64; 2]> = Vec::new();
	// the point, the subpath's start, the last cubic's second control
	let (mut x, mut y, mut sx, mut sy, mut cx2, mut cy2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
	let mut i = 0;
	let mut cmd = String::new();
	let mut last = String::new();
	macro_rules! num {
		() => {{
			i += 1;
			tokens[i - 1].parse::<f64>().expect("a number")
		}};
	}
	while i < tokens.len() {
		if is_cmd(&tokens[i]) {
			cmd = tokens[i].clone();
			i += 1;
		} else if cmd == "M" {
			cmd = "L".into();
		} else if cmd == "m" {
			cmd = "l".into();
		}
		let rel = cmd == cmd.to_lowercase();
		let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
		match cmd.to_uppercase().as_str() {
			"M" => {
				if cur.len() > 1 {
					subs.push(std::mem::take(&mut cur));
				}
				x = ox + num!();
				y = oy + num!();
				sx = x;
				sy = y;
				cur = vec![[x, y]];
			}
			"L" => {
				x = ox + num!();
				y = oy + num!();
				cur.push([x, y]);
			}
			"H" => {
				x = ox + num!();
				cur.push([x, y]);
			}
			"V" => {
				y = oy + num!();
				cur.push([x, y]);
			}
			"C" => {
				let c = [ox + num!(), oy + num!(), ox + num!(), oy + num!(), ox + num!(), oy + num!()];
				cubic(&mut cur, (&mut x, &mut y), (&mut cx2, &mut cy2), c);
			}
			"S" => {
				let reflect = matches!(last.to_uppercase().as_str(), "C" | "S");
				let (x1, y1) = if reflect { (2.0 * x - cx2, 2.0 * y - cy2) } else { (x, y) };
				let c = [x1, y1, ox + num!(), oy + num!(), ox + num!(), oy + num!()];
				cubic(&mut cur, (&mut x, &mut y), (&mut cx2, &mut cy2), c);
			}
			"A" => {
				let (rx, ry, rot) = (num!(), num!(), num!());
				let large = num!() != 0.0;
				let sweep = num!() != 0.0;
				let (x2, y2) = (ox + num!(), oy + num!());
				arc(&mut cur, (x, y), rx, ry, rot, large, sweep, (x2, y2));
				x = x2;
				y = y2;
			}
			"Z" => {
				cur.push([sx, sy]);
				x = sx;
				y = sy;
				if cur.len() > 1 {
					subs.push(std::mem::take(&mut cur));
				}
				cur = vec![[x, y]];
			}
			_ => panic!("{name}: path command {cmd}"),
		}
		last = cmd.clone();
	}
	if cur.len() > 1 {
		subs.push(cur);
	}
	subs
}

/// a cubic Bezier from (x, y), flattened; (x, y) its end then, (cx2, cy2) its second control
fn cubic(cur: &mut Vec<[f64; 2]>, (x, y): (&mut f64, &mut f64), (cx2, cy2): (&mut f64, &mut f64), c: [f64; 6]) {
	let [x1, y1, x2, y2, x3, y3] = c;
	let steps = 16;
	for k in 1..=steps {
		let t = k as f64 / steps as f64;
		let u = 1.0 - t;
		cur.push([
			u * u * u * *x + 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t * x3,
			u * u * u * *y + 3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t * y3,
		]);
	}
	*cx2 = x2;
	*cy2 = y2;
	*x = x3;
	*y = y3;
}

/// an elliptical arc to (x2, y2), flattened (SVG 1.1 F.6.5: the endpoint parameterization to the
/// centre one)
#[allow(clippy::too_many_arguments)]
fn arc(cur: &mut Vec<[f64; 2]>, (x, y): (f64, f64), rx: f64, ry: f64, rot: f64, large: bool, sweep: bool, (x2, y2): (f64, f64)) {
	if rx == 0.0 || ry == 0.0 {
		cur.push([x2, y2]);
		return;
	}
	let (mut rx, mut ry) = (rx.abs(), ry.abs());
	let phi = rot * PI / 180.0;
	let (cp, sp) = (phi.cos(), phi.sin());
	let (dx, dy) = ((x - x2) / 2.0, (y - y2) / 2.0);
	let (x1p, y1p) = (cp * dx + sp * dy, -sp * dx + cp * dy);
	let lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
	if lam > 1.0 {
		rx *= lam.sqrt();
		ry *= lam.sqrt();
	}
	let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
	let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
	let mut co = (0f64.max(num / den)).sqrt();
	if large == sweep {
		co = -co;
	}
	let (cxp, cyp) = (co * rx * y1p / ry, -co * ry * x1p / rx);
	let (ccx, ccy) = (cp * cxp - sp * cyp + (x + x2) / 2.0, sp * cxp + cp * cyp + (y + y2) / 2.0);
	let ang = |ux: f64, uy: f64, vx: f64, vy: f64| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
	let t1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
	let mut dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
	if !sweep && dt > 0.0 {
		dt -= 2.0 * PI;
	}
	if sweep && dt < 0.0 {
		dt += 2.0 * PI;
	}
	let steps = 4.max((dt.abs() / (PI / 16.0)).ceil() as i64);
	for k in 1..=steps {
		let t = t1 + dt * k as f64 / steps as f64;
		if k == steps {
			cur.push([x2, y2]);
		} else {
			cur.push([ccx + rx * t.cos() * cp - ry * t.sin() * sp, ccy + rx * t.cos() * sp + ry * t.sin() * cp]);
		}
	}
}

/// a polyline as its dashes (pattern: on, off, on, off, ...)
fn dashed(l: &[[f64; 2]], pattern: &[f64]) -> Vec<Vec<[f64; 2]>> {
	let mut out = Vec::new();
	let mut k = 0;
	let mut left = pattern[0];
	let mut on = true;
	let mut dash = vec![l[0]];
	for i in 1..l.len() {
		let (mut ax, mut ay) = (l[i - 1][0], l[i - 1][1]);
		let (bx, by) = (l[i][0], l[i][1]);
		let mut seg = ((bx - ax) * (bx - ax) + (by - ay) * (by - ay)).sqrt();
		while seg > 1e-9 {
			let step = seg.min(left);
			let t = step / seg;
			ax += (bx - ax) * t;
			ay += (by - ay) * t;
			seg -= step;
			left -= step;
			if on {
				dash.push([ax, ay]);
			}
			if left <= 1e-9 {
				if on && dash.len() > 1 {
					out.push(std::mem::take(&mut dash));
				}
				on = !on;
				k = (k + 1) % pattern.len();
				left = pattern[k];
				dash = vec![[ax, ay]];
			}
		}
	}
	if on && dash.len() > 1 {
		out.push(dash);
	}
	out
}

/// a number as the C++ header writes it
fn cf(v: f64) -> String {
	if v == v.round() { format!("{v:.0}.0f") } else { format!("{v}f") }
}

pub fn rust(icons: &Icons) -> String {
	let mut b = String::new();
	b += "// GENERATED from assets/icons/*.svg by app/awva-gen: do not edit.\n";
	b += "// SPDX-FileCopyrightText: 2026 Sorbet AI\n";
	b += "// SPDX-License-Identifier: Apache-2.0\n";
	b += "//\n";
	b += "// name -> its shapes on the 24 grid (0 n points.. a polyline, 1 cx cy r a circle, 2 cx cy r a disc)\n";
	b += "#[rustfmt::skip]\n";
	b += "pub static SHAPES: &[(&str, &[f32])] = &[\n";
	for (name, s) in icons {
		let v: Vec<String> = s.iter().map(|v| format!("{v:?}")).collect();
		writeln!(b, "    ({name:?}, &[{}]),", v.join(", ")).unwrap();
	}
	b += "];\n";
	b
}

pub fn cpp(icons: &Icons) -> String {
	let mut b = String::new();
	b += "// GENERATED from assets/icons/*.svg by app/awva-gen: do not edit.\n";
	b += "// SPDX-FileCopyrightText: 2026 Sorbet AI\n";
	b += "// SPDX-License-Identifier: Apache-2.0\n";
	b += "//\n";
	b += "// The parameters' icons as shapes on their 24 grid: 0 n points.. a polyline, 1 cx cy r a circle,\n";
	b += "// 2 cx cy r a disc (round caps and joins, lines 1.5 grid units wide).\n";
	b += "#pragma once\n\n#include <cstring>\n\nnamespace awva_icons {\n\n";
	b += "struct Icon {\n\tconst char* name;\n\tconst float* shapes;\n\tint count;\n};\n\n";
	for (k, (_, s)) in icons.iter().enumerate() {
		let v: Vec<String> = s.iter().map(|v| cf(*v)).collect();
		writeln!(b, "inline constexpr float kShapes{k}[] = {{{}}};", v.join(", ")).unwrap();
	}
	b += "\ninline constexpr Icon kIcons[] = {\n";
	for (k, (name, s)) in icons.iter().enumerate() {
		writeln!(b, "\t{{\"{name}\", kShapes{k}, {}}},", s.len()).unwrap();
	}
	b += "};\n\n";
	b += "// an icon by its name (\"level\", \"mod-pedal\"); nullptr if there is none\n";
	b += "inline const Icon* find(const char* name, size_t len) {\n";
	b += "\tfor (const Icon& i : kIcons)\n";
	b += "\t\tif (std::strlen(i.name) == len && std::strncmp(i.name, name, len) == 0) return &i;\n";
	b += "\treturn nullptr;\n}\n\n} // namespace awva_icons\n";
	b
}
