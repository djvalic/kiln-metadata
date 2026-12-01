#!/bin/bash
# Fetches and builds what the checks need and this tree does not carry.
# Every download is pinned (a git commit, or a URL with its sha256).
#
#   $KILN_ORACLE_DIR/src     Moonraker b559b9a81 with Kiln OS's Moonraker
#                            patches 0001-0011, as Kiln OS builds it
#   $KILN_ORACLE_DIR/python  the reference Python: CPython 3.14.5,
#                            zlib 1.3.2, libjpeg 9f, Pillow 12.0.0 (the
#                            versions in the Kiln OS image), plus tornado
#                            and inotify_simple for tools/test_patch.py
#   $KILN_ORACLE_DIR/dl      the downloads, and the public test G-codes
#                            listed in corpus/external.txt
#
# KILN_ORACLE_DIR defaults to oracle/ in this tree (in .gitignore).
# JOBS (default 4): parallel compile jobs.
#
# Needs: git, curl, sha256sum, patch, tar, xz, make, a C compiler, python3
# (any version, only to decode file names). Builds for the host
# (x86-64 or other): see README.md, "Checking it yourself", for how this
# reference differs from the printer image's own MIPS build.
#
# usage: tools/setup-oracle.sh [moonraker|python|gcodes|all]   (default all)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
O=${KILN_ORACLE_DIR:-$here/oracle}
JOBS=${JOBS:-4}
mkdir -p "$O/dl"
O=$(cd "$O" && pwd)
DL=$O/dl
P=$O/python

# --- pins --------------------------------------------------------------

MOONRAKER_GIT=https://github.com/Arksine/moonraker.git
MOONRAKER_COMMIT=b559b9a81161f958a43c2f527b6ad96f73310d5d
# Kiln OS's Moonraker patches: tag v1.2.0-rc2 (commit 3f5a0937e7df) of
# https://github.com/djvalic/kiln-os, buildroot/package/moonraker/
KILN_OS_RAW=https://raw.githubusercontent.com/djvalic/kiln-os/v1.2.0-rc2/buildroot/package/moonraker
KILN_PATCHES="
bbc7bbdf4683fbd5a82e86422c04b6eb2065944fb81ac90643e786061615c389  0001-source_info-fall-back-to-importlib.metadata.patch
2a9be99b0fcaebe431b82d7b902fe26d1e4a404094248397ea7b95fe15aba76b  0002-components-also-from-the-enabled-plugins.patch
775558f6e678476ed7ccab6527765edae1facb3387b5818b33eece85e9b2b8be  0003-file_manager-unpack-sliced-3mf-uploads.patch
b2d25e74d08d5bb8a3e6bec80dbc2d9a73860755c2658c9012eb5aa69a06fa23  0004-file_manager-say-why-an-upload-print-did-not-start.patch
2ba3788d411a33e19327896e536f3b15d25a56c9749df320794a150bc3e635b0  0005-database-write-ahead-log-synced-at-checkpoints.patch
aa7f16ea7706f2457e05c9a1292d53ea39ebba769abea9e6d786329842520abd  0006-machine-kiln-agent-provider.patch
e495301a7bea47fc5976fe2d197e095b198b7687e5e409eb96869289b8f120d5  0007-machine-busybox-linuxrc-is-not-a-container.patch
6706a1838de2e3ce3cbfb47292aecf4c199321cacc24f8e506a0c8ea7bd7350e  0008-file_manager-unlisted-folders-for-the-plugins-link.patch
97e2e380cdb5e469c07220a5ac04c4bd7cf8f58bfe648d14278e5c18d8ea0e3e  0009-dbus_manager-no-dbus_fast-import-without-a-system-bus.patch
c088464c4d66b8121af7224e6f3da237c73f52b8043fa659a2c427995cd26a81  0010-file_manager-report-unwritable-files-read-only.patch
7ce2be05e20fbcc34e8ce45a749217cf2c57a3ea7b6b1287b9b0bc765ec7d630  0011-file_manager-orcaslicer-time-estimate-from-its-own-line.patch
"

# sha256, URL (versions and hashes as in Buildroot 2026.02.3, which builds
# the Kiln OS image; pip packages from PyPI)
SOURCES="
7e32597b99e5d9a39abed35de4693fa169df3e5850d4c334337ffd6a19a36db6 https://www.python.org/ftp/python/3.14.5/Python-3.14.5.tar.xz
d7a0654783a4da529d1bb793b7ad9c3318020af77667bcae35f95d0e42a792f3 https://github.com/madler/zlib/releases/download/v1.3.2/zlib-1.3.2.tar.xz
04705c110cb2469caa79fb71fba3d7bf834914706e9641a4589485c1f832565b https://www.ijg.org/files/jpegsrc.v9f.tar.gz
87d4f8125c9988bfbed67af47dd7a953e2fc7b0cc1e7800ec6d2080d490bb353 https://files.pythonhosted.org/packages/5a/b0/cace85a1b0c9775a9f8f5d5423c8261c858760e2466c79b2dd184638b056/pillow-12.0.0.tar.gz
062d34222ad13e0cc312a4c02d73f059e86a4acbfbdea8f8f76b28c99f306922 https://files.pythonhosted.org/packages/a3/dc/17031897dae0efacfea57dfd3a82fdd2a2aeb58e0ff71b77b87e44edc772/setuptools-80.9.0-py3-none-any.whl
aa8f0aa6e0a94d3b64adfc38f560f33f15e589be2175e103c0a33c6bce55ee89 https://files.pythonhosted.org/packages/cd/8a/37362fc2b949d5f733a8b0f2ff51ba423914cabefe69f1d1b6aab710f5fe/pybind11-3.0.1-py3-none-any.whl
192b8f3ea91bd7f1f50c06955416ed76c6b72f96779b962f07f911b91e8d30e9 https://files.pythonhosted.org/packages/f8/f1/3173dfa4a18db4a9b03e5d55325559dab51ee653763bb8745a75af491286/tornado-6.5.5.tar.gz
e5da495f2064889f8e68b67f9358b0d102e03b783c2d42e5b8e132ab859a5d8a https://files.pythonhosted.org/packages/e3/86/8be1ac7e90f80b413e81f1e235148e8db771218886a2353392f02da01be3/inotify_simple-2.0.1-py3-none-any.whl
"

# --- helpers -----------------------------------------------------------

# fetch SHA256 URL [FILE]: downloads into $DL (once) and checks the sha256
fetch() {
	local sha=$1 url=$2 f=${3:-$DL/$(basename "$2")}
	if [ -f "$f" ] && echo "$sha  $f" | sha256sum -c --status; then
		return 0
	fi
	mkdir -p "$(dirname "$f")"
	echo "fetch $url"
	curl -fL --retry 3 -sS -o "$f.part" "$url"
	if ! echo "$sha  $f.part" | sha256sum -c --status; then
		echo "sha256 mismatch: $url" >&2
		rm -f "$f.part"
		exit 1
	fi
	mv "$f.part" "$f"
}

# --- Moonraker ---------------------------------------------------------

moonraker() {
	local repo=$DL/moonraker.git
	if ! git -C "$repo" cat-file -e "$MOONRAKER_COMMIT^{commit}" 2>/dev/null; then
		rm -rf "$repo"
		git init -q --bare "$repo"
		git -C "$repo" fetch -q --depth 1 "$MOONRAKER_GIT" "$MOONRAKER_COMMIT"
	fi
	mkdir -p "$DL/kiln-patches"
	echo "$KILN_PATCHES" | while read -r sha name; do
		[ -n "$name" ] || continue
		fetch "$sha" "$KILN_OS_RAW/$name" "$DL/kiln-patches/$name"
	done
	rm -rf "$O/src.new"
	mkdir "$O/src.new"
	git -C "$repo" archive "$MOONRAKER_COMMIT" | tar -x -C "$O/src.new"
	for p in "$DL"/kiln-patches/0*.patch; do
		patch -s -p1 -F0 -d "$O/src.new" < "$p"
	done
	rm -rf "$O/src"
	mv "$O/src.new" "$O/src"
	echo "$O/src: Moonraker ${MOONRAKER_COMMIT:0:9} + Kiln OS patches 0001-0011"
}

# --- the reference Python ----------------------------------------------

python() {
	echo "$SOURCES" | while read -r sha url; do
		[ -n "$url" ] || continue
		fetch "$sha" "$url"
	done
	local B=$O/build
	rm -rf "$B" "$P"
	mkdir -p "$B" "$P"
	export CPPFLAGS="-I$P/include" LDFLAGS="-L$P/lib -Wl,-rpath,$P/lib"
	export PKG_CONFIG_PATH="$P/lib/pkgconfig"

	echo "build zlib 1.3.2"
	tar -xf "$DL/zlib-1.3.2.tar.xz" -C "$B"
	(cd "$B/zlib-1.3.2" && ./configure --prefix="$P" >/dev/null &&
		make -j"$JOBS" >/dev/null && make install >/dev/null)

	echo "build libjpeg 9f"
	tar -xf "$DL/jpegsrc.v9f.tar.gz" -C "$B"
	(cd "$B/jpeg-9f" && ./configure --prefix="$P" --enable-shared --disable-static >/dev/null &&
		make -j"$JOBS" >/dev/null && make install >/dev/null)

	echo "build CPython 3.14.5 (a few minutes)"
	tar -xf "$DL/Python-3.14.5.tar.xz" -C "$B"
	# no bz2 or lzma module: the Kiln OS image has neither, and zipfile's
	# answer to a bzip2 member depends on it. No ssl or _hashlib: nothing
	# here needs them (hashlib's md5 is then CPython's own, with the same
	# results), and the build does not depend on the host's OpenSSL.
	(cd "$B/Python-3.14.5" &&
		py_cv_module__bz2=n/a py_cv_module__lzma=n/a \
		py_cv_module__ssl=n/a py_cv_module__hashlib=n/a \
			./configure --prefix="$P" --with-ensurepip=install >"$B/python-configure.log" 2>&1 &&
		make -j"$JOBS" >"$B/python-make.log" 2>&1 &&
		make install >"$B/python-install.log" 2>&1) || {
		echo "CPython build failed, see $B/python-*.log" >&2
		exit 1
	}
	local py=$P/bin/python3.14
	"$py" -c 'import zlib, sys; assert zlib.ZLIB_RUNTIME_VERSION == "1.3.2", zlib.ZLIB_RUNTIME_VERSION'

	echo "build Pillow 12.0.0 (zlib and libjpeg only, as in the Kiln OS image)"
	"$py" -m pip install -q --no-index --use-deprecated=legacy-certs --find-links "$DL" setuptools==80.9.0 pybind11==3.0.1
	MAX_CONCURRENCY=$JOBS ZLIB_ROOT=$P JPEG_ROOT=$P "$py" -m pip install -q --no-index --use-deprecated=legacy-certs --no-build-isolation --find-links "$DL" \
		-C platform-guessing=disable -C jpeg=enable -C zlib=enable \
		-C imagequant=disable -C raqm=disable -C freetype=disable -C lcms=disable \
		-C avif=disable -C xcb=disable -C jpeg2000=disable -C tiff=disable -C webp=disable \
		"$DL/pillow-12.0.0.tar.gz"
	"$py" -m pip install -q --no-index --use-deprecated=legacy-certs --no-build-isolation --find-links "$DL" \
		tornado==6.5.5 inotify_simple==2.0.1
	test -e "$P/lib/libjpeg.so.9.6.0"  # 9f
	"$py" - <<-'EOF'
		import sys, zlib
		from PIL import Image, features
		assert Image.__version__ == "12.0.0", Image.__version__
		assert features.version("jpg") == "9.0", features.version("jpg")  # libjpeg 9's JPEG_LIB_VERSION
		assert features.version("zlib") == "1.3.2", features.version("zlib")
		for m in ("bz2", "lzma"):
		    try:
		        __import__(m)
		        sys.exit(m + " should be missing")
		    except ImportError:
		        pass
		print("%s: Python %s, Pillow %s, zlib %s, libjpeg 9f" % (
		    sys.executable, sys.version.split()[0], Image.__version__,
		    features.version("zlib")))
	EOF
	rm -rf "$B"
}

# --- public test G-codes -----------------------------------------------

gcodes() {
	mkdir -p "$DL/gcodes"
	grep -v '^#' "$here/corpus/external.txt" | while read -r sha name url; do
		[ -n "$url" ] || continue
		local f
		f=$(python3 -c 'import os, sys, urllib.parse; print(urllib.parse.unquote(os.path.basename(sys.argv[1])))' "$url")
		fetch "$sha" "$url" "$DL/gcodes/$f"
	done
	echo "$DL/gcodes: $(ls "$DL/gcodes" | wc -l) files"
}

case ${1:-all} in
moonraker) moonraker ;;
python) python ;;
gcodes) gcodes ;;
all) moonraker; gcodes; python ;;
*) sed -n '2,24p' "$0"; exit 2 ;;
esac
