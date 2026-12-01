#!/usr/bin/env python3
"""Tests moonraker-patch/0012 (kiln-metadata first, metadata.py after an
error) in Moonraker's own MetadataStorage._run_extract_metadata.

A copy of $KILN_ORACLE_DIR/src (Moonraker b559b9a81 with Kiln OS's
patches 0001-0011, tools/setup-oracle.sh) gets moonraker-patch/0012 in a
temporary folder, and file_manager.py is imported there with the
reference Python ($KILN_ORACLE_PYTHON: tornado, inotify_simple and Pillow
are installed in it). The server and the shell_command component are small
stand-ins: build_shell_command runs the command with asyncio and feeds
stdout lines to the callback as Moonraker's does; every command is
recorded. KILN_METADATA points at the binary under test (a build for
this machine, e.g. target/release/kiln-metadata). The cases use files
from corpus/gen (tools/gen_corpus.py).

Cases:
1. a normal file: kiln-metadata only, its metadata stored;
2. a case kiln-metadata leaves to metadata.py (exit 3): both run, the
   stored metadata is metadata.py's;
3. a UFP whose thumbnail kiln-metadata leaves to metadata.py after it
   unpacked the UFP: metadata.py runs without ufp_path on the unpacked
   G-code;
4. no binary: metadata.py only;
5. a binary that hangs: the timeout, then metadata.py;
6. a binary that prints half a result and fails: the result is cleared.

usage: tools/test_patch.py KILN_METADATA_BINARY   (any python3 runs it)
"""
import os
import shutil
import subprocess
import sys
import tempfile

from kmenv import CORPUS, GEN, HERE, PYTHON, SRC, need

INNER = r'''
import asyncio, json, logging, os, sys, types
sys.path.insert(0, SRC)
logging.basicConfig(level=logging.INFO, stream=sys.stderr, format="LOG %(message)s")
from moonraker.components.file_manager import file_manager as fm

class Loop:
    async def run_in_thread(self, f, *a):
        return f(*a)

class SCmd:
    def __init__(self, cmd, cb):
        self.cmd, self.cb, self.rc = cmd, cb, None
    async def run(self, timeout=2.0):
        CALLS.append(self.cmd.split()[0])
        p = await asyncio.create_subprocess_shell(
            self.cmd, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        async def pump():
            pending = b""
            while True:
                d = await p.stdout.read(7)
                if not d:
                    break
                lines = (pending + d).split(b"\n")
                pending = lines.pop()
                for l in lines:
                    if l:
                        self.cb(l)
            if pending:
                self.cb(pending)
        try:
            await asyncio.wait_for(asyncio.gather(pump(), p.wait()), timeout)
        except asyncio.TimeoutError:
            p.kill()
            await p.wait()
            self.rc = p.returncode
            return False
        self.rc = p.returncode
        return self.rc == 0
    def get_return_code(self):
        return self.rc

class SC:
    def build_shell_command(self, cmd, callback=None, log_stderr=False):
        return SCmd(cmd, callback)

class Server:
    error = RuntimeError
    def get_event_loop(self):
        return Loop()
    def lookup_component(self, name):
        return SC()

def run(gdir, fname, ufp, kiln, timeout=20.0):
    global CALLS
    CALLS = []
    fm.KILN_METADATA = kiln
    ms = object.__new__(fm.MetadataStorage)
    ms.server = Server()
    ms.gc_path = gdir
    ms.enable_object_proc = False
    ms.default_metadata_parser_timeout = timeout
    ms.processors = {}
    ms.metadata = {}
    ms.mddb = {}
    err = None
    try:
        asyncio.run(ms._run_extract_metadata(fname, ufp))
    except Exception as e:
        err = repr(e)
    md = ms.metadata.get(fname)
    if md:
        md = dict(md)
        md.pop("uuid", None)
        md.pop("modified", None)
    return {"calls": [os.path.basename(c) for c in CALLS], "metadata": md, "error": err}

print(json.dumps(run(*json.loads(sys.argv[1]))))
'''


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    binary = os.path.abspath(sys.argv[1])
    need(os.path.join(SRC, "moonraker"), "Moonraker source")
    need(PYTHON, "reference Python")
    need(os.path.join(GEN, "prusa-full"), "corpus (tools/gen_corpus.py)")
    tmp = tempfile.mkdtemp(prefix="kmd-patch-", dir=CORPUS)
    fails = []
    try:
        src = os.path.join(tmp, "src")
        shutil.copytree(os.path.join(SRC, "moonraker"), os.path.join(src, "moonraker"),
                        ignore=shutil.ignore_patterns("__pycache__"))
        patch = os.path.join(HERE, "moonraker-patch", "0012-file_manager-kiln-metadata-first.patch")
        subprocess.run(["patch", "-s", "-p1", "-F0", "-d", src, "-i", patch], check=True)
        inner = os.path.join(tmp, "inner.py")
        with open(inner, "w") as f:
            f.write("SRC = %r\n" % src + INNER)
        py = PYTHON
        import json

        def call(name, files, fname, ufp=None, kiln=binary, timeout=20.0):
            g = os.path.join(tmp, name)
            os.makedirs(g)
            for rel, data in files.items():
                shutil.copy2(data, os.path.join(g, rel)) if isinstance(data, str) and os.path.isfile(data) \
                    else open(os.path.join(g, rel), "wb").write(data)
            arg = json.dumps([g, fname, os.path.join(g, ufp) if ufp else None, kiln, timeout])
            r = subprocess.run([py, inner, arg], capture_output=True, text=True)
            if r.returncode:
                return {"error": r.stderr[-2000:]}, g
            return json.loads(r.stdout.strip().split("\n")[-1]), g

        def check(name, cond, detail=""):
            print("%-66s %s" % (name, "PASS" if cond else "FAIL " + str(detail)[:400]))
            if not cond:
                fails.append(name)

        gen = GEN
        prusa = os.path.join(gen, "prusa-full", "part.gcode")
        inter = os.path.join(gen, "thumb-interlaced", "t.gcode")
        r, _ = call("normal", {"part.gcode": prusa}, "part.gcode")
        check("1 normal file: only kiln-metadata", r["calls"] == ["kiln-metadata"], r)
        check("1 normal file: metadata stored", r.get("metadata") and r["metadata"]["slicer"] == "PrusaSlicer", r)
        r2, _ = call("python-only", {"part.gcode": prusa}, "part.gcode", kiln="/nonexistent/kiln-metadata")
        check("4 no binary: metadata.py only", len(r2["calls"]) == 1 and "python" in r2["calls"][0], r2)
        check("1/4 the same metadata both ways", r.get("metadata") == r2.get("metadata"), (r, r2))
        r, _ = call("defer", {"t.gcode": inter}, "t.gcode")
        check("2 deferred case: kiln-metadata then metadata.py",
              len(r["calls"]) == 2 and r["calls"][0] == "kiln-metadata" and "python" in r["calls"][1], r)
        rp, _ = call("defer-py", {"t.gcode": inter}, "t.gcode", kiln="/nonexistent")
        check("2 deferred case: metadata.py's metadata", r.get("metadata") == rp.get("metadata") and r.get("metadata"), (r, rp))
        # a UFP with an interlaced thumbnail: kiln-metadata unpacks it, then
        # defers in Cura's thumbnail
        import zipfile
        with open(os.path.join(gen, "cura", "c.gcode"), "rb") as f:
            cura = f.read()
        with open(inter, "rb") as f:
            t = f.read()
        import base64
        import re
        m = re.search(rb"; thumbnail begin \d+x\d+ \d+\r?\n(.*?); thumbnail end", t, re.S)
        png = base64.b64decode(b"".join(l[2:] for l in m.group(1).split(b"\n") if l))
        ufpfile = os.path.join(tmp, "x.ufp")
        with zipfile.ZipFile(ufpfile, "w") as z:
            z.writestr("/3D/model.gcode", cura)
            z.writestr("/Metadata/thumbnail.png", png)
        r, g = call("ufp", {"u.ufp": ufpfile}, "u.gcode", ufp="u.ufp")
        check("3 UFP deferred after unpacking: both ran", len(r["calls"]) == 2, r)
        check("3 UFP: metadata.py read the unpacked G-code", r.get("metadata") and r["metadata"]["slicer"] == "Cura", r)
        check("3 UFP: the UFP is gone, the G-code is there",
              not os.path.exists(os.path.join(g, "u.ufp")) and os.path.isfile(os.path.join(g, "u.gcode")), os.listdir(g))
        rp, _ = call("ufp-py", {"u.ufp": ufpfile}, "u.gcode", ufp="u.ufp", kiln="/nonexistent")
        check("3 UFP: the same metadata as metadata.py alone", r.get("metadata") == rp.get("metadata"), (r, rp))
        hang = os.path.join(tmp, "hang.sh")
        with open(hang, "w") as f:
            f.write("#!/bin/sh\nsleep 30\n")
        os.chmod(hang, 0o755)
        r, _ = call("hang", {"part.gcode": prusa}, "part.gcode", kiln=hang, timeout=3.0)
        check("5 hanging binary: timeout, then metadata.py", len(r["calls"]) == 2 and r.get("metadata"), r)
        half = os.path.join(tmp, "half.sh")
        with open(half, "w") as f:
            f.write("#!/bin/sh\nprintf '{\"file\": \"part.gcode\", \"metadata\": {\"slicer\": \"x\"'\nexit 1\n")
        os.chmod(half, 0o755)
        r, _ = call("half", {"part.gcode": prusa}, "part.gcode", kiln=half)
        check("6 half a result then an error: cleared, metadata.py's stored",
              len(r["calls"]) == 2 and r.get("metadata") and r["metadata"]["slicer"] == "PrusaSlicer", r)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("\n%s" % ("ALL PASS" if not fails else "%d FAILED" % len(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
