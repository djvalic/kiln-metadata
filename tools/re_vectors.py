#!/usr/bin/env python3
"""Writes crates/kiln-metadata/tests/data/re_vectors.json: for every regex
metadata.py uses (read from its source with ast, the (%F)/(%D)/(%S)
placeholders filled as its helpers fill them) and random texts made of the
pattern's own words, digits (also Unicode ones), separators, quotes and
whitespace (also U+001C and Unicode spaces), what Python's re gives:
re.search's group spans and re.finditer's matches, as UTF-8 byte offsets.
pyre.rs's test checks kiln-metadata's engine against them.

usage: python3 tools/re_vectors.py [METADATA_PY]
"""
import ast
import json
import os
import random
import re
import sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MD = os.path.join(HERE, "oracle", "src", "moonraker", "components",
                  "file_manager", "metadata.py")
OUT = os.path.join(HERE, "crates", "kiln-metadata", "tests", "data", "re_vectors.json")

FILL = {"regex_find_floats": ("(%F)", r"([0-9]*\.?[0-9]+)"),
        "regex_find_float": ("(%F)", r"([0-9]*\.?[0-9]+)"),
        "regex_find_min_float": ("(%F)", r"([0-9]*\.?[0-9]+)"),
        "regex_find_max_float": ("(%F)", r"([0-9]*\.?[0-9]+)"),
        "regex_find_ints": ("(%D)", "([0-9]+)"),
        "regex_find_int": ("(%D)", "([0-9]+)"),
        "regex_find_strings": ("(%S)", "(.*)"),
        "regex_find_string": ("(%S)", "(.*)")}


def patterns(src):
    tree = ast.parse(open(src).read())
    found = {}
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call) or not node.args:
            continue
        f = node.func
        name = f.attr if isinstance(f, ast.Attribute) else getattr(f, "id", "")
        a0 = node.args[0]
        if not (isinstance(a0, ast.Constant) and isinstance(a0.value, str)):
            continue
        p = a0.value
        flags = 0
        if name in FILL:
            p = p.replace(*FILL[name])
        elif name in ("search", "findall", "finditer", "split", "match"):
            for kw in node.args[2:]:
                txt = ast.unparse(kw)
                flags |= (re.M if "MULTILINE" in txt or "re.M" in txt else 0)
                flags |= (re.S if "DOTALL" in txt else 0)
        elif name == "_check_has_objects":
            pass
        else:
            continue
        found[(p, flags)] = name
    # built in metadata.py at run time
    found[(r'\s*(")(?:\\"|[^"])*"\s*|[^,;]+', 0)] = "strings"
    for h in ("extruder", "platform"):
        found[(r";\s+temperatureController,.+?;\s+temperatureType," + h +
               r".+?;\s+temperatureSetpoints,\d+\|(\d+)", re.M | re.S)] = "s3d5"
    found[(r"(PrusaSlicer|SuperSlicer|OrcaSlicer|MomentSlicer|SliCR-3D|A3dp-Slicer|QIDISlicer)\s(.*)\son", 0)] = "alias"
    found[(r"^; Pre-Processed for Cancel-Object support by preprocess_cancellation (?P<version>v?\d+(?:\.\d+)*)", re.M)] = "ppc"
    found[(r"\n((DEFINE_OBJECT)|(EXCLUDE_OBJECT_DEFINE)) NAME=", 0)] = "objects"
    for p in (r"\nM486", r"\n; printing object", r"\n;MESH:", r"\n;PRINTING:"):
        found[(p, 0)] = "objects"
    return found


EXTRA = ["0", "1", "2", "9", "42", "0.2", ".5", "3.", "١", "٢٣", "٠", "²", "Ⅷ",
         " ", "  ", "\t", "\n", "\r\n", "\x1c", "\x1f", "\u3000", "\u00a0", "\u200b",
         ";", "; ", ",", ".", "=", " = ", ":", "\"", "\\\"", "\\", "%", "#FF00AA",
         "é", "ñ", "\u0301", "中", "😀", "_", "x", "G", "M", "Z", "S", "T", "d", "h",
         "m", "s", "|", "[", "]", "(", ")", "+", "/", "-", "end", "begin", "on",
         "PNG", "png", "QOI", "_JPG"]


def words(p):
    w = re.findall(r"[A-Za-z_][A-Za-z_0-9]*|[;:=#,|<>()]", p.replace("\\s", " ").replace("\\d", "1"))
    lits = [x for x in re.split(r"\\[sdwSDWn]|[\[\]\(\)\*\+\?\.\|\{\}\^\$]", p) if x]
    return w + lits


def gen_text(r, toks):
    n = r.randint(1, 14)
    return "".join(r.choice(toks) for _ in range(n))


CAT = {
    "CATEGORY_DIGIT": ["0", "5", "9", "\u0661", "\u0663", "\uff19"],
    "CATEGORY_SPACE": [" ", " ", "\t", "\x1c", "\u3000", "\u00a0", "\r"],
    "CATEGORY_WORD": ["a", "Z", "_", "7", "\u00e9", "\u4e2d", "\u00b2", "\u0663"],
}
POOL = ["a", "x", " ", "\n", ";", ",", "\"", "0", "9", ".", "\u00e9", "\x1c",
        "\u3000", "\u0301", "\U0001f600", "=", "#", "|", ")", "]"]


def instance(r, pattern, flags):
    """A random text the pattern matches (most of the time), from its parse
    tree (re._parser)"""
    import re._parser as sp
    import re._constants as sc
    groups = {}

    def ok_char(c, items):
        for op, av in items:
            name = str(op)
            if name == "LITERAL" and ord(c) == av:
                return True
            if name == "RANGE" and av[0] <= ord(c) <= av[1]:
                return True
            if name == "CATEGORY" and re.match(
                    {"CATEGORY_DIGIT": r"\d", "CATEGORY_SPACE": r"\s",
                     "CATEGORY_WORD": r"\w", "CATEGORY_NOT_DIGIT": r"\D",
                     "CATEGORY_NOT_SPACE": r"\S", "CATEGORY_NOT_WORD": r"\W"}[str(av)], c):
                return True
        return False

    def one_of(items):
        neg = any(str(op) == "NEGATE" for op, _ in items)
        items = [it for it in items if str(it[0]) != "NEGATE"]
        if neg:
            for _ in range(50):
                c = r.choice(POOL)
                if not ok_char(c, items):
                    return c
            return "\u2603"
        op, av = r.choice(items)
        name = str(op)
        if name == "LITERAL":
            return chr(av)
        if name == "RANGE":
            return chr(r.randint(av[0], av[1]))
        if name == "CATEGORY":
            return r.choice(CAT.get(str(av), ["?"]))
        return "?"

    def gen(seq, depth=0):
        out = []
        for op, av in seq:
            name = str(op)
            if name == "LITERAL":
                out.append(chr(av))
            elif name == "NOT_LITERAL":
                c = r.choice(POOL)
                out.append(c if ord(c) != av else "q")
            elif name == "ANY":
                c = r.choice(POOL)
                out.append(c if (c != "\n" or flags & re.S) else "y")
            elif name == "IN":
                out.append(one_of(av))
            elif name in ("MAX_REPEAT", "MIN_REPEAT", "POSSESSIVE_REPEAT"):
                lo, hi, sub = av
                hi = min(hi, lo + 4)
                for _ in range(r.randint(lo, hi)):
                    out.append(gen(sub, depth + 1))
            elif name == "SUBPATTERN":
                g, _, _, sub = av
                t = gen(sub, depth + 1)
                if g:
                    groups[g] = t
                out.append(t)
            elif name == "BRANCH":
                out.append(gen(r.choice(av[1]), depth + 1))
            elif name == "GROUPREF":
                out.append(groups.get(av, ""))
            elif name == "AT":
                if "BEGINNING" in str(av) and out:
                    out.append("\n")
            elif name == "CATEGORY":
                out.append(r.choice(CAT.get(str(av), ["?"])))
        return "".join(out)
    return gen(sp.parse(pattern, flags))


def mutate(r, t):
    t = list(t)
    for _ in range(r.randint(0, 3)):
        k = r.random()
        i = r.randrange(len(t) + 1)
        if k < 0.4:
            t.insert(i, r.choice(POOL + EXTRA))
        elif k < 0.7 and t:
            del t[min(i, len(t) - 1)]
        elif t:
            t[min(i, len(t) - 1)] = r.choice(POOL)
    return "".join(t)


def spans(m, s):
    out = []
    for g in range(m.re.groups + 1):
        a, b = m.span(g)
        if a < 0:
            out.append(None)
        else:
            out.append([len(s[:a].encode()), len(s[:b].encode())])
    return out


def main():
    src = sys.argv[1] if len(sys.argv) > 1 else MD
    r = random.Random(2026)
    vecs = []
    for (p, flags), _ in sorted(patterns(src).items()):
        rx = re.compile(p, flags)
        toks = words(p) * 3 + EXTRA
        texts = set()
        # mostly matching texts: the pattern's words in order, with noise
        for _ in range(260):
            texts.add(gen_text(r, toks))
        base = " ".join(words(p))
        for _ in range(40):
            t = list(base)
            for _ in range(r.randint(0, 4)):
                i = r.randrange(len(t) + 1)
                t.insert(i, r.choice(EXTRA))
            texts.add("".join(t))
        # instances of the pattern, alone, joined, with noise and mutated
        for _ in range(200):
            parts = [instance(r, p, flags) for _ in range(r.randint(1, 3))]
            sep = r.choice(["", "\n", " ", "; ", "\r\n", "x"])
            t = r.choice(["", "\n", "ab "]) + sep.join(parts) + r.choice(["", "\n", " z"])
            texts.add(t if r.random() < 0.5 else mutate(r, t))
        cases = []
        for t in sorted(texts):
            m = rx.search(t)
            cases.append({"text": t,
                          "search": spans(m, t) if m else None,
                          "iter": [spans(x, t)[0] for x in rx.finditer(t)]})
        vecs.append({"pattern": p, "multiline": bool(flags & re.M),
                     "dotall": bool(flags & re.S), "cases": cases})
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w") as f:
        json.dump(vecs, f, ensure_ascii=True, separators=(",", ":"))
    n = sum(len(v["cases"]) for v in vecs)
    hits = sum(1 for v in vecs for c in v["cases"] if c["search"])
    print(f"{len(vecs)} patterns, {n} texts, {hits} with a match -> {OUT}")


if __name__ == "__main__":
    main()
