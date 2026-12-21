# Engine packages (.awvapkg)

An awva engine ships as **one file**, `<id>-<slug>.awvapkg`, that every host loads:
- the app and the plugins take the PC library for their own OS and CPU;
- a host's virtual device takes the same library, installed into one of its engine slots;
- an embedded Cortex-M7 host takes the module image, installed into a flash slot.

Each host reads its own image and the presets it uses, and skips the rest. The format and its checks are `component/include/nsc/package.h`. It is freestanding (no allocation, no I/O), so an embedded host's loader uses the same file. The crate `awva-package` (`rust/awva-package`) reads, checks and writes them in Rust (the app, the packager, an embedded host's board tool); its wire format (`src/format.rs`) is package.h function for function, and `component/tests/packages/` holds the golden vectors both read, with the same verdicts in the same words.

In Rust a package is only ever seen checked:
- `Package::parse(&bytes)` checks the container, every section's crc and the manifest, or says why not (`awva_package::Error`);
- `package.image(&target)` gives the image a target takes, checked as the target checks it (`Target::pc(tag)` for a PC);
- `Package::write(&manifest, &images, &presets)` writes only what reads back.

## The file

All values are little-endian, and every offset counts from the start of the file.

| part | size | what |
|---|---|---|
| package header | 64 B | `NSCP`, format 1, header size 64, `NSC_ABI`, schema hash, section count, table offset 64, file size, the table's crc32. Bytes 32..59 are zero; the header's own crc32 is at 60. |
| section table | n × 48 B | per section: u32 kind, char tag[32] (NUL-padded, at most 31 characters), u32 offset, size, crc32. Offsets ascend, are 4-byte aligned and don't overlap; at most 32 sections; no two of one kind and tag. |
| sections | | kind 1: the manifest (the first section, and only there). Kind 2: an image, its tag the target. Kind 3: a preset file, its tag the file's name. No other kind. |

**An image section** holds three things, in order:
1. A 256-byte module header: magic `NSCM`, the ABI, the target's architecture, FPU and float ABI, the toolchain, the image's size, its relocations, `nsc_entry`'s offset, the stack (`stack_bytes`: the deepest of the calls an audio thread makes, `load_preset` included, `save_preset` not), the regions, the voices, the channels, the colour, the schema, the id, uid and version, and the crcs.
2. The relocation list (Arm only): the places that hold an address, ascending. Each entry's first word is the place's offset (bits 0..29) and its kind (bits 30..31): a word that holds an address (GCC's `-mword-relocations` leaves only these), or a Thumb-2 MOVW or MOVT that loads half of one (LLVM's, an engine in Rust), followed by the address as linked (`nsc/package.h`).
3. The image itself.

On a PC the image is the DLL, dylib or so as it is built, with no relocations: the OS loader relocates it. On an embedded host it is the module linked at 0, which the host relocates into its slot as it writes it. The relocations come first so the host can stream the image straight into flash.

**Targets** (the image tags):
- a Cortex-M7 host (FPv5-D16, softfp): `armv7em-fpv5-d16-softfp`;
- PCs: `x86_64-windows`, `arm64-windows`, `arm64-macos`, `x86_64-macos`, `x86_64-linux`, `arm64-linux`.

macOS images are thin, one per tag.

**Presets** are awva-preset/1 files, one section each, read in tag (name) order.

## The manifest

```json
{
  "format": "awva-package/2",
  "label": "brass v3",
  "awva": "543e6ed",
  "id": "brass",
  "uid": "com.sorbet-ai.awva.brass",
  "abi": 9,
  "version": "543e6ed",
  "schema_hash": "1a2b3c4d",
  "...": "the rest of nsc_manifest's fields: name, short_name, summary, the regions, params, presets",
  "images": ["armv7em-fpv5-d16-softfp", "x86_64-windows"]
}
```

- **`format`**: exactly `awva-package/2`.
- **`label`**: the name a host lists the package by.
- **`awva`**: the commit the images are built on (7 to 40 lowercase hex digits). A host refuses a package that isn't on its own pinned commit.
- **`id`**: the engine.
- **`images`**: the targets there are images for: the package's image sections' tags, in their order. If it is empty, the package is **presets-only**: new presets for the built-in engine `id`.

Hosts check, before loading anything:
- the header's and the table's crcs, format 1, and the table's rules;
- every section's crc (an embedded host: its image's, as it streams);
- the manifest (a host in Rust);
- that there is an image for the host's own target;
- the module header: its own crc and integrity first, then the ABI (the host's), the architecture, the FPU and float ABI, the regions, the image (an embedded host's slot), the stack and the voices.

A refused package is listed with its reason and never loaded.

## Writing one

From a build of the SDK, with Python 3:

```
cmake --build build/sdk --target package_<id>      # -> build/sdk/packages/<id>-<slug>.awvapkg
cmake --build build/sdk --target packages          # every engine's
```

Each package holds the component's library as this PC's image and the engine's preset files (`presets/<id>`).
- The library is built with the MIDI table sizes every host of a package takes: a block's events, the host's note ids and a control step's messages, `AWVA_PACKAGE_MIDI` (default 256 / 16 / 256: an embedded host's, whose slots and virtual device refuse larger state). Its descriptor states them (`max_events`, `max_note_ids`).
- `AWVA_PACKAGE_LABEL` sets the label (default: the id).
- `AWVA_PACKAGE_AWVA` sets the commit stamp (default: the build's version, when that is a commit).
- `AWVA_PACKAGE_SLUG` sets the file name's last part.
- `AWVA_PACKAGE_DIR` sets where the files go.

In your own project, `awva_add_package_library(<target> <id>)` builds an engine's library with those sizes and `awva_add_package(<target> <library target> <id> <out.awvapkg> [LABEL ...])` packs it; the packager refuses a library built with other sizes.

By hand, the packager `awva-package` (`rust/awva-package`: `cargo run --release -p awva-package -- ...` in `rust/`; a CMake build has it as the target `awva_package_tool`):

```
awva-package host <library> <manifest.json> <tag> "<toolchain>" <id>.nscm      # a PC image payload
awva-package package <out.awvapkg> --image <tag>=<x.nscm>... --manifest <manifest.json> \
    --label "<label>" --awva <commit> --presets presets/<id>
awva-package package <out.awvapkg> --engine <id> --label "<label>" --presets <dir>   # presets-only
awva-package show <x.awvapkg>                                                         # what it holds
```

An embedded host's image payload comes from its own module build (`awva-package module <elf> <out.nscm> --objdump <objdump> --stackcheck <checker> --limits <header>`: the module ELF, the host's stack checker and its limits header: arenas, stack to spare, slot) and joins a package as one more `--image`. The packager refuses what a host would refuse, in its words: a module image is checked against the host's limits as the host checks it, a preset file is read by the hosts' own preset reader, a `--manifest` must name the images' engine (id, uid, ABI, version, schema). A package is written as `<out>.tmp` and then renamed, so a host watching the folder never sees half of one.
