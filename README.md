# kiln-metadata

Moonraker's G-code metadata reader (`metadata.py`) and Kiln OS's 3MF
upload unpacker (`kiln_3mf.py`) in Rust, for
[Kiln OS](https://github.com/djvalic/kiln-os) on the Flashforge AD5X
(Ingenic X2600: MIPS32r5, FP64, NaN2008).

It is in the pre-release Kiln OS v1.2.0-rc2, for testers, as
`/usr/bin/kiln-metadata`. Moonraker runs it first and runs its own Python
code as before after any non-zero exit, a timeout or a crash (Moonraker
patches 0012 and 0013, in `moonraker-patch/`). Without the binary nothing
changes.

This tree is the source of that binary: the kiln-metadata repository at
commit 06bd5523c4e36d7827180db93de097179d11182c. Kiln OS v1.2.0-rc2's
`/usr/bin/kiln-metadata` is `tools/build-mips.sh HOST_DIR` of this source
(sha256 432be30dc2d61aa23c26fb8e6435f54114b28769ff629c82cd57464fce60f6b3,
657,712 bytes).

## What it is

- `kiln-metadata -c CONFIG` (and the rest of metadata.py's command line):
  a drop-in for `python3 metadata.py`, the program Moonraker's
  file_manager runs for every G-code file. It writes the same JSON on
  stdout, the same thumbnail files in `.thumbs/`, the same exit codes and
  the same log lines on stderr (Python tracebacks shortened to their first
  and last line). Source: Moonraker b559b9a81 with Kiln OS's patches
  0001-0011 (`buildroot/package/moonraker` in Kiln OS).
- `kiln-metadata 3mf plan|extract ...`: Kiln OS's `kiln_3mf.py` (its
  Moonraker patch 0003, sliced `.gcode.3mf` uploads): the same plate
  choice, file names, refusals and texts, as one JSON line.
- Exit 3 means "left to the Python code": a case this port does not
  handle the same way for sure (an image format other than PNG/JPEG/QOI,
  a damaged or interlaced PNG, a truncated JPEG, a zip64 or bzip2 member,
  XML it does not parse, ...). It exits before it changed anything the
  Python run would see differently. The Moonraker patches run the Python
  code after any non-zero exit.

## How it was checked

The reference is the code Kiln OS runs: Moonraker b559b9a81 with Kiln OS's
patches, run by the printer image's own Python 3.14.5, Pillow 12.0.0,
zlib 1.3.2 and libjpeg 9 under qemu-mipsel. The MIPS build of
kiln-metadata ran the same cases under qemu, and stdout, stderr, the exit
code and every file written were compared byte for byte:

- metadata.py: 208 cases (real OrcaSlicer, Cura and Klipper test files
  from public projects, synthetic files for every slicer metadata.py
  knows, thumbnails in every PNG/JPEG/QOI variant, UFP files, command
  line cases, edge cases): 197 equal, 11 left to the Python code (exit 3),
  0 different.
- kiln_3mf.py: 52 cases (plates, names, md5, damaged and hostile zips, the
  size limits): 48 equal, 4 left to the Python code, 0 different.
- The patches: Moonraker's own code with the patches applied, with and
  without the binary, a binary that defers, hangs or fails half-way: the
  same results as without the binary.
- `cargo test` checks the regex engine against 60,695 results of Python's
  `re` over all 125 patterns metadata.py uses.

The test harness that runs the printer's Python under qemu needs files
from a Kiln OS image and is not part of this tree.

## Building

    cargo build --release                       # x86-64 (the host's zlib and libjpeg)
    cargo test --release
    tools/build-mips.sh HOST_DIR                # the AD5X

`rust-toolchain.toml` pins the nightly toolchain (rustup installs it with
rust-src for `-Zbuild-std`), `Cargo.lock` pins the one crate it uses
(zmij). HOST_DIR is a Buildroot `output/host` of Kiln OS: the
`mipsel-buildroot-linux-gnu` cross compiler and a sysroot with glibc, zlib
and libjpeg 9 (MIPS32r5, FP64, NaN2008). The target spec is
`targets/mipsel-kiln-linux-gnu.json`; Rust's own mipsel-unknown-linux-gnu
is MIPS32r2 with legacy NaNs and doesn't link with the printer's
libraries. Output: `target/mipsel-kiln-linux-gnu/release/kiln-metadata`,
stripped; `readelf -A` shows MIPS32r5, hard float with a 64-bit FPU, and
the header flags nan2008. It links the system's libz.so.1 and
libjpeg.so.9, the libraries Pillow uses on the printer, so thumbnails come
out with the same bytes.

On x86-64, PNG bytes can differ from Python's where the host's zlib is
zlib-ng, and JPEG pixels where the host's libjpeg is libjpeg-turbo; on the
printer both libraries are the ones Pillow uses.

`src/pytables.rs` is made by `tools/gen_tables.py` (Python 3.14),
`crates/kiln-py/tests/data` by `crates/kiln-py/tests/gen_py.py`, and
`tests/data/re_vectors.json` by `tools/re_vectors.py METADATA_PY` (the
patched Moonraker's `moonraker/components/file_manager/metadata.py`).

## Layout

| Path | |
|---|---|
| `crates/kiln-metadata/src/` | `main.rs` (main, extract_metadata, processors), `cli.rs` (argparse), `slicers.rs` (the slicer classes), `thumbs.rs` (parse_thumbnails), `image/` (Pillow 12.0.0: PNG/JPEG/QOI open, thumbnail, PNG save), `ufp.rs`, `threemf.rs` (kiln_3mf), `pyre.rs` (Python `re`), `py.rs` (float/int/sum/b64decode/json), `jsonread.rs`, `zlib.rs`, `md5.rs`, `pytables.rs` (generated) |
| `crates/kiln-metadata/csrc/kiln_shim.c` | zlib and libjpeg calls, made the way Pillow and CPython make them |
| `crates/kiln-py/` | a copy of the klippy port's kiln-py ([kiln-host](https://github.com/djvalic/kiln-host)): float repr, round, str.strip, repr |
| `moonraker-patch/0012-*.patch` | file_manager: `/usr/bin/kiln-metadata` first, metadata.py after any non-zero exit |
| `moonraker-patch/0013-*.patch` | kiln_3mf.py: `kiln-metadata 3mf` first, its own code after any non-zero exit |
| `tools/` | `build-mips.sh`, and the generators named above |

## Differences kept on purpose

- `prog` in argparse texts is the program's own name (`kiln-metadata`,
  where Python says `metadata.py`). With `-f` and no `-p`, the folder is
  the binary's (metadata.py's is its own folder; Moonraker always passes
  it).
- Tracebacks: first and last line only (and Python 3.14's notes).
- Object processing (`check_objects`) behaves as on Kiln OS, where
  preprocess_cancellation is not installed. A config with external file
  processors (none are registered on Kiln OS) is left to metadata.py.
- argparse colour output on a terminal is not reproduced.

## License

GPL-3.0 (`LICENSE`), as Moonraker. Moonraker is by Eric Callahan and
contributors (https://github.com/Arksine/moonraker), licensed under the GNU
GPLv3; kiln-metadata is a port of its metadata.py, and the patches in
`moonraker-patch/` change Moonraker's own files. Parts are ported from
Pillow and from CPython's standard library; their notices are in
[THIRD-PARTY.md](THIRD-PARTY.md).
