#!/usr/bin/env python3
"""Tests moonraker-patch/0013 (kiln_3mf.py: kiln-metadata first, its own
code after any non-zero exit).

A copy of $KILN_ORACLE_DIR/src (Moonraker b559b9a81 with Kiln OS's
patches 0001-0011, tools/setup-oracle.sh) gets this tree's 0012-0013 in a
temporary folder; the patched kiln_3mf.py (standard library only) is
loaded with the Python running this script and KILN_METADATA set to:

1. the kiln-metadata under test: every case of corpus/gen3mf gives the
   same results and files as unpatched kiln_3mf.py run by the same
   Python (EXPECTED_JSON, default corpus/out/3mf-py-oracle.json from
   tools/oracle_3mf.py run py-oracle; run this script with the Python
   that made it, the reference Python for that file);
2. a missing path: the same (the Python code alone);
3. a program that exits 3: the same (the fallback);
4. a program that answers with an error JSON: that ThreeMFError is raised
   (reason and status kept), the Python code does not run;
5. a program that hangs: plan() falls back after its timeout (shortened).

usage: tools/test_patch_3mf.py KILN_METADATA_BINARY [EXPECTED_JSON]
"""
import hashlib
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile

from kmenv import CORPUS, HERE, OUT, SRC, need
from kmenv import GEN3MF as GEN

EXPECT = os.path.join(OUT, "3mf-py-oracle.json")
fails = []


def check(name, cond, detail=""):
    print("%-70s %s" % (name, "PASS" if cond else "FAIL " + str(detail)[:600]))
    if not cond:
        fails.append(name)


def load(src):
    p = os.path.join(src, "moonraker", "components", "file_manager", "kiln_3mf.py")
    spec = importlib.util.spec_from_file_location("kiln_3mf_patched", p)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


def run_corpus(k, tmp):
    import logging
    res = {}
    for n in sorted(os.listdir(GEN)):
        work = os.path.join(tmp, "w-" + n)
        os.makedirs(work)
        up = os.path.join(work, "upload.3mf")
        shutil.copy2(os.path.join(GEN, n, "upload.3mf"), up)
        calls = []
        for op in json.load(open(os.path.join(GEN, n, "ops.json"))):
            warnings = []

            class H(logging.Handler):
                def emit(self, r):
                    if r.levelno >= logging.WARNING:
                        warnings.append(r.getMessage())
            h = H()
            logging.getLogger().addHandler(h)
            try:
                if op["op"] == "plan":
                    plates, single = k.plan(up, op["name"], op.get("plate"), op.get("free"))
                    out = {"plates": [[p, nm] for p, nm in plates], "single": single}
                else:
                    k.extract(up, op["plate"], os.path.join(work, op["dest"]))
                    out = {"done": True}
                    if warnings:
                        out["warning"] = warnings[0]
            except k.ThreeMFError as e:
                out = {"error": str(e), "reason": e.reason, "status": e.status}
            except Exception as e:
                out = {"exception": type(e).__name__}
            finally:
                logging.getLogger().removeHandler(h)
            calls.append(json.loads(json.dumps(out).replace(work, "{work}")))
        files = {f: hashlib.sha256(open(os.path.join(work, f), "rb").read()).hexdigest()
                 for f in sorted(os.listdir(work)) if os.path.isfile(os.path.join(work, f))}
        res[n] = (calls, files)
        shutil.rmtree(work)
    return res


def expected():
    E = json.load(open(EXPECT))["cases"]
    out = {}
    for n, c in E.items():
        calls = [json.loads(x["out"]) if x["rc"] == 0 else {"exception": "Exception"} for x in c["calls"]]
        out[n] = (calls, {f: v["sha256"] for f, v in c["files"].items()})
    return out


def same(got, want):
    bad = []
    for n in want:
        gc, gf = got[n]
        wc, wf = want[n]
        gc = [{"exception": "Exception"} if "exception" in x else x for x in gc]
        if gc != wc or gf != wf:
            bad.append(n)
    return bad


def main():
    global EXPECT
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    binary = os.path.abspath(sys.argv[1])
    if len(sys.argv) == 3:
        EXPECT = sys.argv[2]
    need(os.path.join(SRC, "moonraker"), "Moonraker source")
    need(EXPECT, "expected results (tools/oracle_3mf.py run py-oracle)")
    tmp = tempfile.mkdtemp(prefix="kmd-p3-", dir=CORPUS)
    try:
        src = os.path.join(tmp, "src")
        shutil.copytree(os.path.join(SRC, "moonraker"), os.path.join(src, "moonraker"),
                        ignore=shutil.ignore_patterns("__pycache__"))
        md = os.path.join(HERE, "moonraker-patch")
        patches = sorted(os.path.join(md, p) for p in os.listdir(md) if p.endswith(".patch"))
        for p in patches:
            subprocess.run(["patch", "-s", "-p1", "-F0", "-d", src, "-i", p], check=True)
        k = load(src)
        want = expected()
        calls = []
        real_run = subprocess.run

        def counting_run(argv, *a, **kw):
            if argv and argv[0] == k.KILN_METADATA:
                calls.append(argv[2])
            return real_run(argv, *a, **kw)
        k.subprocess.run = counting_run

        pyruns = []
        rp, re_ = k._plan, k._extract
        k._plan = lambda *a: (pyruns.append("plan"), rp(*a))[1]
        k._extract = lambda *a: (pyruns.append("extract"), re_(*a))[1]
        k.KILN_METADATA = binary
        bad = same(run_corpus(k, tmp), want)
        check("1 the Python code ran only for the 7 calls kiln-metadata leaves to it",
              len(pyruns) == 7, pyruns)
        check(f"1 with kiln-metadata: {len(want)} cases as kiln_3mf.py alone", not bad, bad)
        check("1 kiln-metadata was called", len(calls) > 50, len(calls))
        k.KILN_METADATA = "/nonexistent/kiln-metadata"
        bad = same(run_corpus(k, tmp), want)
        check("2 without the binary: the same", not bad, bad)
        f3 = os.path.join(tmp, "defer.sh")
        open(f3, "w").write("#!/bin/sh\necho 'left to kiln_3mf.py' >&2\nexit 3\n")
        os.chmod(f3, 0o755)
        k.KILN_METADATA = f3
        bad = same(run_corpus(k, tmp), want)
        check("3 a binary that always exits 3: the same", not bad, bad)
        fe = os.path.join(tmp, "err.sh")
        open(fe, "w").write('#!/bin/sh\necho \'{"error": "x: from rust", "reason": "no_space", "status": 507}\'\n')
        os.chmod(fe, 0o755)
        k.KILN_METADATA = fe
        up = os.path.join(GEN, "single", "upload.3mf")
        try:
            k.plan(up, "x.gcode.3mf")
            check("4 an error answer raises ThreeMFError", False, "no exception")
        except k.ThreeMFError as e:
            check("4 an error answer raises ThreeMFError (reason, status kept)",
                  (str(e), e.reason, e.status) == ("x: from rust", "no_space", 507), (str(e), e.reason, e.status))
        fh = os.path.join(tmp, "hang.sh")
        open(fh, "w").write("#!/bin/sh\nsleep 30\n")
        os.chmod(fh, 0o755)
        k.KILN_METADATA = fh
        real = k._kiln_metadata
        k._kiln_metadata = lambda args, timeout: real(args, 1.0)
        plates, single = k.plan(up, "x.gcode.3mf")
        check("5 a hanging binary: plan() falls back after the timeout",
              (plates, single) == ([(1, "x.gcode")], True), (plates, single))
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("\n%s" % ("ALL PASS" if not fails else "%d FAILED" % len(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
