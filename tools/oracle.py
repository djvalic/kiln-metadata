#!/usr/bin/env python3
"""Runs one metadata extractor over the corpus and records what it did.

Each case is a folder in corpus/gen/ (tools/gen_corpus.py makes them):
the input files and case.json ({"file": NAME, "check_objects": bool,
"ufp": NAME or null, "argv": [...] or null}). For each case the runner
copies the folder (shutil.copy2: the same mtimes) to a fresh work folder,
writes the config as Moonraker does (file_manager.py
_run_extract_metadata: filename, gcode_dir, check_objects, ufp_path,
processors) and runs IMPL -c CONFIG, or IMPL ARGV for a command line
case. It records stdout, stderr, the exit code, the time and the peak RSS
(os.wait4), the work folder's files afterwards (sha256 and, for PNGs the
run wrote, the decoded pixels' hash and data via Pillow) and the mtime of
the G-code file (the "modified" value).

IMPL: py-oracle (metadata.py with the reference Python and Pillow,
$KILN_ORACLE_PYTHON, tools/setup-oracle.sh), py-host (metadata.py with
the Python running this script), a path to kiln-metadata, or "qemu:PATH"
(a MIPS build under qemu-mipsel, tools/kmenv.py). "fallback:IMPL" runs
metadata.py with the reference Python after any non-zero exit of IMPL, as
Moonraker patch 0012 does.

Paths: tools/kmenv.py (KILN_ORACLE_DIR, KILN_CORPUS_DIR, KILN_SYSROOT).

usage: tools/oracle.py IMPL OUTFILE [CASE...]
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time

from kmenv import CORPUS, GEN, MD, PYTHON, need, qemu


def command(impl):
    if impl == "py-oracle":
        return [PYTHON, need(MD, "metadata.py")]
    if impl == "py-host":
        return [sys.executable, need(MD, "metadata.py")]
    if impl.startswith("fallback:"):
        return ["fallback"] + command(impl[9:])
    if impl.startswith("qemu:"):
        return qemu(impl[5:])
    return [os.path.abspath(impl)]


def png_pixels(path):
    try:
        from PIL import Image
        with Image.open(path) as im:
            im.load()
            data = im.tobytes()
            pal = im.getpalette() if im.mode == "P" else None
            return {"mode": im.mode, "size": list(im.size),
                    "pixels": data.hex(), "palette": pal,
                    "info": sorted(k for k in im.info)}
    except Exception as e:
        return {"error": repr(e)}


def snapshot(root, before):
    files = {}
    for dp, dn, fn in os.walk(root):
        for f in fn:
            p = os.path.join(dp, f)
            rel = os.path.relpath(p, root)
            with open(p, "rb") as fh:
                data = fh.read()
            ent = {"sha256": hashlib.sha256(data).hexdigest(),
                   "size": len(data)}
            if rel.endswith(".png") and before.get(rel) != ent["sha256"]:
                ent["png"] = png_pixels(p)
            files[rel] = ent
    return files


def run_case(cmd, name):
    src = os.path.join(GEN, name)
    with open(os.path.join(src, "case.json")) as f:
        case = json.load(f)
    work = tempfile.mkdtemp(prefix="kmd-", dir=CORPUS)
    try:
        gdir = os.path.join(work, "gcodes")
        shutil.copytree(src, gdir, copy_function=shutil.copy2,
                        ignore=shutil.ignore_patterns("case.json"))
        before = {}
        for dp, dn, fn in os.walk(gdir):
            for f in fn:
                p = os.path.join(dp, f)
                with open(p, "rb") as fh:
                    before[os.path.relpath(p, gdir)] = hashlib.sha256(
                        fh.read()).hexdigest()
        if case.get("argv") is not None:
            args = [a.replace("{gcodes}", gdir) for a in case["argv"]]
        else:
            cfg = {
                "filename": case["file"],
                "gcode_dir": gdir,
                "check_objects": case.get("check_objects", False),
                "ufp_path": (os.path.join(gdir, case["ufp"])
                             if case.get("ufp") else None),
                "processors": [],
            }
            cfgpath = os.path.join(work, "metacfg.json")
            with open(cfgpath, "w") as f:
                json.dump(cfg, f)
            args = ["-c", cfgpath]
        env = dict(os.environ, LC_ALL="C.UTF-8", COLUMNS="80")
        fallback = None
        if cmd and cmd[0] == "fallback":
            # the integration: kiln-metadata, then metadata.py on any
            # non-zero exit (without the UFP if it is gone already)
            fallback = command("py-oracle")
            cmd = cmd[1:]
        if not fallback and cmd[-1] != MD:
            # kiln-metadata as "metadata.py": argparse's usage text uses
            # the program name, so the texts compare as they are
            link = os.path.join(work, "metadata.py")
            os.symlink(cmd[-1], link)
            cmd = cmd[:-1] + [link]
        t0 = time.monotonic()
        p = subprocess.Popen(cmd + args, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, env=env, cwd=work)
        bufs = {}

        def drain(name, fh):
            bufs[name] = fh.read()
        ts = [threading.Thread(target=drain, args=(k, fh))
              for k, fh in (("out", p.stdout), ("err", p.stderr))]
        for t in ts:
            t.start()
        _, status, ru = os.wait4(p.pid, 0)
        dt = time.monotonic() - t0
        for t in ts:
            t.join()
        p.returncode = os.waitstatus_to_exitcode(status)
        out, err = bufs["out"], bufs["err"]
        first_rc = p.returncode
        if fallback and p.returncode != 0:
            fargs = args
            if case.get("argv") is None and cfg["ufp_path"] and not os.path.exists(cfg["ufp_path"]) \
                    and os.path.isfile(os.path.join(gdir, case["file"])):
                cfg["ufp_path"] = None
                with open(cfgpath, "w") as f:
                    json.dump(cfg, f)
            fp = subprocess.run(fallback + fargs, capture_output=True, env=env, cwd=work)
            p.returncode = fp.returncode
            out, err = fp.stdout, fp.stderr
            dt = time.monotonic() - t0
        mtime = None
        gfile = os.path.join(gdir, case.get("file") or "")
        if case.get("file") and os.path.isfile(gfile):
            mtime = repr(os.stat(gfile).st_mtime)
        res = {
            "rc": p.returncode,
            "first_rc": first_rc,
            "stdout": out.decode("utf-8", "surrogateescape"),
            "stderr": err.decode("utf-8", "surrogateescape").replace(gdir, "{gcodes}").replace(work, "{work}"),
            "time": dt,
            "maxrss_kb": ru.ru_maxrss,
            "cpu": ru.ru_utime + ru.ru_stime,
            "mtime": mtime,
            "files": snapshot(gdir, before),
        }
        res["stdout"] = res["stdout"].replace(gdir, "{gcodes}")
        return res
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    impl, outfile = sys.argv[1], sys.argv[2]
    names = sys.argv[3:] or sorted(
        d for d in os.listdir(GEN) if os.path.isfile(os.path.join(GEN, d, "case.json")))
    cmd = command(impl)
    os.makedirs(os.path.dirname(os.path.abspath(outfile)), exist_ok=True)
    results = {}
    for n in names:
        results[n] = run_case(cmd, n)
        print("%-50s rc=%d %.3fs" % (n, results[n]["rc"], results[n]["time"]),
              file=sys.stderr)
    with open(outfile, "w") as f:
        json.dump({"impl": impl, "cmd": cmd, "cases": results}, f, indent=1)


if __name__ == "__main__":
    main()
