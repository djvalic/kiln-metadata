#!/bin/bash
# Builds kiln-metadata for this machine against the reference zlib 1.3.2
# and libjpeg 9f that tools/setup-oracle.sh built (the versions Pillow
# uses on the printer), so its PNG and JPEG output can be compared byte
# for byte with the reference Python. A plain `cargo build --release`
# links the system's zlib and libjpeg instead (README.md).
#
# usage: tools/build-x86-ref.sh [CARGO_ARGS...]
#   Output: target/x86-ref/release/kiln-metadata (rpath to the reference
#   libraries in $KILN_ORACLE_DIR/python/lib)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
P=${KILN_ORACLE_DIR:-$here/oracle}/python
P=$(cd "$P" && pwd)
test -e "$P/include/jpeglib.h" || { echo "run tools/setup-oracle.sh first" >&2; exit 1; }
cd "$here"
C_INCLUDE_PATH=$P/include \
	RUSTFLAGS="-L native=$P/lib -C link-arg=-Wl,-rpath,$P/lib" \
	CARGO_TARGET_DIR=$here/target/x86-ref \
	cargo build --release --locked -p kiln-metadata "$@"
