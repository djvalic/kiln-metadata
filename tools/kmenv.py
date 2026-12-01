"""Paths and commands shared by the check tools. Every one can be set by
an environment variable; the defaults are inside this tree.

KILN_ORACLE_DIR     what tools/setup-oracle.sh makes (default: oracle/)
                    src/     Moonraker b559b9a81 + Kiln OS patches 0001-0011
                    python/  the reference CPython 3.14.5 + Pillow 12.0.0
                    dl/      downloads, dl/gcodes the public test G-codes
KILN_ORACLE_PYTHON  the reference Python (default:
                    $KILN_ORACLE_DIR/python/bin/python3.14); any command
                    that runs a Python 3.14 with Pillow 12.0.0 works
KILN_CORPUS_DIR     corpus folders gen/, gen3mf/, out/ (default: corpus/)
KILN_SYSROOT        MIPS sysroot for qemu (glibc, libz.so.1,
                    libjpeg.so.9); default
                    $KILN_HOST_DIR/mipsel-buildroot-linux-gnu/sysroot
                    when KILN_HOST_DIR (the build-mips.sh HOST_DIR) is set
QEMU_MIPSEL         the qemu user-mode binary (default: qemu-mipsel-static)
"""
import os
import sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ORACLE = os.path.abspath(os.environ.get("KILN_ORACLE_DIR") or os.path.join(HERE, "oracle"))
CORPUS = os.path.abspath(os.environ.get("KILN_CORPUS_DIR") or os.path.join(HERE, "corpus"))
GEN = os.path.join(CORPUS, "gen")
GEN3MF = os.path.join(CORPUS, "gen3mf")
OUT = os.path.join(CORPUS, "out")
SRC = os.path.join(ORACLE, "src")
FM = os.path.join(SRC, "moonraker", "components", "file_manager")
MD = os.path.join(FM, "metadata.py")
PYTHON = os.environ.get("KILN_ORACLE_PYTHON") or os.path.join(ORACLE, "python", "bin", "python3.14")
GCODES = os.path.join(ORACLE, "dl", "gcodes")
QEMU = os.environ.get("QEMU_MIPSEL") or "qemu-mipsel-static"


def sysroot():
    s = os.environ.get("KILN_SYSROOT")
    if not s and os.environ.get("KILN_HOST_DIR"):
        s = os.path.join(os.environ["KILN_HOST_DIR"], "mipsel-buildroot-linux-gnu", "sysroot")
    if not s or not os.path.isdir(s):
        sys.exit("qemu runs need the MIPS sysroot: set KILN_SYSROOT or KILN_HOST_DIR (README.md)")
    return os.path.abspath(s)


def qemu(path):
    """the command that runs a MIPS binary under qemu-user (P5600: MIPS32r5
    with FP64 and NaN2008, as the printer's XBurst2)"""
    return [QEMU, "-cpu", "P5600", "-L", sysroot(), os.path.abspath(path)]


def need(path, what):
    if not os.path.exists(path):
        sys.exit("missing %s: %s (run tools/setup-oracle.sh, README.md)" % (what, path))
    return path
