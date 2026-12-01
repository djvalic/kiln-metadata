#!/usr/bin/env python3
"""Compares two tools/oracle.py result files case by case.

EQUAL: the same exit code, the same stdout (byte for byte, key order and
number text included; the random uuid and, where the run itself changed
the G-code file (UFP), its "modified" time are replaced by placeholders
after checking each against its own run), the same stderr (tracebacks
reduced to their first and last line), the same files afterwards (sha256).
PIXELS: as EQUAL, but PNG files the run wrote differ in their bytes while
the decoded pixels (mode, size, palette, every value) are the same.
NEAR: PNG pixels differ by at most --tolerance in any channel.
DEFER: B exited 3 (kiln-metadata leaves the case to metadata.py).
DIFF: anything else (printed).

usage: tools/compare.py A.json B.json [--tolerance N] [--quiet]
"""
import json
import os
import re
import sys

UUID = re.compile(r'"uuid": "([0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12})"')
MOD = re.compile(r'"modified": ([0-9.e+]+)')


def norm_stdout(r):
    s = r["stdout"]
    s, n = UUID.subn('"uuid": "U"', s)
    if '"uuid"' in s and n == 0:
        return s, "bad uuid"
    m = MOD.search(s)
    if m and r.get("mtime") is not None:
        if m.group(1) != r["mtime"]:
            return s, "modified %s is not the file's mtime %s" % (m.group(1), r["mtime"])
    return s, None


def norm_stderr(s):
    out = []
    lines = s.split("\n")
    i = 0
    while i < len(lines):
        ln = lines[i]
        out.append(ln)
        if ln.endswith("Traceback (most recent call last):"):
            i += 1
            while i < len(lines) and (lines[i].startswith(" ") or lines[i] == ""):
                i += 1
            continue
        i += 1
    return "\n".join(out)


def pix_diff(a, b):
    if not a or not b or "error" in a or "error" in b:
        return None
    if a["mode"] != b["mode"] or a["size"] != b["size"] or a["palette"] != b["palette"]:
        return None
    pa, pb = bytes.fromhex(a["pixels"]), bytes.fromhex(b["pixels"])
    if len(pa) != len(pb):
        return None
    return max((abs(x - y) for x, y in zip(pa, pb)), default=0)


def compare(a, b, tol):
    if b["rc"] == 3 and a["rc"] != 3:
        return "DEFER", []
    problems = []
    fa, fb = a["files"], b["files"]
    # PNGs written with another zlib (x86 builds use the host's): the
    # same pixels, other bytes, so another "size" in the JSON
    size_fix = {}
    for k in set(fa) & set(fb):
        if fa[k]["sha256"] != fb[k]["sha256"]:
            d = pix_diff(fa[k].get("png"), fb[k].get("png"))
            if d is not None and d <= tol:
                size_fix[k] = (fb[k]["size"], fa[k]["size"])
    if a["rc"] != b["rc"]:
        problems.append("exit %d vs %d" % (a["rc"], b["rc"]))
    sa, ea = norm_stdout(a)
    sb, eb = norm_stdout(b)
    if ea or eb:
        problems.append("stdout: %s / %s" % (ea, eb))
    # a run that changed the G-code file (UFP): its own mtime
    sa = MOD.sub('"modified": M', sa) if a.get("mtime") and MOD.search(sa) else sa
    sb = MOD.sub('"modified": M', sb) if b.get("mtime") and MOD.search(sb) else sb
    for k, (bs, as_) in size_fix.items():
        rel = k.split("/", 1)[-1] if "/" in k else k
        rel = ".thumbs/" + os.path.basename(k)
        sb = sb.replace('"size": %d, "relative_path": "%s"' % (bs, rel),
                        '"size": %d, "relative_path": "%s"' % (as_, rel))
    if sa != sb:
        problems.append("stdout differs:\n  A: %s\n  B: %s" % (sa[:3000], sb[:3000]))
    if norm_stderr(a["stderr"]) != norm_stderr(b["stderr"]):
        problems.append("stderr differs:\n  A: %r\n  B: %r" % (a["stderr"][-1500:], b["stderr"][-1500:]))
    status = "EQUAL"
    for k in sorted(set(fa) | set(fb)):
        if k not in fa or k not in fb:
            problems.append("file %s only in %s" % (k, "A" if k in fa else "B"))
            continue
        if fa[k]["sha256"] == fb[k]["sha256"]:
            continue
        d = pix_diff(fa[k].get("png"), fb[k].get("png"))
        if d == 0:
            if status == "EQUAL":
                status = "PIXELS"
        elif d is not None and d <= tol:
            status = "NEAR"
        else:
            problems.append("file %s differs (pixel max diff %s)" % (k, d))
    if problems:
        return "DIFF", problems
    return status, []


def main():
    args = [x for x in sys.argv[1:] if not x.startswith("--")]
    tol = 0
    for i, x in enumerate(sys.argv):
        if x == "--tolerance":
            tol = int(sys.argv[i + 1])
            args.remove(sys.argv[i + 1])
    quiet = "--quiet" in sys.argv
    A = json.load(open(args[0]))["cases"]
    B = json.load(open(args[1]))["cases"]
    counts = {}
    for n in sorted(set(A) & set(B)):
        st, probs = compare(A[n], B[n], tol)
        counts[st] = counts.get(st, 0) + 1
        if st == "DIFF" or not quiet:
            print("%-6s %s" % (st, n))
        for p in probs:
            print("       " + p.replace("\n", "\n       "))
    missing = sorted(set(A) ^ set(B))
    if missing:
        print("not in both:", " ".join(missing))
    print("summary:", ", ".join("%s %d" % kv for kv in sorted(counts.items())))
    return 1 if counts.get("DIFF") else 0


if __name__ == "__main__":
    sys.exit(main())
