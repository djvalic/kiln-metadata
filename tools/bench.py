#!/usr/bin/env python3
"""Peak RSS and CPU time per file for each implementation, measured with
tools/peakrss/peakrss (a small fork/exec/wait4 helper; build it with
cc -O2 -o tools/peakrss/peakrss tools/peakrss/peakrss.c).

Cases: the real slicer files (ext-helix-*, without the -objects copies)
and a few thumbnail cases from corpus/gen, each run REPEAT times in a
fresh copy; the median is reported. The start-up baseline is the
interpreter running "pass", or the binary with -h (start, print, exit);
under qemu it includes qemu itself.

Implementations (each skipped with a note when it is not there):
metadata.py with the Python running this script (it needs Pillow),
kiln-metadata for this machine (target/x86-ref or target/release),
metadata.py with the reference Python (tools/setup-oracle.sh) when that
is not the one running this script, and the MIPS build under qemu (needs
KILN_SYSROOT or KILN_HOST_DIR, tools/kmenv.py). Results go to
corpus/out/bench.json.

usage: tools/bench.py [REPEAT]
"""
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile

import platform  # noqa: E402

from kmenv import CORPUS, GEN, HERE, MD, OUT, PYTHON, need, qemu  # noqa: E402

RSS = os.path.join(HERE, "tools", "peakrss", "peakrss")
# tools/build-x86-ref.sh's build if there is one, else cargo build --release
X86 = next((p for p in (os.path.join(HERE, "target", "x86-ref", "release", "kiln-metadata"),
                        os.path.join(HERE, "target", "release", "kiln-metadata")) if os.path.isfile(p)),
           os.path.join(HERE, "target", "release", "kiln-metadata"))
MIPS = os.path.join(HERE, "target", "mipsel-kiln-linux-gnu", "release", "kiln-metadata")


def impls():
    def pyname(py):
        try:
            v = subprocess.run([py, "-c", "import sys, PIL; print(sys.version.split()[0], PIL.__version__)"],
                               capture_output=True, text=True, check=True).stdout.split()
            return "Python %s + Pillow %s" % tuple(v)
        except (OSError, subprocess.CalledProcessError, TypeError):
            return None
    arch = platform.machine()
    out = {}
    n = pyname(sys.executable)
    if n:
        out["metadata.py, %s, %s" % (n, arch)] = [sys.executable, MD]
    else:
        print("skipped: %s has no Pillow" % sys.executable)
    if os.path.isfile(X86):
        out["kiln-metadata, %s" % arch] = [X86]
    else:
        print("skipped: no %s (tools/build-x86-ref.sh or cargo build --release)" % X86)
    n = pyname(PYTHON)
    if n and os.path.realpath(PYTHON) != os.path.realpath(sys.executable):
        out["metadata.py, reference %s, %s" % (n, arch)] = [PYTHON, MD]
    if os.path.isfile(MIPS) and (os.environ.get("KILN_SYSROOT") or os.environ.get("KILN_HOST_DIR")):
        out["kiln-metadata MIPS (qemu)"] = qemu(MIPS)
    else:
        print("skipped: kiln-metadata MIPS under qemu (no build, or KILN_SYSROOT not set)")
    return out


def measure(cmd, case):
    src = os.path.join(GEN, case)
    meta = json.load(open(os.path.join(src, "case.json")))
    with tempfile.TemporaryDirectory(dir=CORPUS) as w:
        g = os.path.join(w, "g")
        shutil.copytree(src, g, ignore=shutil.ignore_patterns("case.json"))
        cfg = os.path.join(w, "c.json")
        json.dump({"filename": meta["file"], "gcode_dir": g, "check_objects": False,
                   "ufp_path": None, "processors": []}, open(cfg, "w"))
        out = subprocess.run([RSS] + cmd + ["-c", cfg], capture_output=True, text=True).stdout.split()
        return int(out[0]), float(out[1]), int(out[2])


def main():
    rep = int(sys.argv[1]) if len(sys.argv) > 1 else 3
    need(RSS, "peakrss (cc -O2 -o tools/peakrss/peakrss tools/peakrss/peakrss.c)")
    need(MD, "metadata.py")
    cases = sorted(c for c in os.listdir(GEN) if c.startswith("ext-helix") and not c.endswith("-objects"))
    cases += ["thumb-rgba", "thumb-jpg", "thumb-qoi-rgba", "prusa-full", "size-5mib"]
    res = {}
    for name, cmd in impls().items():
        rows = []
        for c in cases:
            m = [measure(cmd, c) for _ in range(rep)]
            rows.append((c, statistics.median(x[0] for x in m), statistics.median(x[1] for x in m), m[0][2]))
        # start-up alone: the interpreter with "pass", or the binary with -h
        bcmd = [cmd[0], "-c", "pass"] if cmd[-1] == MD else cmd + ["-h"]
        base = int(subprocess.run([RSS] + bcmd, capture_output=True, text=True).stdout.split()[0])
        res[name] = {"rows": rows, "base": base}
        rss = [r[1] for r in rows]
        cpu = [r[2] for r in rows]
        print(f"{name}: RSS median {statistics.median(rss)/1024:.1f} MiB max {max(rss)/1024:.1f} MiB"
              + (f" (start-up baseline {base/1024:.1f} MiB)" if base else "")
              + f"; CPU median {statistics.median(cpu)*1000:.0f} ms max {max(cpu)*1000:.0f} ms"
              + f"; exit codes {sorted(set(r[3] for r in rows))}")
    os.makedirs(OUT, exist_ok=True)
    json.dump(res, open(os.path.join(OUT, "bench.json"), "w"), indent=1)


if __name__ == "__main__":
    main()
