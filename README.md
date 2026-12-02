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

Kiln OS v1.2.0-rc2's `/usr/bin/kiln-metadata` is `tools/build-mips.sh
HOST_DIR` of the kiln-metadata repository at commit
06bd5523c4e36d7827180db93de097179d11182c (sha256
432be30dc2d61aa23c26fb8e6435f54114b28769ff629c82cd57464fce60f6b3,
657,712 bytes). This tree adds one fix on top: a `slice_info.config`
with a character XML does not allow (U+0000..U+001F other than tab,
newline and carriage return, raw or as `&#x1c;`; U+FFFE, U+FFFF) is now
left to kiln_3mf.py, which ignores such a file (ElementTree raises);
rc2's binary read it and could pick fewer plates. The same build of this
tree: sha256 980fd58473b6ff2494957579ae3fe5841460b2d4f07ec325a17f95f2d5e0a166,
657,712 bytes.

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

- metadata.py: 215 cases (real OrcaSlicer, Cura and Klipper test files
  from public projects, synthetic files for every slicer metadata.py
  knows, thumbnails in every PNG/JPEG/QOI variant, UFP files, command
  line cases, edge cases such as U+001C..U+001F around numbers, which
  float() and int() refuse and str.strip() removes): 204 equal, 11 left
  to the Python code (exit 3),
  0 different.
- kiln_3mf.py: 57 cases (plates, names, md5, damaged and hostile zips, the
  size limits, characters XML refuses): 50 equal, 7 left to the Python
  code, 0 different.
- The patches: Moonraker's own code with the patches applied, with and
  without the binary, a binary that defers, hangs or fails half-way: the
  same results as without the binary.
- `cargo test` checks the regex engine against 60,695 results of Python's
  `re` over all 125 patterns metadata.py uses.

The same checks run on x86-64 against a stock CPython 3.14.5 built with
the image's zlib, libjpeg and Pillow versions (below); on both corpora
that reference gives the same results as the printer image's Python
(215 of 215 and 57 of 57 cases equal). The x86-64 build of
kiln-metadata, linked against the same zlib and libjpeg versions, gives
the same counts as the MIPS build (204/11/0 and 50/7/0).

Other measurements (median per file over 23 files, 3 runs each; qemu
numbers show the ratio, not printer timing):

| | peak RSS | CPU |
|---|---|---|
| metadata.py, Python 3.14.10 + Pillow 13, x86-64 | 30.7 MiB | 89 ms |
| kiln-metadata, x86-64 | 7.0 MiB | 27 ms |
| metadata.py, printer image's Python, qemu-mipsel | 50.3 MiB (start-up 26.4) | 1234 ms |
| kiln-metadata MIPS, qemu-mipsel | 12.7 MiB (start-up 8.4) | 318 ms |

For a 126 MiB plate in a 14 MiB `.gcode.3mf` on x86-64, `kiln_3mf.py`
as its own process peaks at 22-23 MiB (10.2 MiB of it Python's start)
and `kiln-metadata 3mf` at 3.2-3.7 MiB, with about the same CPU time for
the extraction (205 and 210 ms). On the printer `kiln_3mf.py` runs inside
Moonraker's process, so the difference there is mostly that the work
leaves Moonraker's process.

With the patches' fallback (metadata.py after any non-zero exit), 213 of
the 215 cases are equal; the other 2 are `-h` and `--he`, whose usage
line names the program `kiln-metadata`. The 3MF corpus with the fallback:
57 of 57 equal.

## Checking it yourself

Everything below runs from the top of this tree. `tools/setup-oracle.sh`
fetches what the tree does not carry, each piece pinned by a git commit or
a sha256:

- Moonraker at commit b559b9a81 (https://github.com/Arksine/moonraker)
  with Kiln OS's Moonraker patches 0001-0011, fetched from
  [Kiln OS](https://github.com/djvalic/kiln-os) tag v1.2.0-rc2,
  `buildroot/package/moonraker/`, into `oracle/src`;
- the reference Python in `oracle/python`: CPython 3.14.5, zlib 1.3.2,
  libjpeg 9f and Pillow 12.0.0 (zlib and JPEG only) built from their
  source tarballs, plus tornado 6.5.5 and inotify_simple 2.0.1 for the
  patch test; the versions and hashes are Buildroot 2026.02.3's, which
  builds the Kiln OS image;
- the public test G-codes in `corpus/external.txt` (HelixScreen's test
  files and Klipper's `test/klippy/move.gcode`) into `oracle/dl/gcodes`.

Needs: git, curl, a C compiler and make, python3 (with its standard bz2
module), rustup (the toolchain in `rust-toolchain.toml`); for the MIPS
runs also qemu-user (`qemu-mipsel-static`, or set `QEMU_MIPSEL`) and a
Kiln OS Buildroot `output/host` (see Building). The CPython build takes a
few minutes; the whole run needs about 1.5 GB of disk. `tools/kmenv.py` lists the
environment variables that move the folders (`KILN_ORACLE_DIR`,
`KILN_CORPUS_DIR`, `KILN_ORACLE_PYTHON`, `KILN_SYSROOT`).

How this reference differs from the printer: it is a stock CPython built
for the host (x86-64 here) instead of the image's MIPS build under qemu,
without the `bz2`, `lzma`, `ssl` and `_hashlib` modules (the image has no
`bz2` or `lzma`, which decides how a bzip2 zip member fails; `hashlib`'s
md5 is then CPython's own, with the same results). zlib, libjpeg and
Pillow are the image's versions, so thumbnails come out with the same
bytes.

    JOBS=4 tools/setup-oracle.sh
    PY=oracle/python/bin/python3.14

    # the corpora
    $PY tools/gen_corpus.py                  # 215 cases in corpus/gen
    python3 tools/oracle_3mf.py gen --big    # 57 cases in corpus/gen3mf (needs bz2)

    # kiln-metadata for this machine, linked against the reference zlib
    # and libjpeg (target/x86-ref/release/kiln-metadata)
    tools/build-x86-ref.sh -j4
    cargo test --release -j4
    X=target/x86-ref/release/kiln-metadata

    # metadata.py
    $PY tools/oracle.py py-oracle corpus/out/py.json
    $PY tools/oracle.py $X corpus/out/x86.json
    $PY tools/compare.py corpus/out/py.json corpus/out/x86.json --quiet

    # kiln_3mf.py
    $PY tools/oracle_3mf.py run py-oracle corpus/out/3mf-py-oracle.json
    $PY tools/oracle_3mf.py run $X corpus/out/3mf-x86.json
    $PY tools/oracle_3mf.py compare corpus/out/3mf-py-oracle.json corpus/out/3mf-x86.json

    # the Moonraker patches 0012 and 0013
    $PY tools/test_patch.py $X
    $PY tools/test_patch_3mf.py $X

    # the AD5X build under qemu (KILN_HOST_DIR: a Kiln OS output/host)
    export KILN_HOST_DIR=/path/to/output/host
    tools/build-mips.sh "$KILN_HOST_DIR" -j4
    M=target/mipsel-kiln-linux-gnu/release/kiln-metadata
    $PY tools/oracle.py qemu:$M corpus/out/mips.json
    $PY tools/compare.py corpus/out/py.json corpus/out/mips.json --quiet
    $PY tools/oracle.py fallback:qemu:$M corpus/out/mips-fallback.json
    $PY tools/compare.py corpus/out/py.json corpus/out/mips-fallback.json --quiet
    $PY tools/oracle_3mf.py run qemu:$M corpus/out/3mf-mips.json
    $PY tools/oracle_3mf.py compare corpus/out/3mf-py-oracle.json corpus/out/3mf-mips.json
    $PY tools/oracle_3mf.py run fallback:qemu:$M corpus/out/3mf-mips-fallback.json
    $PY tools/oracle_3mf.py compare corpus/out/3mf-py-oracle.json corpus/out/3mf-mips-fallback.json

    # peak RSS and CPU per file
    cc -O2 -o tools/peakrss/peakrss tools/peakrss/peakrss.c
    $PY tools/bench.py

Expected results:

| Step | Last line |
|---|---|
| `setup-oracle.sh` | `.../python3.14: Python 3.14.5, Pillow 12.0.0, zlib 1.3.2, libjpeg 9f` |
| `cargo test` | all `test result: ok.` |
| metadata.py, x86-64 and MIPS | `summary: DEFER 11, EQUAL 204` |
| metadata.py, MIPS with the fallback | `summary: DIFF 2, EQUAL 213` (`cli-help`, `cli-help-long`: the program name in the usage line) |
| kiln_3mf.py, x86-64 and MIPS | `summary: DEFER 7, EQUAL 50` |
| kiln_3mf.py, MIPS with the fallback | `summary: EQUAL 57` |
| `test_patch.py`, `test_patch_3mf.py` | `ALL PASS` |
| `bench.py` | one line per implementation; the numbers depend on the machine |

`compare.py` exits 1 when a case is DIFF and prints what differs. With a
plain `cargo build --release` (the system's zlib and libjpeg) the x86-64
run can show PIXELS (the same pixels in other PNG bytes, e.g. with
zlib-ng) and DIFF for JPEG thumbnails (e.g. with libjpeg-turbo); that is
the libraries, not the port.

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
| `tools/` | `build-mips.sh`, `build-x86-ref.sh`; the checks: `setup-oracle.sh`, `gen_corpus.py`, `oracle.py`, `compare.py` (metadata.py), `oracle_3mf.py` (kiln_3mf.py), `test_patch.py`, `test_patch_3mf.py`, `bench.py` and `peakrss/`, `kmenv.py` (paths); the generators named above |
| `corpus/external.txt` | the public test G-codes: URL and sha256 |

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
