#!/bin/bash
# Cross-builds kiln-metadata for the AD5X (Ingenic X2600: MIPS32r5, FP64,
# NaN2008, glibc) as the klippy port's rust/build.sh does: our own target
# spec, std built with -Zbuild-std, the pinned nightly (rust-toolchain.toml).
#
# usage: tools/build-mips.sh HOST_DIR [CARGO_ARGS...]
#   HOST_DIR: Buildroot's output/host (mipsel-buildroot-linux-gnu-gcc and
#   the sysroot with zlib and libjpeg), e.g. ~/.cache/kiln-edge/host.
#   Output: target/mipsel-kiln-linux-gnu/release/kiln-metadata
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
host=$(cd "$1" && pwd)
shift
cd "$here"
PATH=$host/bin:$PATH \
	cargo build --release --locked -p kiln-metadata \
	-Zbuild-std=std,panic_abort -Zbuild-std-features= -Zjson-target-spec \
	--target "$here/targets/mipsel-kiln-linux-gnu.json" "$@"
