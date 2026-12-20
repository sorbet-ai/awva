// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The packager's work (the binary awva-package; docs/packages.md):
//!   module   an embedded module (a Cortex-M7 host's, linked at 0 by its module.ld) from its ELF:
//!            its image (.text + .rodata at 0), its relocation list (R_ARM_ABS32 words and Thumb-2
//!            MOVW/MOVT pairs; anything else refused), nsc_entry's offset, its deepest stack (the
//!            host's stack checker over the disassembly) and the descriptor's fields read from the
//!            image itself (nsc_entry returns one constant table). Refuses writable data,
//!            constructors, a GOT, an undefined symbol (a module imports nothing), an address
//!            outside the image, a MOVW or MOVT without its other half.
//!   host     a PC image (the component's DLL / dylib / so, no relocations) with its module header
//!            from the library's manifest (nsc_manifest's JSON)
//!   package  the package: the manifest, an image per target, the preset files (in name order)
//!   show     what a package or an image payload holds
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use awva_component::preset::{self, Preset};

use crate::format::*;
use crate::json::{self, Value};

pub type Res<T> = Result<T, String>;

pub const PACKAGE_FORMAT: &str = "awva-package/2";

fn read(path: &Path) -> Res<Vec<u8>> {
	std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn u16_at(b: &[u8], at: usize) -> u16 {
	u16::from_le_bytes([b[at], b[at + 1]])
}

// --- a minimal ELF32 reader: every read checked (a malformed file is refused, never a panic) ----

struct ElfSection {
	name: String,
	typ: u32,
	flags: u32,
	addr: u32,
	off: u32,
	size: u32,
	link: u32,
	info: u32,
}

struct Symbol {
	name: String,
	value: u32,
	size: u32,
	typ: u8,
	bind: u8,
	shndx: u16,
}

struct Elf<'a> {
	b: &'a [u8],
	typ: u16,
	sh: Vec<ElfSection>,
	syms: Vec<Symbol>,
}

const SHF_ALLOC: u32 = 2;
const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_REL: u32 = 9;
const STT_FUNC: u8 = 2;
const SHN_ABS: u16 = 0xfff1;

/// b[at..at + n], all of it inside b
fn slice(b: &[u8], at: u32, n: u32) -> Res<&[u8]> {
	(at as usize)
		.checked_add(n as usize)
		.and_then(|end| b.get(at as usize..end))
		.ok_or_else(|| format!("bytes {at}..+{n} outside the file"))
}

impl<'a> Elf<'a> {
	fn parse(b: &'a [u8]) -> Res<Elf<'a>> {
		if b.len() < 52 || &b[..4] != b"\x7fELF" || b[4] != 1 || b[5] != 1 {
			return Err("not a 32-bit little-endian ELF".into());
		}
		if u16_at(b, 18) != 40 {
			return Err("not an ARM ELF".into());
		}
		let (shoff, shentsize, shnum, shstrndx) = (rd32(b, 32), u16_at(b, 46) as u32, u16_at(b, 48) as u32, u16_at(b, 50) as usize);
		if shentsize < 40 {
			return Err(format!("section headers of {shentsize} bytes"));
		}
		let (mut sh, mut name_at) = (Vec::new(), Vec::new());
		for e in slice(b, shoff, shnum * shentsize)?.chunks_exact(shentsize as usize) {
			let w = |k: usize| rd32(e, 4 * k);
			name_at.push(w(0));
			sh.push(ElfSection { name: String::new(), typ: w(1), flags: w(2), addr: w(3), off: w(4), size: w(5), link: w(6), info: w(7) });
		}
		let names = sh.get(shstrndx).ok_or("no section names")?;
		let names = slice(b, names.off, names.size)?;
		for (s, at) in sh.iter_mut().zip(name_at) {
			s.name = c_string(names, at)?;
		}
		let mut syms = Vec::new();
		for s in sh.iter().filter(|s| s.typ == SHT_SYMTAB) {
			let names = sh.get(s.link as usize).ok_or("a symbol table without its names")?;
			let names = slice(b, names.off, names.size)?;
			for e in slice(b, s.off, s.size)?.as_chunks::<16>().0 {
				syms.push(Symbol {
					name: c_string(names, rd32(e, 0))?,
					value: rd32(e, 4),
					size: rd32(e, 8),
					typ: e[12] & 15,
					bind: e[12] >> 4,
					shndx: u16_at(e, 14),
				});
			}
		}
		Ok(Elf { b, typ: u16_at(b, 16), sh, syms })
	}
	/// a section's bytes in the file
	fn data(&self, s: &ElfSection) -> Res<&'a [u8]> {
		slice(self.b, s.off, s.size).map_err(|e| format!("{}: {e}", s.name))
	}
	fn section(&self, name: &str) -> Option<&ElfSection> {
		self.sh.iter().find(|s| s.name == name)
	}
	fn symbol(&self, name: &str) -> Option<&Symbol> {
		self.syms.iter().find(|s| s.name == name)
	}
}

/// the first "x.y.z" in s
fn version_in(s: &str) -> Option<String> {
	let b = s.as_bytes();
	for i in 0..b.len() {
		if !b[i].is_ascii_digit() || (i > 0 && b[i - 1].is_ascii_digit()) {
			continue;
		}
		let (mut j, mut dots) = (i, 0);
		loop {
			let d0 = j;
			while j < b.len() && b[j].is_ascii_digit() {
				j += 1;
			}
			if j == d0 {
				break;
			}
			if dots == 2 {
				return Some(s[i..j].to_string());
			}
			if j < b.len() && b[j] == b'.' {
				dots += 1;
				j += 1;
			} else {
				break;
			}
		}
	}
	None
}

/// the compiler that built the ELF, from its .comment: "rustc 1.100.1", "gcc 14.2.1"
fn toolchain_of(elf: &Elf) -> Res<String> {
	let Some(c) = elf.section(".comment") else { return Ok("unknown".into()) };
	let text = String::from_utf8_lossy(elf.data(c)?).into_owned();
	if let Some(at) = text.find("rustc version ")
		&& let Some(v) = version_in(&text[at + 14..])
	{
		return Ok(format!("rustc {v}"));
	}
	// GCC: (<vendor (<build>)>) x.y.z: the version after the parenthesis
	if let Some(at) = text.find("GCC: (") {
		let rest = &text[at + 5..];
		let mut depth = 0;
		for (k, ch) in rest.char_indices() {
			match ch {
				'(' => depth += 1,
				')' => depth -= 1,
				_ => {}
			}
			if depth == 0 {
				let after = rest[k + 1..].trim_start_matches(' ');
				if let Some(v) = version_in(after).filter(|v| after.starts_with(v.as_str())) {
					return Ok(format!("gcc {v}"));
				}
				break;
			}
		}
	}
	Ok(version_in(&text).map_or_else(|| "unknown".into(), |v| format!("gcc {v}")))
}

/// a component function's name in a stack checker's line: C++ nsc::Shim<E>::<name> (..EE<n><name>),
/// Rust awva_component::shim::<name> (..4shim<n><name>)
fn function_name(sym: &str) -> String {
	for mark in ["EE", "4shim"] {
		let mut from = 0;
		while let Some(k) = sym[from..].find(mark) {
			let at = from + k + mark.len();
			let digits = sym[at..].bytes().take_while(u8::is_ascii_digit).count();
			let rest = &sym[at + digits..];
			if digits > 0 && rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
				let n: usize = sym[at..at + digits].parse().unwrap_or(0);
				let ident: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
				return ident.chars().take(n).collect();
			}
			from += k + 1;
		}
	}
	sym.to_string()
}

/// The deepest stack of the given functions, by the host's stack checker over objdump's
/// disassembly: (the deepest, each component function's)
fn stack_of(elf: &Path, roots: &[String], s: &StackCheck) -> Res<(u32, BTreeMap<String, u32>)> {
	let dis = Command::new(&s.objdump)
		.args(["-d", "--no-show-raw-insn"])
		.arg(elf)
		.output()
		.map_err(|e| format!("{}: {e}", s.objdump.display()))?;
	if !dis.status.success() {
		return Err(format!("{} failed: {}", s.objdump.display(), String::from_utf8_lossy(&dis.stderr)));
	}
	let mut child = Command::new(&s.python)
		.arg(&s.stackcheck)
		.args(roots)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|e| format!("{}: {e}", s.python.display()))?;
	let mut stdin = child.stdin.take().expect("a pipe");
	let feed = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &dis.stdout));
	let out = child.wait_with_output().map_err(|e| e.to_string())?;
	let _ = feed.join();
	let text = String::from_utf8_lossy(&out.stdout);
	if !out.status.success() {
		return Err(format!("stack check failed ({}): {text}{}", out.status, String::from_utf8_lossy(&out.stderr)));
	}
	let (mut depth, mut per) = (0, BTreeMap::new());
	for line in text.lines() {
		let parts: Vec<&str> = line.split_whitespace().collect();
		let Some(n) = parts.iter().take(2).find_map(|p| p.bytes().all(|c| c.is_ascii_digit()).then(|| p.parse::<u32>().ok()).flatten())
		else {
			continue;
		};
		depth = depth.max(n);
		let e = per.entry(function_name(parts[0])).or_insert(0);
		*e = (*e).max(n);
	}
	Ok((depth, per))
}

/// The embedded host a module is built for, from its limits header: its arenas (kStateArena,
/// kFastArena, kLargeArena: hot, stream, bulk), the stack its audio thread has to spare
/// (kStackSpare) and the image a slot holds (kSlotImage), each a line "name = A [* B]". The voices
/// are the host's own, checked at its install: here at least one.
fn board_target(path: &Path) -> Res<Target> {
	let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
	let limit = |name: &str| -> Res<u32> {
		text.match_indices(name)
			.find_map(|(at, _)| {
				let rest = text[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
				let digits = |r: &str| r.chars().take_while(char::is_ascii_digit).collect::<String>();
				let a: u64 = digits(rest).parse().ok()?;
				let after = rest[digits(rest).len()..].trim_start();
				let b: u64 = after.strip_prefix('*').map_or(Some(1), |r| digits(r.trim_start()).parse().ok())?;
				u32::try_from(a * b).ok()
			})
			.ok_or_else(|| format!("{}: no {name}", path.display()))
	};
	Ok(Target {
		tag: BOARD_TAG.into(),
		arch: "armv7em".into(),
		fpu: "fpv5-d16".into(),
		float_abi: "softfp".into(),
		hot_max: limit("kStateArena")?,
		stream_max: limit("kFastArena")?,
		bulk_max: limit("kLargeArena")?,
		stack_max: limit("kStackSpare")?,
		voices: 1,
		image_max: limit("kSlotImage")?,
	})
}

/// the stack checker: objdump of the module's toolchain, the host's checker (a Python script) and
/// the Python that runs it
pub struct StackCheck {
	pub objdump: PathBuf,
	pub stackcheck: PathBuf,
	pub python: PathBuf,
}

pub struct ModuleArgs {
	pub elf: PathBuf,
	pub out: PathBuf,
	pub stack: StackCheck,
	/// the host's limits header (board_target): a module the host would refuse is refused
	pub limits: PathBuf,
}

// ARM relocation types: R_ARM_ABS32 and the Thumb-2 MOVW/MOVT pair are the ones the loader
// applies (to an image address: one of an absolute symbol is left as it is); the PC-relative ones
// are resolved by the link (the same at any base, their symbol in the image) or no-ops; every
// other type is refused
const R_ARM_ABS32: u32 = 2;
const R_ARM_THM_MOVW_ABS_NC: u32 = 47;
const R_ARM_THM_MOVT_ABS: u32 = 48;
const PC_RELATIVE: [(u32, &str); 14] = [
	(0, "NONE"),
	(3, "REL32"),
	(10, "THM_CALL"),
	(11, "THM_PC8"),
	(28, "CALL"),
	(29, "JUMP24"),
	(30, "THM_JUMP24"),
	(40, "V4BX"),
	(42, "PREL31"),
	(51, "THM_JUMP19"),
	(102, "THM_JUMP11"),
	(103, "THM_JUMP8"),
	(104, "THM_ALU_PREL_11_0"),
	(105, "THM_PC12"),
];

/// the ABI 8 descriptor's fields (nsc.h nsc_desc with 32-bit pointers), from the image
struct Desc {
	id: u32,
	uid: u32,
	version: u32,
	schema: u32,
	channels: i32,
	colour: u32,
	max_voices: i32,
	hot: u32,
	stream: u32,
	bulk: u32,
}

impl Desc {
	fn read(img: &[u8], at: usize) -> Res<Desc> {
		if at + 96 > img.len() {
			return Err("the descriptor is outside the image".into());
		}
		let w = |k: usize| rd32(img, at + 4 * k);
		let (magic, abi) = (w(0), w(1));
		if magic != awva_component::abi::NSC_MAGIC || abi != NSC_ABI {
			return Err(format!("the descriptor's magic/abi 0x{magic:x}/{abi}: not a component of ABI {NSC_ABI}"));
		}
		// magic abi id uid name short_name summary version schema inputs channels colour max_voices cost
		// tail min_rate max_rate hot stream bulk ...
		Ok(Desc {
			id: w(2),
			uid: w(3),
			version: w(7),
			schema: w(8),
			channels: w(10) as i32,
			colour: w(11),
			max_voices: w(12) as i32,
			hot: w(17),
			stream: w(18),
			bulk: w(19),
		})
	}
}

/// the NUL-terminated string at b[at..]
fn c_string(b: &[u8], at: u32) -> Res<String> {
	let at = at as usize;
	let rest = b.get(at..).ok_or("a string outside its section")?;
	let n = rest.iter().position(|&c| c == 0).ok_or("an unterminated string")?;
	Ok(String::from_utf8_lossy(&rest[..n]).into_owned())
}

struct Half {
	off: u32,
	sym: u32,
	rd: u32,
	imm: u32,
}

/// awva-package module: the image payload of an embedded module (its .nscm); a line of what it holds
pub fn module(a: &ModuleArgs) -> Res<String> {
	let b = read(&a.elf)?;
	let elf = Elf::parse(&b).map_err(|e| format!("{}: {e}", a.elf.display()))?;
	let target = board_target(&a.limits)?;
	let (payload, msg) = build_module(&elf, &|roots| stack_of(&a.elf, roots, &a.stack), &target)?;
	write(&a.out, &payload)?;
	Ok(msg)
}

/// the deepest stack of the given functions: (the deepest, each component function's)
type StackOf<'a> = dyn Fn(&[String]) -> Res<(u32, BTreeMap<String, u32>)> + 'a;

/// a 4-byte place in the image
fn word_at(image: &[u8], off: u32) -> Res<u32> {
	slice(image, off, 4).map(|w| rd32(w, 0)).map_err(|_| format!("a relocation at 0x{off:x}, outside the image"))
}

/// module's work on the ELF read, for the target: the image payload, checked as the target's host
/// checks it, and the line of what it holds
fn build_module(elf: &Elf, stack: &StackOf, target: &Target) -> Res<(Vec<u8>, String)> {
	if elf.typ != 2 {
		return Err("not an executable (link it with module.ld)".into());
	}
	// the image: every allocated section, which must be only .text and .rodata, from 0
	let allowed = [".text", ".rodata"];
	let (mut secs, mut bad) = (Vec::new(), Vec::new());
	for s in elf.sh.iter().filter(|s| s.flags & SHF_ALLOC != 0 && s.size != 0) {
		if allowed.contains(&s.name.as_str()) {
			secs.push(s);
		} else {
			bad.push(format!("{} ({} bytes)", s.name, s.size));
		}
	}
	if !bad.is_empty() {
		return Err(format!("a module is .text and .rodata only, not {}", bad.join(", ")));
	}
	if secs.first().is_none_or(|s| s.addr != 0) {
		return Err("the image must start at 0 (module.ld)".into());
	}
	let mut end = 0u32;
	for s in &secs {
		end = end.max(s.addr.checked_add(s.size).ok_or_else(|| format!("{} ends past 4 GB", s.name))?);
	}
	let size = end.checked_next_multiple_of(4).ok_or("the image ends past 4 GB")?;
	if size > target.image_max {
		return Err(format!("image {size} > {}", target.image_max)); // (check_module's, before the image is made)
	}
	let mut image = vec![0u8; size as usize];
	for s in &secs {
		if s.typ != SHT_PROGBITS {
			return Err(format!("{} is not PROGBITS", s.name));
		}
		image[s.addr as usize..(s.addr + s.size) as usize].copy_from_slice(elf.data(s)?);
	}
	// the relocations of the image's sections (-Wl,-q kept them; r_offset is the address)
	let mut words_at: Vec<u32> = Vec::new();
	let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
	let (mut movw, mut movt): (Vec<Half>, Vec<Half>) = (Vec::new(), Vec::new());
	for s in &elf.sh {
		if s.typ == SHT_RELA {
			return Err(format!("{}: RELA relocations (not expected from arm-none-eabi-ld)", s.name));
		}
		if s.typ != SHT_REL {
			continue;
		}
		let target = elf.sh.get(s.info as usize).ok_or_else(|| format!("{}: the relocations of no section", s.name))?;
		if target.flags & SHF_ALLOC == 0 {
			continue; // debug information
		}
		if !allowed.contains(&target.name.as_str()) {
			return Err(format!("relocations against {}", target.name));
		}
		let sym_of = |i: u32| (s.link != 0).then(|| elf.syms.get(i as usize)).flatten();
		let undefined = |i: u32| -> Res<()> {
			match sym_of(i) {
				Some(sym) if sym.shndx == 0 && i != 0 => Err(format!("an undefined symbol: {} (a module imports nothing)", sym.name)),
				_ => Ok(()),
			}
		};
		for e in elf.data(s)?.as_chunks::<8>().0 {
			let (off, info) = (rd32(e, 0), rd32(e, 4));
			let (typ, symi) = (info & 0xff, info >> 8);
			if typ == R_ARM_ABS32 {
				undefined(symi)?;
				if sym_of(symi).is_some_and(|sym| sym.shndx == SHN_ABS) {
					continue; // an absolute value, not an address in the image
				}
				let w = word_at(&image, off)?;
				if (w & !1) > size {
					return Err(format!("the word at 0x{off:x} (0x{w:x}) points outside the image"));
				}
				words_at.push(off);
			} else if typ == R_ARM_THM_MOVW_ABS_NC || typ == R_ARM_THM_MOVT_ABS {
				undefined(symi)?;
				if sym_of(symi).is_some_and(|sym| sym.shndx == SHN_ABS) {
					continue; // (as an ABS32's)
				}
				let hw = word_at(&image, off)?;
				let (hw1, hw2) = (hw & 0xffff, hw >> 16);
				let is_movw = typ == R_ARM_THM_MOVW_ABS_NC;
				let want = if is_movw { 0xf240 } else { 0xf2c0 };
				if off % 2 != 0 || hw1 & 0xfbf0 != want || hw2 & 0x8000 != 0 {
					return Err(format!("relocation type {typ} at 0x{off:x}: not a Thumb-2 {}", if is_movw { "MOVW" } else { "MOVT" }));
				}
				let imm = (hw1 & 0xf) << 12 | (hw1 >> 10 & 1) << 11 | (hw2 >> 12 & 7) << 8 | hw2 & 0xff;
				let h = Half { off, sym: symi, rd: hw2 >> 8 & 0xf, imm };
				if is_movw { movw.push(h) } else { movt.push(h) }
			} else if let Some((_, name)) = PC_RELATIVE.iter().find(|(t, _)| *t == typ) {
				// the same at any base only when its symbol moves with the image (NONE and V4BX have none)
				let in_image = |sym: &Symbol| elf.sh.get(sym.shndx as usize).is_some_and(|s| allowed.contains(&s.name.as_str()));
				if !matches!(typ, 0 | 40) && !sym_of(symi).is_some_and(in_image) {
					let to = sym_of(symi).map_or("no symbol", |sym| sym.name.as_str());
					return Err(format!("a PC-relative relocation ({name}) at 0x{off:x} to {to}, which isn't in the image"));
				}
				*kinds.entry(name).or_insert(0) += 1;
			} else {
				return Err(format!("relocation type {typ} at 0x{off:x}: only R_ARM_ABS32 and Thumb-2 MOVW/MOVT can be applied"));
			}
		}
	}
	// each MOVT with its MOVW: the one before it that loads the same register from the same symbol,
	// nearest (a MOVW zeroes the register's high half, so it comes first); the address is the two
	// halves together, and both places get it
	let mut pairs: Vec<(u32, u32, u32)> = Vec::new();
	let mut paired = BTreeSet::new();
	for t in &movt {
		let w = movw
			.iter()
			.filter(|w| w.sym == t.sym && w.rd == t.rd && w.off < t.off)
			.max_by_key(|w| w.off)
			.ok_or_else(|| format!("the MOVT at 0x{:x} has no MOVW before it (r{})", t.off, t.rd))?;
		let addr = t.imm << 16 | w.imm;
		if addr > size {
			return Err(format!("the MOVW/MOVT at 0x{:x}/0x{:x} (0x{addr:x}) points outside the image", w.off, t.off));
		}
		pairs.push((w.off, t.off, addr));
		paired.insert(w.off);
	}
	if let Some(w) = movw.iter().find(|w| !paired.contains(&w.off)) {
		return Err(format!("the MOVW at 0x{:x} has no MOVT (a 16-bit address can't be moved to the slot)", w.off));
	}
	// one entry a place, ascending: (kind, address)
	let mut entries: BTreeMap<u32, (u32, Option<u32>)> = words_at.iter().map(|&o| (o, (RELOC_ABS32, None))).collect();
	for &(wo, to, addr) in &pairs {
		for (o, k) in [(wo, RELOC_MOVW), (to, RELOC_MOVT)] {
			if let Some((_, prev)) = entries.get(&o)
				&& *prev != Some(addr)
			{
				return Err(format!("the MOVW at 0x{wo:x} is two addresses"));
			}
			entries.insert(o, (k, Some(addr)));
		}
	}
	let mut words: Vec<u32> = Vec::new();
	for (&o, &(k, addr)) in &entries {
		words.push(o | k << 30);
		if let Some(a) = addr {
			words.push(a);
		}
	}
	if words.len() > MAX_RELOCS as usize {
		return Err(format!("{} relocation words > {MAX_RELOCS}", words.len()));
	}
	if let Some(s) = elf.syms.iter().find(|s| s.shndx == 0 && !s.name.is_empty() && s.bind != 0) {
		return Err(format!("an undefined symbol: {} (a module imports nothing)", s.name));
	}
	let entry = elf.symbol("nsc_entry").filter(|e| e.typ == STT_FUNC).ok_or("no function nsc_entry")?;
	// the component table: the one address inside nsc_entry (a literal, or a MOVW/MOVT pair)
	let lo = entry.value & !1;
	let hi = lo.checked_add(entry.size).ok_or("nsc_entry ends past 4 GB")?;
	let words_set: BTreeSet<u32> = words_at.iter().copied().collect();
	let mut lits: Vec<u32> = words_set.iter().filter(|&&o| lo <= o && o < hi).map(|&o| rd32(&image, o as usize)).collect();
	lits.extend(pairs.iter().filter(|(wo, to, _)| lo <= *wo && *wo < hi && lo <= *to && *to < hi).map(|p| p.2));
	if lits.len() != 1 {
		return Err(format!("nsc_entry has {} addresses: it must return one constant component table", lits.len()));
	}
	let comp = lits[0] as usize;
	if comp + 4 * 17 > image.len() {
		return Err("the component table is outside the image".into());
	}
	let d = Desc::read(&image, rd32(&image, comp) as usize)?;
	// the component's functions (desc, then 16 functions: ABI 8): the stack check's roots
	let by_addr: BTreeMap<u32, &str> =
		elf.syms.iter().filter(|s| s.typ == STT_FUNC && !s.name.is_empty()).map(|s| (s.value & !1, s.name.as_str())).collect();
	let roots: Vec<String> = (1..17)
		.filter_map(|i| by_addr.get(&(rd32(&image, comp + 4 * i) & !1)).map(|s| s.to_string()))
		.collect::<BTreeSet<_>>()
		.into_iter()
		.collect();
	let (deepest, per_fn) = stack(&roots)?;
	// stack_bytes: what the host's audio thread runs (nsc.h: everything but save_preset, which runs
	// on any thread; load_preset, about 5 KB, included)
	let stack = per_fn.iter().filter(|(k, _)| *k != "save_preset").map(|(_, v)| *v).max().unwrap_or(deepest);
	let toolchain = toolchain_of(elf)?;
	let id = c_string(&image, d.id)?;
	let mut h = ModuleHeader {
		abi: NSC_ABI,
		image_size: size,
		reloc_count: words.len() as u32,
		entry_offset: entry.value,
		stack_bytes: stack,
		hot_bytes: d.hot,
		stream_bytes: d.stream,
		bulk_bytes: d.bulk,
		max_voices: d.max_voices,
		channels: d.channels,
		colour: d.colour,
		schema_hash: d.schema,
		..Default::default()
	};
	put_field(&mut h.arch, "armv7em")?;
	put_field(&mut h.fpu, "fpv5-d16")?;
	put_field(&mut h.float_abi, "softfp")?;
	put_field(&mut h.toolchain, &toolchain)?;
	put_field(&mut h.id, &id)?;
	put_field(&mut h.uid, &c_string(&image, d.uid)?)?;
	put_field(&mut h.version, &c_string(&image, d.version)?)?;
	let mut payload: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
	payload.extend_from_slice(&image);
	let text_bytes: u32 = secs.iter().filter(|s| s.name == ".text").map(|s| s.size).sum();
	let other =
		if kinds.is_empty() { "none".to_string() } else { kinds.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ") };
	let mut msg = format!(
		"{id}: image {size} bytes ({text_bytes} text), {} address words and {} MOVW/MOVT pairs to relocate ({} list words; PC-relative, \
		 resolved: {other}), entry 0x{:x}, stack {stack} (with save_preset {deepest}), hot {} stream {} bulk {}, {toolchain}",
		words_set.len(),
		pairs.len(),
		words.len(),
		entry.value,
		d.hot,
		d.stream,
		d.bulk
	);
	if !per_fn.is_empty() {
		let mut by: Vec<_> = per_fn.iter().collect();
		by.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
		msg += &format!("\n{id}: stack per function: {}", by.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
	}
	// as the host checks it: what it would refuse is refused here, in its words
	let sealed = h.seal(&payload);
	check_module(&ModuleHeader::read(&sealed), sealed.len() as u32, target).map_err(|e| format!("{id}: {e}"))?;
	check_relocs(&sealed[MODULE_HEADER..], words.len() as u32, size).map_err(|e| format!("{id}: {e}"))?;
	Ok((sealed, msg))
}

fn write(path: &Path, bytes: &[u8]) -> Res<()> {
	std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn manifest_of(path: &Path) -> Res<Value> {
	let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
	let v = json::parse(&text).map_err(|e| format!("{}: not JSON ({e})", path.display()))?;
	if !matches!(v, Value::Obj(_)) {
		return Err(format!("{}: not a manifest", path.display()));
	}
	Ok(v)
}

fn hex_field(m: &Value, key: &str) -> Res<u32> {
	m.get(key).and_then(Value::as_str).and_then(|s| u32::from_str_radix(s, 16).ok()).ok_or_else(|| format!("the manifest's {key}"))
}

/// an integer field that fits T
fn int_field<T: TryFrom<i64>>(m: &Value, key: &str) -> Res<T> {
	m.get(key).and_then(Value::as_i64).and_then(|v| T::try_from(v).ok()).ok_or_else(|| format!("the manifest's {key}"))
}

fn str_field<'a>(m: &'a Value, key: &str) -> Res<&'a str> {
	m.get(key).and_then(Value::as_str).ok_or_else(|| format!("the manifest's {key}"))
}

pub struct HostArgs {
	pub library: PathBuf,
	pub manifest: PathBuf,
	pub tag: String,
	pub toolchain: String,
	pub out: PathBuf,
	/// the MIDI tables a package's libraries are built with: (max_events, max_note_ids)
	pub midi: Option<(i64, i64)>,
}

/// awva-package host: a PC image payload (its .nscm)
pub fn host(a: &HostArgs) -> Res<String> {
	let m = manifest_of(&a.manifest)?;
	if let Some((events, ids)) = a.midi {
		let have = (m.get("max_events").and_then(Value::as_i64), m.get("max_note_ids").and_then(Value::as_i64));
		if have != (Some(events), Some(ids)) {
			let s = |v: Option<i64>| v.map_or("none".into(), |v| v.to_string());
			return Err(format!(
				"{} is built with max_events {}, max_note_ids {}: a package's libraries are built with {events}, {ids} \
				 (AWVA_PACKAGE_MIDI; awva_add_package_library)",
				a.library.display(),
				s(have.0),
				s(have.1)
			));
		}
	}
	let lib = read(&a.library)?;
	let mut h = ModuleHeader {
		abi: int_field(&m, "abi")?,
		image_size: u32::try_from(lib.len()).map_err(|_| "a library over 4 GB")?,
		hot_bytes: int_field(&m, "hot_bytes")?,
		stream_bytes: int_field(&m, "stream_bytes")?,
		bulk_bytes: int_field(&m, "bulk_bytes")?,
		max_voices: int_field(&m, "max_voices")?,
		channels: int_field(&m, "channels")?,
		colour: m
			.get("colour")
			.and_then(Value::as_str)
			.map_or(Ok(0), |c| u32::from_str_radix(c, 16).map_err(|_| "the manifest's colour"))?,
		schema_hash: hex_field(&m, "schema_hash")?,
		..Default::default()
	};
	let id = str_field(&m, "id")?;
	put_field(&mut h.arch, &a.tag)?;
	put_field(&mut h.toolchain, &a.toolchain.chars().take(23).collect::<String>())?;
	put_field(&mut h.id, id)?;
	put_field(&mut h.uid, str_field(&m, "uid")?)?;
	put_field(&mut h.version, str_field(&m, "version")?)?;
	write(&a.out, &h.seal(&lib))?;
	Ok(format!("{id}: {} image {} bytes", a.tag, lib.len()))
}

pub struct PackageArgs {
	pub out: PathBuf,
	/// (tag, the image payload's file)
	pub images: Vec<(String, PathBuf)>,
	pub manifest: Option<PathBuf>,
	pub engine: Option<String>,
	pub label: Option<String>,
	pub awva: Option<String>,
	pub presets: Option<PathBuf>,
	/// (stem, file)
	pub preset: Vec<(String, PathBuf)>,
}

/// an image payload's header, its own crc checked
fn payload_header(b: &[u8], path: &Path) -> Res<ModuleHeader> {
	if b.len() < MODULE_HEADER {
		return Err(format!("{}: not an image payload (short)", path.display()));
	}
	let h = ModuleHeader::read(b);
	if h.magic != MODULE_MAGIC || crc32(0, &b[..252]) != h.header_crc {
		return Err(format!("{}: not an image payload (magic or header crc)", path.display()));
	}
	Ok(h)
}

/// awva-package package: the engine package (written as <out>.tmp, then renamed: a host watching the
/// folder never sees half a package)
pub fn package(a: &PackageArgs) -> Res<String> {
	let mut images: Vec<(String, Vec<u8>, ModuleHeader)> = Vec::new();
	for (tag, path) in &a.images {
		let b = read(path)?;
		let h = payload_header(&b, path)?;
		let arch = field_text(&h.arch);
		let want = if arch == "armv7em" { BOARD_TAG.to_string() } else { arch.clone() };
		if *tag != want {
			return Err(format!("{}: an {arch} image under the tag {tag}", path.display()));
		}
		if images.iter().any(|(t, _, _)| t == tag) {
			return Err("two images for one target".into());
		}
		images.push((tag.clone(), b, h));
	}
	// the engine: its id, ABI, schema and version, from the images (all one engine's)
	let (id, abi, schema, version, uid) = match images.first() {
		Some((t0, _, f)) => {
			for (tag, _, h) in &images {
				if (&h.id, h.schema_hash, h.abi, &h.version) != (&f.id, f.schema_hash, f.abi, &f.version) {
					return Err(format!("the {tag} image is another engine, schema, ABI or version than the {t0} image"));
				}
			}
			let id = field_text(&f.id);
			if let Some(e) = a.engine.as_deref().filter(|e| *e != id) {
				return Err(format!("--engine {e}, but the images are {id}"));
			}
			(id, f.abi, f.schema_hash, field_text(&f.version), Some(field_text(&f.uid)))
		}
		None => match &a.engine {
			Some(e) => (e.clone(), NSC_ABI, 0, String::new(), None),
			None => return Err("no image: a presets-only package names its engine (--engine)".into()),
		},
	};
	// the engine's fields: the images' (a presets-only package: its id); a manifest given
	// (nsc_manifest's, with the engine's other fields) says the same
	let engine = match &uid {
		Some(uid) => vec![
			("id".to_string(), Value::str(&id)),
			("uid".into(), Value::str(uid)),
			("abi".into(), Value::int(abi as i64)),
			("version".into(), Value::str(&version)),
			("schema_hash".into(), Value::str(&format!("{schema:08x}"))),
		],
		None => vec![("id".to_string(), Value::str(&id))],
	};
	let engine_fields = match &a.manifest {
		Some(p) => {
			let m = manifest_of(p)?;
			for (k, v) in &engine {
				let same = match k.as_str() {
					"abi" => int_field::<u32>(&m, k) == Ok(abi),
					"schema_hash" => hex_field(&m, k) == Ok(schema),
					_ => m.get(k) == Some(v),
				};
				if !same {
					return Err(format!("{}: its {k} isn't the package's ({})", p.display(), v.pretty()));
				}
			}
			m
		}
		None => Value::Obj(engine),
	};
	if let Some(c) = &a.awva
		&& !is_commit(c)
	{
		return Err(format!("--awva {c}: a commit, at least 7 hex digits"));
	}
	// the manifest: the package's own fields, then the engine's, then the images
	let mut m = vec![("format".to_string(), Value::str(PACKAGE_FORMAT)), ("label".into(), Value::str(a.label.as_deref().unwrap_or(&id)))];
	if let Some(c) = &a.awva {
		m.push(("awva".into(), Value::str(c)));
	}
	let mut m = Value::Obj(m);
	if let Value::Obj(fields) = engine_fields {
		for (k, v) in fields {
			m.set(&k, v);
		}
	}
	m.set("images", Value::Arr(images.iter().map(|(t, _, _)| Value::str(t)).collect()));
	m.set("format", Value::str(PACKAGE_FORMAT));
	let manifest = m.pretty() + "\n";
	// the presets, in name order: what every host's reader (awva/preset.h, awva-component's preset)
	// refuses is refused here, by that reader
	let mut presets: Vec<(String, PathBuf)> = Vec::new();
	if let Some(dir) = &a.presets {
		let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
		for f in rd.flatten() {
			let name = f.file_name().to_string_lossy().into_owned();
			if let Some(stem) = name.strip_suffix(".preset.json") {
				presets.push((stem.into(), f.path()));
			}
		}
	}
	presets.extend(a.preset.iter().cloned());
	presets.sort();
	if let Some(w) = presets.windows(2).find(|w| w[0].0 == w[1].0) {
		return Err(format!("two presets {}: {} and {}", w[0].0, w[0].1.display(), w[1].1.display()));
	}
	let mut texts = Vec::new();
	let mut p = Box::new(Preset::new());
	for (stem, f) in &presets {
		let text = read(f)?;
		match preset::read(&text, &mut p) {
			preset::Error::None => {}
			preset::Error::NoFormat => return Err(format!("{}: not an awva-preset/1 file", f.display())),
			e => return Err(format!("{}: not a preset ({})", f.display(), preset::error_name(e).to_string_lossy())),
		}
		if !p.engine.is(id.as_bytes()) {
			return Err(format!("{}: a preset of {}, the package is {id}", f.display(), String::from_utf8_lossy(p.engine.as_bytes())));
		}
		texts.push((stem.clone(), text));
	}
	let mut secs: Vec<(u32, &str, &[u8])> = vec![(KIND_MANIFEST, "manifest", manifest.as_bytes())];
	secs.extend(images.iter().map(|(t, b, _)| (KIND_IMAGE, t.as_str(), b.as_slice())));
	secs.extend(texts.iter().map(|(s, t)| (KIND_PRESET, s.as_str(), t.as_slice())));
	if secs.len() > MAX_SECTIONS as usize {
		return Err("more than 32 sections".into());
	}
	let bytes = write_package(abi, schema, &secs)?;
	let tmp = PathBuf::from(format!("{}.tmp", a.out.display()));
	write(&tmp, &bytes)?;
	std::fs::rename(&tmp, &a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
	let tags: Vec<&str> = images.iter().map(|(t, _, _)| t.as_str()).collect();
	Ok(format!(
		"{}: {id} {version}, {} images ({}), {} presets, {} bytes",
		a.out.display(),
		images.len(),
		if tags.is_empty() { "presets only".into() } else { tags.join(", ") },
		presets.len(),
		bytes.len()
	))
}

/// 7 to 40 lowercase hex digits
fn is_commit(c: &str) -> bool {
	(7..=40).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn header_text(h: &ModuleHeader) -> String {
	format!(
		"id {}, version {}, arch {}, toolchain {}, image_size {}, reloc_count {}, stack_bytes {}, hot_bytes {}, stream_bytes {}, bulk_bytes {}",
		field_text(&h.id),
		field_text(&h.version),
		field_text(&h.arch),
		field_text(&h.toolchain),
		h.image_size,
		h.reloc_count,
		h.stack_bytes,
		h.hot_bytes,
		h.stream_bytes,
		h.bulk_bytes
	)
}

/// awva-package show: what a package or an image payload holds
pub fn show(path: &Path) -> Res<String> {
	let b = read(path)?;
	if b.len() >= 4 && rd32(&b, 0) == MODULE_MAGIC {
		let h = payload_header(&b, path)?;
		return Ok(format!(
			"image payload: {}, fpu {}, float abi {}, entry 0x{:x}",
			header_text(&h),
			field_text(&h.fpu),
			field_text(&h.float_abi),
			h.entry_offset
		));
	}
	check_file(&b)?;
	let h = PackageHeader::read(&b);
	let mut o = format!(
		"package format {}, abi {}, schema {:08x}, {} sections, {} bytes",
		h.format, h.abi, h.schema_hash, h.n_sections, h.file_size
	);
	for s in sections(&b) {
		let kind = match s.kind {
			KIND_MANIFEST => "manifest".to_string(),
			KIND_IMAGE => "image".into(),
			KIND_PRESET => "preset".into(),
			k => k.to_string(),
		};
		o += &format!("\n  {kind} {} @{} {} bytes", s.tag(), s.offset, s.size);
		if s.kind == KIND_IMAGE {
			o += &format!("\n    {}", header_text(&payload_header(s.of(&b), path)?));
		}
	}
	Ok(o)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// a fresh folder for one test, in the system's temporary folder
	fn scratch(name: &str) -> PathBuf {
		let d = std::env::temp_dir().join(format!("awva-package-{}-{name}", std::process::id()));
		let _ = std::fs::remove_dir_all(&d);
		std::fs::create_dir_all(&d).expect("a folder");
		d
	}

	/// a presets-only package of "x" with these preset files (stem, text)
	fn presets_package(name: &str, files: &[(&str, &str)]) -> Res<String> {
		let d = scratch(name);
		let mut preset = Vec::new();
		for (stem, text) in files {
			let f = d.join(format!("{stem}.preset.json"));
			std::fs::write(&f, text).expect("written");
			preset.push((stem.to_string(), f));
		}
		let a = PackageArgs {
			out: d.join("x.awvapkg"),
			images: Vec::new(),
			manifest: None,
			engine: Some("x".into()),
			label: None,
			awva: None,
			presets: None,
			preset,
		};
		package(&a)
	}

	#[test]
	fn a_manifest_given_is_the_images_engine() {
		let d = scratch("manifest");
		let mut h =
			ModuleHeader { abi: NSC_ABI, image_size: 4, max_voices: 1, channels: 1, schema_hash: 0x1234_abcd, ..Default::default() };
		for (f, v) in [(&mut h.arch[..], "x86_64-linux"), (&mut h.id[..], "x"), (&mut h.uid[..], "com.x"), (&mut h.version[..], "1.0.0")] {
			put_field(f, v).expect("fits");
		}
		std::fs::write(d.join("x.nscm"), h.seal(b"code")).expect("written");
		let with = |m: &str| {
			std::fs::write(d.join("x.json"), m).expect("written");
			package(&PackageArgs {
				out: d.join("x.awvapkg"),
				images: vec![("x86_64-linux".into(), d.join("x.nscm"))],
				manifest: Some(d.join("x.json")),
				engine: None,
				label: None,
				awva: None,
				presets: None,
				preset: Vec::new(),
			})
		};
		let m = |id: &str, uid: &str, abi: u32, version: &str, schema: &str| {
			format!(r#"{{"id": "{id}", "uid": "{uid}", "abi": {abi}, "version": "{version}", "schema_hash": "{schema}", "name": "X"}}"#)
		};
		assert!(with(&m("x", "com.x", NSC_ABI, "1.0.0", "1234abcd")).is_ok());
		for bad in [
			m("y", "com.x", NSC_ABI, "1.0.0", "1234abcd"),
			m("x", "com.y", NSC_ABI, "1.0.0", "1234abcd"),
			m("x", "com.x", NSC_ABI + 1, "1.0.0", "1234abcd"),
			m("x", "com.x", NSC_ABI, "1.0.1", "1234abcd"),
			m("x", "com.x", NSC_ABI, "1.0.0", "1234abce"),
			r#"{"id": "x", "name": "X"}"#.to_string(),
		] {
			assert!(with(&bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn two_presets_of_one_name_are_refused() {
		let ok = r#"{"format": "awva-preset/1", "engine": {"id": "x"}}"#;
		assert!(presets_package("preset-twice", &[("01-a", ok), ("01-a", ok)]).is_err());
	}

	#[test]
	fn a_preset_every_host_refuses_is_refused() {
		let ok = r#"{"format": "awva-preset/1", "engine": {"id": "x", "params_hash": "0123abcd"}, "params": {"a": 1}}"#;
		assert!(presets_package("preset-ok", &[("01-a", ok)]).is_ok());
		for (what, text) in [
			("a hash that isn't 8 hex digits", r#"{"format": "awva-preset/1", "engine": {"id": "x", "params_hash": "12"}}"#),
			("a value that isn't a number", r#"{"format": "awva-preset/1", "engine": {"id": "x"}, "params": {"a": "s"}}"#),
			("an id too long", r#"{"format": "awva-preset/1", "engine": {"id": "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}}"#),
			("no format", r#"{"engine": {"id": "x"}}"#),
			("another engine's", r#"{"format": "awva-preset/1", "engine": {"id": "y"}}"#),
			("an engine that isn't an object", r#"{"format": "awva-preset/1", "engine": "x"}"#),
		] {
			assert!(presets_package("preset-bad", &[("01-a", text)]).is_err(), "{what}");
		}
	}

	/// A module's ELF as module.ld links one: .text (nsc_entry at 0: two instructions, then its literal,
	/// the component table's address; then room for more), .rodata (at 32: the table, whose functions
	/// are all nsc_entry; the descriptor at 100; its strings at 196), their relocations and symbols
	/// (1 the table, 2 nsc_entry, then any more).
	struct TestElf {
		text: Vec<u8>,
		rodata: Vec<u8>,
		/// (offset, type, symbol): .text's, then .rodata's (their offsets the addresses)
		rel_text: Vec<(u32, u32, u32)>,
		rel_rodata: Vec<(u32, u32, u32)>,
		/// (name, value, size, info, section)
		syms: Vec<(&'static str, u32, u32, u8, u16)>,
	}

	const RODATA: u32 = 32;

	impl TestElf {
		fn new() -> TestElf {
			let mut text = vec![0u8; RODATA as usize];
			text[..4].copy_from_slice(&[0x00, 0x48, 0x70, 0x47]); // ldr r0, [pc, #0]; bx lr
			text[4..8].copy_from_slice(&RODATA.to_le_bytes());
			let (desc, strings) = (RODATA + 68, RODATA + 164);
			let mut ro: Vec<u32> = vec![desc];
			ro.extend([1u32; 16]); // (nsc_entry's address, its Thumb bit set)
			let mut d = [0u32; 24];
			(d[0], d[1], d[2], d[3], d[7], d[8]) = (awva_component::abi::NSC_MAGIC, NSC_ABI, strings, strings + 2, strings + 8, 0x1234);
			(d[10], d[12], d[17]) = (1, 16, 1000);
			ro.extend(d);
			let mut rodata: Vec<u8> = ro.iter().flat_map(|w| w.to_le_bytes()).collect();
			rodata.extend_from_slice(b"t\x00com.t\x001.0.0\x00");
			let mut rel_rodata = vec![(RODATA, R_ARM_ABS32, 1)];
			rel_rodata.extend((1..17).map(|i| (RODATA + 4 * i, R_ARM_ABS32, 2)));
			rel_rodata.extend([2, 3, 7].map(|w| (desc + 4 * w, R_ARM_ABS32, 1)));
			TestElf {
				text,
				rodata,
				rel_text: vec![(4, R_ARM_ABS32, 1)],
				rel_rodata,
				syms: vec![("comp", RODATA, 68, 1, 2), ("nsc_entry", 1, 8, 0x12, 1)],
			}
		}

		fn bytes(&self) -> Vec<u8> {
			let mut b = vec![0u8; 52];
			let put = |b: &mut Vec<u8>, data: &[u8]| -> (u32, u32) {
				while !b.len().is_multiple_of(4) {
					b.push(0);
				}
				let at = b.len() as u32;
				b.extend_from_slice(data);
				(at, data.len() as u32)
			};
			let rels =
				|r: &[(u32, u32, u32)]| r.iter().flat_map(|&(o, t, s)| [o, s << 8 | t]).flat_map(u32::to_le_bytes).collect::<Vec<u8>>();
			let mut strtab = vec![0u8];
			let mut symtab = vec![0u8; 16];
			for &(name, value, size, info, shndx) in &self.syms {
				let n = strtab.len() as u32;
				strtab.extend_from_slice(name.as_bytes());
				strtab.push(0);
				for w in [n, value, size] {
					symtab.extend_from_slice(&w.to_le_bytes());
				}
				symtab.extend_from_slice(&[info, 0]);
				symtab.extend_from_slice(&shndx.to_le_bytes());
			}
			let names = ["", ".text", ".rodata", ".rel.text", ".rel.rodata", ".symtab", ".strtab", ".shstrtab"];
			let mut shstr = Vec::new();
			let mut name_at = Vec::new();
			for n in names {
				name_at.push(shstr.len() as u32);
				shstr.extend_from_slice(n.as_bytes());
				shstr.push(0);
			}
			let text = put(&mut b, &self.text);
			let rodata = put(&mut b, &self.rodata);
			let rel_text = put(&mut b, &rels(&self.rel_text));
			let rel_rodata = put(&mut b, &rels(&self.rel_rodata));
			let sym = put(&mut b, &symtab);
			let str_ = put(&mut b, &strtab);
			let shs = put(&mut b, &shstr);
			// (type, flags, addr, (offset, size), link, info)
			type Sh = (u32, u32, u32, (u32, u32), u32, u32);
			let sh: [Sh; 8] = [
				(0, 0, 0, (0, 0), 0, 0),
				(SHT_PROGBITS, SHF_ALLOC | 4, 0, text, 0, 0),
				(SHT_PROGBITS, SHF_ALLOC, RODATA, rodata, 0, 0),
				(SHT_REL, 0, 0, rel_text, 5, 1),
				(SHT_REL, 0, 0, rel_rodata, 5, 2),
				(SHT_SYMTAB, 0, 0, sym, 6, 2),
				(3, 0, 0, str_, 0, 0),
				(3, 0, 0, shs, 0, 0),
			];
			let shoff = put(&mut b, &[]).0;
			for (i, (typ, flags, addr, (off, size), link, info)) in sh.into_iter().enumerate() {
				for w in [name_at[i], typ, flags, addr, off, size, link, info, 4, 0] {
					b.extend_from_slice(&w.to_le_bytes());
				}
			}
			b[..8].copy_from_slice(b"\x7fELF\x01\x01\x01\x00");
			let h16 = |b: &mut Vec<u8>, at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
			h16(&mut b, 16, 2); // an executable
			h16(&mut b, 18, 40); // ARM
			b[20..24].copy_from_slice(&1u32.to_le_bytes());
			b[32..36].copy_from_slice(&shoff.to_le_bytes());
			h16(&mut b, 40, 52);
			h16(&mut b, 46, 40);
			h16(&mut b, 48, 8);
			h16(&mut b, 50, 7);
			b
		}
	}

	fn no_stack_check(_: &[String]) -> Res<(u32, BTreeMap<String, u32>)> {
		Ok((200, BTreeMap::from([("process".to_string(), 200)])))
	}

	/// a board with room for the test module
	fn test_target() -> Target {
		Target {
			tag: BOARD_TAG.into(),
			arch: "armv7em".into(),
			fpu: "fpv5-d16".into(),
			float_abi: "softfp".into(),
			hot_max: 24 * 1024,
			stream_max: 100 * 1024,
			bulk_max: 160 * 1024,
			image_max: 43360,
			stack_max: 3072,
			voices: 1,
		}
	}

	/// module's work on these bytes: the image payload's header and payload
	fn built(b: &[u8]) -> Res<(ModuleHeader, Vec<u8>)> {
		let (p, _) = build_module(&Elf::parse(b)?, &no_stack_check, &test_target())?;
		Ok((ModuleHeader::read(&p), p[MODULE_HEADER..].to_vec()))
	}

	#[test]
	fn a_module_is_its_image_and_its_relocations() {
		let (h, payload) = built(&TestElf::new().bytes()).expect("a module");
		assert_eq!((field_text(&h.id), field_text(&h.uid), field_text(&h.version)), ("t".into(), "com.t".into(), "1.0.0".into()));
		assert_eq!((h.image_size, h.entry_offset, h.max_voices, h.channels, h.hot_bytes), (RODATA + 180, 1, 16, 1, 1000));
		// the literal, the table's 17 words and the descriptor's 3 strings
		assert_eq!(h.reloc_count, 1 + 17 + 3);
		assert_eq!(check_relocs(&payload, h.reloc_count, h.image_size), Ok(()));
	}

	/// a Thumb-2 MOVW (T3) or MOVT (T1) of register 3 with the immediate v
	fn put_movw_movt(text: &mut [u8], at: usize, movt: bool, v: u32) {
		let hw1 = if movt { 0xf2c0 } else { 0xf240 } | (v >> 1 & 0x400) | (v >> 12 & 0xf);
		let hw2 = (v << 4 & 0x7000) | 0x0300 | (v & 0xff);
		text[at..at + 2].copy_from_slice(&(hw1 as u16).to_le_bytes());
		text[at + 2..at + 4].copy_from_slice(&(hw2 as u16).to_le_bytes());
	}

	const SHN_ABS_SYM: (&str, u32, u32, u8, u16) = ("PERIPHERAL", 0x4000_1000, 0, 0x10, SHN_ABS);

	#[test]
	fn an_absolute_symbol_is_never_relocated_nor_reached_pc_relative() {
		// a MOVW/MOVT pair that loads an absolute address (a peripheral's): not an image address
		for value in [0x4000_1000, 0x10] {
			let mut e = TestElf::new();
			e.syms.push(("PERIPHERAL", value, 0, 0x10, SHN_ABS));
			put_movw_movt(&mut e.text, 8, false, value & 0xffff);
			put_movw_movt(&mut e.text, 12, true, value >> 16);
			e.rel_text.extend([(8, R_ARM_THM_MOVW_ABS_NC, 3), (12, R_ARM_THM_MOVT_ABS, 3)]);
			let (h, _) = built(&e.bytes()).expect("a module");
			assert_eq!(h.reloc_count, 21, "0x{value:x}: no relocation for it");
		}
		// a call to an absolute address: linked for the image at 0, wrong at any other place
		let mut e = TestElf::new();
		e.syms.push(SHN_ABS_SYM);
		e.rel_text.push((16, 10, 3)); // R_ARM_THM_CALL
		assert!(built(&e.bytes()).is_err());
		let mut e = TestElf::new();
		e.rel_text.push((16, 10, 2)); // (to nsc_entry: the same at any base)
		assert!(built(&e.bytes()).is_ok());
	}

	#[test]
	fn a_module_any_host_would_refuse_is_refused() {
		// an address word at an odd place (a packed struct's pointer)
		let mut e = TestElf::new();
		e.rodata.extend_from_slice(&[0, 0x20, 0, 0, 0, 0]);
		e.rel_rodata.push((RODATA + 179, R_ARM_ABS32, 1));
		assert!(built(&e.bytes()).is_err(), "a misaligned word");
		// a descriptor's channels or voices no host takes
		for (w, v) in [(10, 3u32), (12, 0)] {
			let mut e = TestElf::new();
			let at = 68 + 4 * w;
			e.rodata[at..at + 4].copy_from_slice(&v.to_le_bytes());
			assert!(built(&e.bytes()).is_err(), "word {w} = {v}");
		}
		// an image larger than the host's slot, regions larger than its arenas, a stack deeper than its spare
		let small = |f: &dyn Fn(&mut Target)| {
			let mut t = test_target();
			f(&mut t);
			build_module(&Elf::parse(&TestElf::new().bytes()).expect("an ELF"), &no_stack_check, &t).err()
		};
		assert_eq!(small(&|_| {}), None);
		assert!(small(&|t| t.image_max = 200).is_some_and(|e| e.ends_with("image 212 > 200")));
		assert!(small(&|t| t.hot_max = 999).is_some_and(|e| e.ends_with("hot 1 KB > 1 KB")));
		assert!(small(&|t| t.stack_max = 199).is_some_and(|e| e.ends_with("stack 200 > 199")));
	}

	#[test]
	fn the_limits_header_is_the_hosts_target() {
		let d = scratch("limits");
		let h = d.join("module_host.hpp");
		let text = "constexpr uint32_t kStateArena = 24 * 1024, kFastArena = 100 * 1024, kLargeArena = 160 * 1024;\n\
			constexpr uint32_t kStackSpare = 3072;\nconstexpr uint32_t kSlotImage = 43360;\n";
		std::fs::write(&h, text).expect("written");
		let t = board_target(&h).expect("a target");
		assert_eq!((t.tag.as_str(), t.arch.as_str(), t.fpu.as_str(), t.float_abi.as_str()), (BOARD_TAG, "armv7em", "fpv5-d16", "softfp"));
		assert_eq!((t.hot_max, t.stream_max, t.bulk_max, t.image_max, t.stack_max, t.voices), (24576, 102400, 163840, 43360, 3072, 1));
		std::fs::write(&h, text.replace("kSlotImage", "kSlot")).expect("written");
		assert!(board_target(&h).is_err(), "every limit is the host's");
	}

	#[test]
	fn a_malformed_elf_is_refused_never_a_panic() {
		let good = TestElf::new().bytes();
		let mut tried = 0;
		let mut each = |b: &[u8]| {
			let _ = built(b);
			tried += 1;
		};
		for n in 0..good.len() {
			each(&good[..n]);
		}
		for at in 0..good.len() {
			for v in [0x00u8, 0xff, 0x7f, 0x80, good[at].wrapping_add(1)] {
				let mut b = good.clone();
				b[at] = v;
				each(&b);
			}
		}
		for at in (0..good.len() - 3).step_by(2) {
			for v in [u32::MAX, 0x7fff_ffff, 0x8000_0000, 0xffff_fff0, good.len() as u32] {
				let mut b = good.clone();
				b[at..at + 4].copy_from_slice(&v.to_le_bytes());
				each(&b);
			}
		}
		assert!(tried > 5000);
	}

	#[test]
	fn a_manifest_number_that_doesnt_fit_its_field_is_refused() {
		let m = json::parse(r#"{"hot_bytes": 5000000000, "channels": -1, "max_voices": 3000000000}"#).expect("JSON");
		assert!(int_field::<u32>(&m, "hot_bytes").is_err(), "not truncated to 705032704");
		assert!(int_field::<u32>(&m, "channels").is_err());
		assert!(int_field::<i32>(&m, "max_voices").is_err());
		assert_eq!(int_field::<i32>(&m, "channels"), Ok(-1));
	}

	#[test]
	fn names_and_versions() {
		assert_eq!(function_name("_ZN4nsc4ShimIN4awva7engines6strisyEE14process_voicesEPv"), "process_voices");
		assert_eq!(function_name("_ZN14awva_component4shim4init17h0123456789abcdefE"), "init");
		assert_eq!(function_name("memcpy"), "memcpy");
		assert_eq!(version_in("GCC: (Arm GNU Toolchain 14.2.Rel1 (Build arm-14.52)) 14.2.1 20241119").as_deref(), Some("14.2.1"));
		assert_eq!(version_in("x 1.2 3.4.5").as_deref(), Some("3.4.5"));
	}
}
