#!/usr/bin/env python3
"""Writes the oracle corpus into corpus/gen/ (one folder per case with a
case.json, see tools/oracle.py).

- public slicer test files (HelixScreen's and Klipper's), listed with
  their URL and sha256 in corpus/external.txt and fetched by
  tools/setup-oracle.sh gcodes into $KILN_ORACLE_DIR/dl/gcodes (each
  missing or changed file is skipped with a message);
- synthetic G-code for every slicer metadata.py knows, written from
  metadata.py's own patterns: each field in several forms;
- edge cases: empty and metadata-less files, big files (header and tail
  split at 1 MiB, UTF-8 split across it), CRLF, UTF-8 oddities, the
  OrcaSlicer templated estimate of Kiln issue #106, numbers Python reads
  in its own way (Unicode digits, 4300-digit ints, float overflow),
  exceptions metadata.py does not catch;
- thumbnails in every PNG colour type and depth Pillow reads, JPEG (RGB,
  grey, progressive, ICC), QOI, broken ones, odd sizes and aspects;
- UFP files and command line cases.

Thumbnails are made with the Pillow and zlib of the Python running this
script; the corpus is the same input for every implementation, so that
does not change the comparison. Run it with the reference Python
(tools/setup-oracle.sh) for the corpus the README's numbers come from.

usage: tools/gen_corpus.py [--no-external]
"""
import base64
import hashlib
import io
import json
import os
import random
import shutil
import struct
import sys
import zipfile
import zlib

import urllib.parse  # noqa: E402

from kmenv import GCODES, GEN, HERE  # noqa: E402

from PIL import Image  # noqa: E402

CASES = {}


def case(name, files, file=None, check_objects=False, ufp=None, argv=None,
         note=""):
    """files: {relative name: bytes or str}"""
    CASES[name] = (files, {"file": file, "check_objects": check_objects,
                           "ufp": ufp, "argv": argv, "note": note})


# ---- images ---------------------------------------------------------

def rng_pixels(w, h, bands, seed, alpha_mode=None):
    r = random.Random(seed)
    px = []
    for y in range(h):
        for x in range(w):
            base = [(x * 255 // max(1, w - 1)), (y * 255 // max(1, h - 1)),
                    ((x + y) * 7) % 256, 255]
            v = [min(255, max(0, c + r.randint(-40, 40))) for c in base]
            if alpha_mode == "edges":
                d = min(x, y, w - 1 - x, h - 1 - y)
                v[3] = 0 if d < 2 else (255 if d > 6 else r.randint(0, 255))
            elif alpha_mode == "random":
                v[3] = r.choice([0, 255, r.randint(0, 255)])
            px.append(tuple(v[:bands]))
    return px


def pil_image(mode, w, h, seed=1, alpha_mode="edges"):
    if mode in ("RGBA", "LA"):
        px = rng_pixels(w, h, 4, seed, alpha_mode)
    else:
        px = rng_pixels(w, h, 4, seed)
    im = Image.new("RGBA", (w, h))
    im.putdata(px)
    if mode == "RGBA":
        return im
    if mode == "RGB":
        return im.convert("RGB")
    if mode == "L":
        return im.convert("L")
    if mode == "LA":
        return im.convert("LA")
    if mode == "1":
        return im.convert("L").point(lambda v: 255 if v > 127 else 0).convert("1")
    raise ValueError(mode)


def png_bytes(im, **kw):
    b = io.BytesIO()
    im.save(b, format="PNG", **kw)
    return b.getvalue()


def chunk(cid, data):
    return (struct.pack(">I", len(data)) + cid + data +
            struct.pack(">I", zlib.crc32(data, zlib.crc32(cid)) & 0xffffffff))


def raw_png(w, h, depth, ctype, rows, extra=(), after=(), interlace=0,
            palette=None, trns=None, idat_split=None, level=6, filt=0,
            bad_crc=None, no_iend=False, iccp=None):
    """A PNG written by hand: rows are the unfiltered row bytes"""
    raw = b"".join(bytes([filt]) + r for r in rows)
    if filt == 1:
        # re-filter each row with Sub
        bpp = max(1, (depth * {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ctype]) // 8)
        out = b""
        for r in rows:
            f = bytearray(r)
            for i in range(len(r) - 1, bpp - 1, -1):
                f[i] = (r[i] - r[i - bpp]) & 255
            out += b"\x01" + bytes(f)
        raw = out
    z = zlib.compress(raw, level)
    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, ctype, 0, 0, interlace))
    for cid, data in extra:
        out += chunk(cid, data)
    if iccp is not None:
        out += chunk(b"iCCP", b"test icc\0\0" + zlib.compress(iccp))
    if palette is not None:
        out += chunk(b"PLTE", palette)
    if trns is not None:
        out += chunk(b"tRNS", trns)
    parts = [z] if not idat_split else [z[i:i + idat_split] for i in range(0, len(z), idat_split)]
    for p in parts:
        out += chunk(b"IDAT", p)
    for cid, data in after:
        out += chunk(cid, data)
    if not no_iend:
        out += chunk(b"IEND", b"")
    if bad_crc is not None:
        out = bytearray(out)
        i = out.find(bad_crc)
        n = struct.unpack(">I", out[i - 4:i])[0]
        out[i + 4 + n] ^= 0xff
        out = bytes(out)
    return out


def packbits(vals, bits):
    out = bytearray()
    acc, n = 0, 0
    for v in vals:
        acc = (acc << bits) | v
        n += bits
        if n == 8:
            out.append(acc)
            acc, n = 0, 0
    if n:
        out.append(acc << (8 - n))
    return bytes(out)


def jpeg_bytes(im, **kw):
    b = io.BytesIO()
    im.save(b, format="JPEG", **kw)
    return b.getvalue()


def qoi_bytes(im):
    b = io.BytesIO()
    im.save(b, format="QOI")
    return b.getvalue()


def thumb_block(data, w, h, ext="", crlf=False, wrap=78, size=None):
    """The ; thumbnail begin .. ; thumbnail end block slicers write"""
    b64 = base64.b64encode(data).decode()
    tag = "thumbnail" + (("_" + ext) if ext else "")
    nl = "\r\n" if crlf else "\n"
    lines = [f"; {tag} begin {w}x{h} {len(b64) if size is None else size}"]
    for i in range(0, len(b64), wrap):
        lines.append("; " + b64[i:i + wrap])
    lines.append(f"; {tag} end")
    return ";" + nl + nl.join(lines) + nl + ";" + nl + nl


# ---- G-code text ----------------------------------------------------

BODY = "".join(
    f";LAYER_CHANGE\n;Z:{0.2 * (i + 1):.1f}\n;HEIGHT:0.2\n;BEFORE_LAYER_CHANGE\n;{0.2 * (i + 1):.1f}\n\n"
    f"G1 Z{0.2 * (i + 1):.1f} F720\nG1 X10 Y10 E0.5 F1800\nG1 X20 Y10 E0.5\n"
    for i in range(30))


def prusa_footer(extra="", name="PrusaSlicer"):
    return (
        "; filament used [mm] = 1234.56, 78.9\n"
        "; filament used [cm3] = 2.97\n"
        "; filament used [g] = 3.69, 0.25\n"
        "; filament cost = 0.07\n"
        "; total filament used [g] = 3.94\n"
        "; total filament cost = 0.07\n"
        "; total layers count = 30\n"
        "; total toolchanges = 3\n"
        "; estimated printing time (normal mode) = 1d 2h 3m 4s\n"
        "; estimated printing time (silent mode) = 1h 2m 3s\n"
        "\n; prusaslicer_config = begin\n"
        "; chamber_temperature = 45\n"
        "; extruder_colour = \"#FF0000\";\"\"\n"
        "; filament_colour = #FF8000;#00FF00\n"
        "; filament_settings_id = \"Prusament PLA, \\\"Galaxy\\\"\";\"Generic PETG @PG\"\n"
        "; filament_type = PLA;PETG\n"
        "; first_layer_bed_temperature = 60,70\n"
        "; first_layer_height = 75%\n"
        "; first_layer_temperature = 215,240\n"
        "; layer_height = 0.15\n"
        "; nozzle_diameter = 0.4,0.4\n"
        "; nozzle_temperature = 210,235\n"
        "; printer_model = MK4S\n"
        "; printer_variant = 0.4\n"
        "; printer_vendor = Prusa \"Research\"\n"
        "; profile_version = 2.3.1\n"
        "; referenced_tools = 0,1\n"
        "; single_extruder_multi_material = 1\n"
        "; temperature = 210,235\n" + extra +
        f"; {name.lower()}_config = end\n")


def prusa_file(gen="PrusaSlicer 2.8.1+linux-x64-GTK3", thumbs="", footer=None,
               date=" on 2026-11-28 at 12:00:00 UTC", body=BODY, nl="\n"):
    head = f"; generated by {gen}{date}\n\n" + thumbs
    text = head + "; external perimeters extrusion width = 0.45mm\n\nM73 P0 R60\nG28 ; home\n" + body + \
        "G1 Z12.000 F720\nM84\n\n" + (prusa_footer() if footer is None else footer)
    return text.replace("\n", nl)


ORCA_FOOTER = (
    "; filament used [mm] = 3680.43\n"
    "; filament used [cm3] = 8.85\n"
    "; filament used [g] = 10.98\n"
    "; filament cost = 0.27\n"
    "; total filament used [g] = 10.98\n"
    "; total layers count = 240\n"
    "; total filament change = 2\n"
    "; CONFIG_BLOCK_START\n"
    "; chamber_temperature = 0\n"
    "; file_start_gcode = ; estimated printing time (normal mode) = {print_time_day}d {print_time_hour}h {print_time_min}m\n"
    "; filament_colour = #00A899\n"
    "; filament_settings_id = \"Flashforge Generic PLA\"\n"
    "; filament_type = PLA\n"
    "; first_layer_bed_temperature = 55\n"
    "; first_layer_height = 0.2\n"
    "; first_layer_temperature = 220\n"
    "; layer_height = 0.2\n"
    "; nozzle_diameter = 0.4\n"
    "; nozzle_temperature = 220\n"
    "; printer_model = Flashforge AD5X\n"
    "; printer_variant = 0.4\n"
    "; CONFIG_BLOCK_END\n"
    "; estimated printing time (normal mode) = 54m 26s\n")


def bambu_file(thumbs=""):
    return (
        "; HEADER_BLOCK_START\n"
        "; BambuStudio 01.09.00.70\n"
        "; model printing time: 1h 2m 3s; total estimated time: 1h 9m 4s\n"
        "; total layer number: 150\n"
        "; total filament length [mm] : 2345.67\n"
        "; total filament volume [cm^3] : 5.64\n"
        "; total filament weight [g] : 7.0\n"
        "; max_z_height: 30.00\n"
        "; HEADER_BLOCK_END\n\n" + thumbs +
        "; CONFIG_BLOCK_START\n"
        "; chamber_temperatures = 35,35\n"
        "; filament_colour = #FFFFFF;#000000\n"
        "; filament_settings_id = \"Bambu PLA Basic @BBL X1C\";\"Bambu PETG\"\n"
        "; filament_type = PLA;PETG\n"
        "; hot_plate_temp_initial_layer = 55,70\n"
        "; initial_layer_print_height = 0.2\n"
        "; layer_height = 0.2\n"
        "; nozzle_diameter = 0.4\n"
        "; nozzle_temperature = 220,250\n"
        "; nozzle_temperature_initial_layer = 225,255\n"
        "; estimated printing time (normal mode) = 1h 9m 4s\n"
        "; CONFIG_BLOCK_END\n\n"
        "M73 P0 R69\nG28\n" + BODY + "M84\n"
        "; printer_model = Bambu Lab X1 Carbon\n")


def cura_file(thumbs="", extra=""):
    return (
        ";FLAVOR:Marlin\n;TIME:6649\n;Filament used: 4.62374m, 0.5m\n"
        ";Layer height: 0.2\n;MINX:73.65\n;MINY:84.84\n;MINZ:0.2\n"
        ";MAXX:146.35\n;MAXY:155.16\n;MAXZ:48.2\n"
        ";TARGET_MACHINE.NAME:Creality Ender-3\n"
        ";Filament weight = [13.79, 1.5]\n;Filament type = PLA\n"
        ";Filament name = Generic PLA\n;Nozzle diameter = 0.4\n" + extra +
        ";Generated with Cura_SteamEngine 5.3.1\n" + thumbs +
        "M140 S60\nM105\nM190 S60\nM104 S200\nM105\nM109 S200\nM191 S40\n"
        ";LAYER_COUNT:241\n;LAYER:0\n;MESH:benchy.stl\n" + BODY +
        ";TIME_ELAPSED:6649.1\nM84\n;End of Gcode\n")


def s3d_file(v5=False):
    if v5:
        head = (
            "; G-Code generated by Simplify3D(R) Version 5.0.0\n"
            ";   layerHeight,0.2\n"
            ";   extruderDiameter,0.4\n"
            ";   printMaterial,PLA Blue\n"
            ";   temperatureController,Extruder 1\n"
            ";   temperatureType,extruder\n"
            ";   temperatureSetpoints,0|215,5|210\n"
            ";   temperatureController,Heated Bed\n"
            ";   temperatureType,platform\n"
            ";   temperatureSetpoints,0|60\n")
    else:
        head = (
            "; G-Code generated by Simplify3D(R) Version 4.1.2\n"
            ";   layerHeight,0.2\n"
            ";   extruderDiameter,0.4\n"
            ";   printMaterial,PLA\n"
            ";   temperatureName,Extruder 1,Heated Bed\n"
            ";   temperatureSetpointTemperatures,215,60\n")
    return (head + "G28\nG1 Z0.200 F1000\nG1 Z0.300 F1000\n" + BODY +
            "G1 Z12.400 F1000\n"
            "; Build Summary\n"
            ";   Build time: 2 hours 15 minutes 9 sec\n"
            ";   Filament length: 4501.2 mm (4.50 m)\n"
            ";   Plastic volume: 10826.40 mm^3 (10.83 cc)\n"
            ";   Plastic weight: 13.53 g (0.03 lb)\n"
            ";   makerBotModelMaterial,PLA\n")


def kiss_file():
    return (
        "; KISSlicer - PRO\n; version 2.0.4\n"
        ";   first_layer_thickness_mm = 0.3\n"
        ";   max_layer_thickness_mm = 0.25\n"
        "; first_layer_C = 215\n; bed_C = 65\n; chamber_C = 30\n"
        "G28\n" + BODY +
        "; END_LAYER_OBJECT z=11.900\n; END_LAYER_OBJECT z=12.150\n"
        ";    Ext #1 = 1234.5 mm\n;    Ext #2 = 22.25mm\n"
        "; Calculated-during-export Build Time: 123.45 minutes\n")


def ideamaker_file(diam="1.75", extra_head=""):
    return (
        ";Sliced by ideaMaker 4.4.1.6532, 2026-11-28 12:00:00\n"
        ";Dimension: 0.8 120.0 120.0 0.4\n"
        ";Bounding Box: 10.5 20.25 30.75\n"
        ";Filament Diameter #1: " + diam + "\n;Filament Diameter #2: 1.75\n"
        ";Filament Density #1: 1.24\n;Filament Density #2: 1.27\n"
        ";Filament Type #1: PLA\n;Filament Name #1: Polymaker PLA\n" + extra_head +
        "M190 S60\nM109 T0 S210\nM191 S30\n"
        ";LAYER:0\n;HEIGHT:0.3\n;PRINTING: part1\n;LAYER:1\n;HEIGHT:0.2\n" + BODY +
        ";Print Time: 4567.5\n;Material#1 Used: 1500.25\n;Material#2 Used: 20.5\n")


def icesl_file(version="2.4.2"):
    return (
        f"; <IceSL {version}>\n"
        "; z_layer_height_first_layer_mm : 0.3\n"
        "; z_layer_height_mm : 0.2\n"
        "; print_height_mm :   25.6\n"
        "; extruder_temp_degree_c_0 : 215\n"
        "; bed_temp_degree_c : 60\n; chamber_temp_degree_c : 25\n"
        "; filament_used_mm : 1500.5\n; filament_used_g : 4.5\n"
        "; filament_name : PLA Generic\n; filament_type : PLA\n"
        "; estimated_print_time_s : 3600.5\n; layer_count : 128\n"
        "; nozzle_diameter_mm_0 : 0.4\n" + BODY)


def kiri_file(variant="Kiri:Moto 3.9.1"):
    return (
        f"; Generated by {variant}\n"
        "; firstSliceHeight = 0.25\n; sliceHeight = 0.2\n"
        "; firstLayerNozzleTemp = 215\n; firstLayerBedTemp = 60\n"
        "G28\n" + BODY + "G1 Z12.5 ; z-hop end\nG1 Z12.25 F300\n"
        ";; --- layer 0 (0.2 @ 0.25)\n;; --- layer 61 (0.2 @ 12.4)\n"
        "; --- print time: 3723s\n; --- filament used: 2045.15 mm\n")


# ---- the cases ------------------------------------------------------

def add_slicers():
    case("prusa-full", {"part.gcode": prusa_file()}, "part.gcode")
    case("prusa-no-layer-height-pct",
         {"p.gcode": prusa_file(footer=prusa_footer().replace("; layer_height = 0.15\n", ""))},
         "p.gcode", note="first_layer_height in % without a layer height: None")
    case("superslicer", {"s.gcode": prusa_file("SuperSlicer 2.5.59.13")}, "s.gcode")
    case("orca-106-template",
         {"o.gcode": prusa_file("OrcaSlicer 2.5.2", footer=ORCA_FOOTER)}, "o.gcode",
         note="Kiln issue #106: the estimate from its own line")
    case("orca-106-template-only",
         {"o.gcode": prusa_file("OrcaSlicer 2.5.2",
                                footer=ORCA_FOOTER.replace("; estimated printing time (normal mode) = 54m 26s\n", ""))},
         "o.gcode", note="only the template line: no estimate")
    case("momentslicer", {"m.gcode": prusa_file("MomentSlicer 1.0.0")}, "m.gcode")
    case("qidislicer", {"q.gcode": prusa_file("QIDISlicer 1.1.6")}, "q.gcode")
    case("prusa-no-space-name", {"n.gcode": prusa_file("Slicer2.0")}, "n.gcode",
         note="rpartition without a space: name ''")
    case("prusa-fallback-alias",
         {"f.gcode": prusa_file("OrcaSlicer 2.1.1", date=" on the desk\n")}, "f.gcode",
         note="no date: the fallback alias search")
    case("slic3rpe", {"s.gcode": prusa_file(
        "Slic3r Prusa Edition 1.41.3+linux64",
        footer=prusa_footer() + "; filament used = 2101.9mm (5.1cm3)\n")}, "s.gcode")
    case("slic3r", {"s.gcode": prusa_file(
        "Slic3r 1.3.0-dev",
        footer=prusa_footer() + "; filament_length_m = 2.3\n; filament mass_g = 6.9\n")}, "s.gcode")
    case("bambu", {"b.gcode": bambu_file()}, "b.gcode")
    case("cura", {"c.gcode": cura_file()}, "c.gcode")
    case("cura-objects", {"c.gcode": cura_file()}, "c.gcode", check_objects=True)
    case("s3d-v4", {"s.gcode": s3d_file()}, "s.gcode")
    case("s3d-v5", {"s.gcode": s3d_file(True)}, "s.gcode")
    case("kisslicer", {"k.gcode": kiss_file()}, "k.gcode")
    case("ideamaker", {"i.gcode": ideamaker_file()}, "i.gcode")
    case("ideamaker-objects", {"i.gcode": ideamaker_file()}, "i.gcode", check_objects=True)
    case("ideamaker-no-weights",
         {"i.gcode": ideamaker_file().replace(";Filament Density #2: 1.27\n", "")}, "i.gcode",
         note="lists of different lengths: None")
    case("ideamaker-empty-weights",
         {"i.gcode": "\n".join(l for l in ideamaker_file().split("\n")
                               if "Density" not in l and "Diameter" not in l and "Used:" not in l)},
         "i.gcode", note="sum([]) is int 0")
    case("ideamaker-overflow", {"i.gcode": ideamaker_file(diam="1" + "0" * 200)}, "i.gcode",
         note="diameter ** 2 overflows: OverflowError, exit 255")
    case("icesl", {"i.gcode": icesl_file()}, "i.gcode")
    case("icesl-dash", {"i.gcode": icesl_file("beta")}, "i.gcode")
    case("icesl-empty-version", {"i.gcode": icesl_file("")}, "i.gcode",
         note="IndexError in identify: exit 255")
    case("icesl-unicode-digit", {"i.gcode": icesl_file("٣.1")}, "i.gcode",
         note="str.isdigit of an Arabic-Indic digit")
    case("kirimoto", {"k.gcode": kiri_file()}, "k.gcode")
    case("simplyprint", {"k.gcode": kiri_file("Kiri:Moto (SimplyPrint) 4.0.2")}, "k.gcode")
    case("unknown", {"u.gcode": "G28\nM190 S60\nM109 S210\nM191 S50\n" + BODY + "G1 Z12.4 F720\nM84\n"},
         "u.gcode")
    case("ppc-processed", {"p.gcode": "; Pre-Processed for Cancel-Object support by preprocess_cancellation v0.2.0\n"
                           + prusa_file()}, "p.gcode")
    case("ppc-processed-objects", {"p.gcode": "; Pre-Processed for Cancel-Object support by preprocess_cancellation v0.2.0\n"
                                   + prusa_file()}, "p.gcode", check_objects=True)
    case("objects-exclude", {"e.gcode": prusa_file(body="\nEXCLUDE_OBJECT_DEFINE NAME=a CENTER=1,1\n" + BODY)},
         "e.gcode", check_objects=True)
    case("objects-legacy", {"e.gcode": prusa_file(body="\nDEFINE_OBJECT NAME=a\n" + BODY)},
         "e.gcode", check_objects=True)
    case("objects-m486", {"e.gcode": prusa_file(body="\nM486 T2\n" + BODY)}, "e.gcode", check_objects=True)
    case("objects-printing", {"e.gcode": prusa_file(body="\n; printing object a.stl id:0\n" + BODY)},
         "e.gcode", check_objects=True)
    case("objects-none", {"e.gcode": prusa_file()}, "e.gcode", check_objects=True)


def add_edges():
    case("empty-file", {"e.gcode": b""}, "e.gcode")
    case("no-metadata", {"g.gcode": "G28\nG1 X1\n"}, "g.gcode")
    case("one-line-no-newline", {"g.gcode": "G1 Z0.2 "}, "g.gcode")
    case("crlf-prusa", {"c.gcode": prusa_file(nl="\r\n")}, "c.gcode")
    case("crlf-cura", {"c.gcode": cura_file().replace("\n", "\r\n")}, "c.gcode")
    case("utf8-names", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "Prusament PLA", "Préçision PLA \U0001F600 中文").replace(
        "printer_model = MK4S", "printer_model = MK4S éè"))}, "u.gcode")
    case("utf8-invalid", {"u.gcode": prusa_file().encode().replace(
        b"Prusament", b"Prus\xffam\xe2\x82ent\xed\xa0\x80")}, "u.gcode",
         note="invalid UTF-8 dropped (errors=ignore)")
    case("unicode-digits-time", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "1d 2h 3m 4s", "١d ٢h ٣٠m ۴s"))}, "u.gcode",
         note=r"\d matches Arabic-Indic digits and int() reads them")
    case("unicode-space", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; layer_height = 0.15", "; layer_height =\x1c0.15").replace(
        "; nozzle_diameter = 0.4,0.4", ";\x1cnozzle_diameter　= 0.6"))}, "u.gcode",
         note=r"\s is str.isspace(): U+001C..U+001F and Unicode spaces")
    case("unicode-temps", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; temperature = 210,235", "; temperature = ٢١٠, 2_35 ").replace(
        "; nozzle_temperature = 210,235\n", ""))}, "u.gcode",
         note="int() of Unicode digits, underscores and spaces")
    # float()/int() skip ASCII's six spaces and non-ASCII spaces around a
    # number, not U+001C..U+001F; str.strip() (regex_find_strings) takes them
    s3d_temps = ";   temperatureSetpointTemperatures,215,60\n"
    case("s3d-temps-ctrl-before", {"s.gcode": s3d_file().replace(
        s3d_temps, ";   temperatureSetpointTemperatures,\x1c215,\x1d60\n")}, "s.gcode",
         note="float('\\x1c215') raises: no first layer temps")
    case("s3d-temps-ctrl-after", {"s.gcode": s3d_file().replace(
        s3d_temps, ";   temperatureSetpointTemperatures,215\x1e,60\x1f\n")}, "s.gcode",
         note="float('215\\x1e') raises: no first layer temps")
    case("s3d-temps-ctrl-mixed", {"s.gcode": s3d_file().replace(
        s3d_temps, ";   temperatureSetpointTemperatures,\x0b215\x0c,\x1f60\n")}, "s.gcode",
         note="\\x0b/\\x0c taken, \\x1f not: extruder temp only")
    case("s3d-temps-spaces", {"s.gcode": s3d_file().replace(
        s3d_temps, ";   temperatureSetpointTemperatures,\u3000215\xa0,\x85\u200960\r\n")}, "s.gcode",
         note="non-ASCII spaces and \\r around the number: taken")
    case("temps-ctrl-strip", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; temperature = 210,235", "; temperature = \x1c210\x1d,\x1e235\x1f").replace(
        "; referenced_tools = 0,1", "; referenced_tools = \x1f0,\x1c1").replace(
        "; nozzle_temperature = 210,235\n", ""))}, "u.gcode",
         note="regex_find_strings strip()s U+001C..U+001F before int()")
    case("temps-ctrl-quoted", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; temperature = 210,235", '; temperature = "\x1c210\x1d";"\x1e235\x1f"').replace(
        "; nozzle_temperature = 210,235\n", ""))}, "u.gcode",
         note="quoted values: val[1:-1].strip() before int()")
    case("temps-ctrl-inside", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; temperature = 210,235", "; temperature = 2\x1c10,235").replace(
        "; nozzle_temperature = 210,235\n", ""))}, "u.gcode",
         note="U+001C inside the number: int() fails, None")
    case("bad-temps", {"u.gcode": prusa_file(footer=prusa_footer().replace(
        "; temperature = 210,235", "; temperature = 210,x").replace(
        "; nozzle_temperature = 210,235\n", ""))}, "u.gcode", note="int() fails: None")
    case("big-int-ok", {"b.gcode": prusa_file(footer=prusa_footer().replace(
        "total layers count = 30", "total layers count = " + "9" * 4300))}, "b.gcode")
    case("big-int-too-long", {"b.gcode": prusa_file(footer=prusa_footer().replace(
        "total layers count = 30", "total layers count = " + "9" * 4301))}, "b.gcode",
         note="int() refuses over 4300 digits: None")
    case("big-int-json-limit", {"b.gcode": prusa_file(footer=prusa_footer().replace(
        "1d 2h 3m 4s", "9" * 4300 + "d"))}, "b.gcode",
         note="the sum has 4305 digits: json.dumps raises outside main's try, exit 1")
    case("big-int-sum", {"b.gcode": prusa_file(footer=prusa_footer().replace(
        "1d 2h 3m 4s", "123456789012345678901234567890d 99999999999999999999h 5m"))}, "b.gcode")
    case("float-overflow", {"f.gcode": prusa_file(footer=prusa_footer().replace(
        "; layer_height = 0.15", "; layer_height = 1" + "0" * 400))}, "f.gcode",
         note="float() gives inf: Infinity in the JSON")
    case("float-forms", {"f.gcode": prusa_file(footer=prusa_footer().replace(
        "; layer_height = 0.15", "; layer_height = .1").replace(
        "first_layer_height = 75%", "first_layer_height = 33.333333%").replace(
        "filament used [mm] = 1234.56, 78.9", "filament used [mm] = 0.1, 0.2, 0.3, 1e3, 007.50"))}, "f.gcode")
    case("float-sum-compensated", {"f.gcode": prusa_file(footer=prusa_footer().replace(
        "filament used [mm] = 1234.56, 78.9", "filament used [mm] = " + ", ".join(["0.1"] * 10)))},
         "f.gcode", note="sum() is compensated since 3.12")
    case("strings-quoted", {"s.gcode": prusa_file(footer=prusa_footer().replace(
        "; filament_type = PLA;PETG", '; filament_type = " PLA , x";PETG;;  ;"";"\\"q\\""'))}, "s.gcode")
    case("strings-one", {"s.gcode": prusa_file(footer=prusa_footer().replace(
        "; filament_type = PLA;PETG", "; filament_type = PLA").replace(
        "; filament_colour = #FF8000;#00FF00", "; filament_colour = ").replace(
        "; extruder_colour = \"#FF0000\";\"\"", "; extruder_colour = \"\""))}, "s.gcode")
    # sizes around READ_SIZE
    mib = 1024 * 1024
    head = prusa_file()
    pad_line = "G1 X1.000 Y1.000 E0.01000 ; padding\n"
    def padded(total, tail=prusa_footer(), mid_char=None):
        t = head.encode()
        foot = tail.encode()
        n = total - len(t) - len(foot)
        pad = (pad_line * (n // len(pad_line) + 1)).encode()[:n]
        if mid_char is not None:
            # a multi-byte character across the 1 MiB boundary
            i = mib - len(t) - 1
            pad = pad[:i] + mid_char + pad[i + len(mid_char):]
        return t + pad + foot
    case("size-1mib-minus", {"b.gcode": padded(mib - 100)}, "b.gcode")
    case("size-1mib-plus", {"b.gcode": padded(mib + 1000)}, "b.gcode")
    case("size-1-5mib", {"b.gcode": padded(mib * 3 // 2)}, "b.gcode")
    case("size-2mib-plus", {"b.gcode": padded(2 * mib + 77)}, "b.gcode")
    case("size-5mib", {"b.gcode": padded(5 * mib)}, "b.gcode")
    case("size-split-utf8", {"b.gcode": padded(3 * mib, mid_char="€".encode())}, "b.gcode",
         note="a 3-byte character across the 1 MiB header boundary")
    case("size-utf8-chars", {"b.gcode": head.encode() + ("é" * (mib // 2 + 100) + "\nG1 X1\n").encode()
                             + prusa_footer().encode()}, "b.gcode",
         note="2-byte characters: header_data takes characters from the tail")
    case("size-utf8-header-chars", {"c.gcode": (";Generated with Cura_SteamEngine 5.3.1\n;" + "\u00e9" * (mib // 2 + 1000)
                                                + "\n;MAXZ:12.3\n;LAYER_COUNT:77\n;TIME:123\nM109 S215\n" + BODY).encode()},
         "c.gcode", note="header_data is 1 Mi characters: Cura fields past 1 MiB of bytes")
    case("size-truncated", {"b.gcode": padded(3 * mib)[:-300]}, "b.gcode", note="the footer cut off")
    case("gcode-end-unicode", {"g.gcode": "G28\nG1 X1\n١٢G\nM١ \n"}, "g.gcode")
    case("cli-no-config-path", {"x.gcode": prusa_file()}, "x.gcode",
         argv=["-f", "x.gcode", "-p", "{gcodes}"])
    case("cli-abbrev", {"x.gcode": prusa_file()}, "x.gcode",
         argv=["--filen=x.gcode", "--pa", "{gcodes}", "-o"])
    case("cli-attached", {"x.gcode": prusa_file()}, "x.gcode", argv=["-fx.gcode", "-p{gcodes}"])
    case("cli-combined", {"x.gcode": prusa_file()}, "x.gcode", argv=["-of", "x.gcode", "-p", "{gcodes}"])
    case("cli-missing-file-arg", {}, None, argv=[])
    case("cli-help", {}, None, argv=["-h"])
    case("cli-help-long", {}, None, argv=["--he"])
    case("cli-unknown", {}, None, argv=["-x", "foo", "-f", "a"])
    case("cli-expected-arg", {}, None, argv=["-c"])
    case("cli-expected-arg2", {}, None, argv=["-f", "-o"])
    case("cli-ambiguous", {}, None, argv=["--c", "x"])
    case("cli-explicit-flag", {}, None, argv=["--check-objects=yes"])
    case("cli-ignored-explicit", {}, None, argv=["-ox"])
    case("cli-double-dash", {}, None, argv=["-f", "a", "--", "-x"])
    case("cli-negative", {"-5.gcode": "G28\n"}, "-5.gcode", argv=["-f", "-5.gcode", "-p", "{gcodes}"])
    case("cli-config-missing", {}, None, argv=["-c", "{gcodes}/nope.json"])
    case("cli-config-bad-json", {"cfg.json": "{bad"}, None, argv=["-c", "{gcodes}/cfg.json"])
    case("cli-config-no-filename", {"cfg.json": "{\"gcode_dir\": \"/tmp\"}"}, None,
         argv=["-c", "{gcodes}/cfg.json"])
    case("cli-file-not-found", {}, None, argv=["-f", "nope.gcode", "-p", "{gcodes}"])
    case("cli-dir-not-file", {"d.gcode/x": "x"}, None, argv=["-f", "d.gcode", "-p", "{gcodes}"])


def add_thumbs():
    def prusa_with(blocks, **kw):
        return prusa_file(thumbs="".join(blocks), **kw)
    rgba300 = png_bytes(pil_image("RGBA", 300, 300, 3))
    rgba48 = png_bytes(pil_image("RGBA", 48, 48, 4))
    case("thumb-rgba", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48),
                                                thumb_block(rgba300, 300, 300)])}, "t.gcode")
    case("thumb-with-32", {"t.gcode": prusa_with([thumb_block(png_bytes(pil_image("RGBA", 32, 32, 5)), 32, 32),
                                                   thumb_block(rgba300, 300, 300)])}, "t.gcode",
         note="a 32x32 thumbnail: no miniature")
    for mode, size in [("RGB", (300, 300)), ("RGB", (220, 124)), ("L", (160, 120)), ("LA", (96, 96)),
                       ("1", (64, 48)), ("RGBA", (20, 300)), ("RGBA", (300, 20)), ("RGBA", (33, 33)),
                       ("RGBA", (16, 16)), ("RGB", (32, 33)), ("RGB", (1000, 700)), ("L", (499, 257)),
                       ("RGB", (97, 64)), ("RGB", (192, 192)), ("RGB", (320, 320)), ("RGB", (64, 640))]:
        im = pil_image(mode, *size, seed=size[0] * 7 + size[1])
        n = f"thumb-{mode.lower()}-{size[0]}x{size[1]}"
        case(n, {"t.gcode": prusa_with([thumb_block(png_bytes(im), *size)])}, "t.gcode")
    # palettes
    for colors in (2, 4, 13, 16, 17, 256):
        im = pil_image("RGB", 120, 90, colors).quantize(colors)
        case(f"thumb-p{colors}", {"t.gcode": prusa_with([thumb_block(png_bytes(im), 120, 90)])}, "t.gcode")
    imp = pil_image("RGB", 80, 80, 9).quantize(8)
    case("thumb-p-trns-int", {"t.gcode": prusa_with([thumb_block(png_bytes(imp, transparency=3), 80, 80)])},
         "t.gcode")
    case("thumb-p-trns-bytes", {"t.gcode": prusa_with([thumb_block(png_bytes(imp, transparency=bytes(range(0, 256, 32))), 80, 80)])},
         "t.gcode")
    case("thumb-rgb-trns", {"t.gcode": prusa_with([thumb_block(png_bytes(pil_image("RGB", 70, 50, 2), transparency=(10, 20, 30)), 70, 50)])},
         "t.gcode")
    case("thumb-l-trns", {"t.gcode": prusa_with([thumb_block(png_bytes(pil_image("L", 70, 50, 2), transparency=7), 70, 50)])},
         "t.gcode")
    # hand-made PNGs: depths, filters, chunks
    r = random.Random(7)
    def rows(w, h, bpr):
        return [bytes(r.randrange(256) for _ in range(bpr)) for _ in range(h)]
    case("thumb-rgb16", {"t.gcode": prusa_with([thumb_block(raw_png(40, 30, 16, 2, rows(40, 30, 240)), 40, 30)])}, "t.gcode")
    case("thumb-rgba16", {"t.gcode": prusa_with([thumb_block(raw_png(40, 30, 16, 6, rows(40, 30, 320)), 40, 30)])}, "t.gcode")
    case("thumb-la16", {"t.gcode": prusa_with([thumb_block(raw_png(40, 30, 16, 4, rows(40, 30, 160)), 40, 30)])}, "t.gcode")
    case("thumb-l2", {"t.gcode": prusa_with([thumb_block(raw_png(41, 30, 2, 0, rows(41, 30, 11)), 41, 30)])}, "t.gcode")
    case("thumb-l4", {"t.gcode": prusa_with([thumb_block(raw_png(41, 30, 4, 0, rows(41, 30, 21), trns=b"\x00\x05"), 41, 30)])}, "t.gcode")
    pal = bytes(r.randrange(256) for _ in range(3 * 4))
    case("thumb-p2bit", {"t.gcode": prusa_with([thumb_block(raw_png(43, 37, 2, 3, rows(43, 37, 11), palette=pal), 43, 37)])}, "t.gcode")
    pal16 = bytes(r.randrange(256) for _ in range(3 * 16))
    case("thumb-p4bit-short-trns", {"t.gcode": prusa_with([thumb_block(raw_png(43, 37, 4, 3, rows(43, 37, 22), palette=pal16, trns=b"\xff\x00\x80"), 43, 37)])}, "t.gcode")
    case("thumb-p-simple-trns-nl", {"t.gcode": prusa_with([thumb_block(raw_png(43, 37, 4, 3, rows(43, 37, 22), palette=pal16, trns=b"\xff\xff\x00\xff\n"), 43, 37)])},
         "t.gcode", note="the _simple_palette regex's $ before a final newline")
    case("thumb-filters", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), filt=1, idat_split=97), 50, 40)])}, "t.gcode")
    case("thumb-chunks", {"t.gcode": prusa_with([thumb_block(raw_png(
        50, 40, 8, 6, rows(50, 40, 200), extra=[(b"gAMA", struct.pack(">I", 45455)), (b"sRGB", b"\0"),
                                               (b"pHYs", struct.pack(">IIB", 2835, 2835, 1)), (b"tEXt", b"Software\0test"),
                                               (b"bKGD", b"\0\0\0\0\0\0"), (b"prVt", b"private")],
        after=[(b"tEXt", b"Comment\0after"), (b"tIME", b"\x07\xea\x0b\x1c\x0c\0\0")]), 50, 40)])}, "t.gcode")
    case("thumb-iccp", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), iccp=b"fake icc profile " * 40), 50, 40)])}, "t.gcode",
         note="the ICC profile goes into the miniature")
    case("thumb-iccp-broken", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), extra=[(b"iCCP", b"x\0\0notzlib")]), 50, 40)])}, "t.gcode",
         note="a broken profile is no profile")
    case("thumb-iccp-after-idat", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), after=[(b"iCCP", b"late\0\0" + zlib.compress(b"late profile"))]), 50, 40)])},
         "t.gcode", note="load_end reads it into the same info")
    case("thumb-no-iend", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), no_iend=True), 50, 40)])}, "t.gcode")
    case("thumb-interlaced", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), interlace=1), 50, 40)])}, "t.gcode",
         note="interlaced: left to metadata.py")
    case("thumb-bad-crc", {"t.gcode": prusa_with([thumb_block(raw_png(50, 40, 8, 2, rows(50, 40, 150), extra=[(b"gAMA", b"\0\0\xb1\x8f")], bad_crc=b"gAMA"), 50, 40)])}, "t.gcode",
         note="a bad CRC: left to metadata.py")
    good = png_bytes(pil_image("RGB", 64, 64, 11))
    case("thumb-truncated-png", {"t.gcode": prusa_with([thumb_block(good[:len(good) // 2], 64, 64)])}, "t.gcode")
    case("thumb-not-an-image", {"t.gcode": prusa_with([thumb_block(b"hello, this is not an image" * 3, 64, 64)])}, "t.gcode")
    case("thumb-gif", {"t.gcode": prusa_with([thumb_block(b"GIF89a" + bytes(40), 64, 64)])}, "t.gcode")
    # JPEG and QOI
    case("thumb-jpg", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("RGB", 300, 300, 21), quality=85), 300, 300, "JPG")])}, "t.gcode")
    case("thumb-jpg-gray-prog", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("L", 240, 180, 22), progressive=True), 240, 180, "JPG")])}, "t.gcode")
    case("thumb-jpg-icc", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("RGB", 130, 90, 23), icc_profile=b"jpeg icc " * 100), 130, 90, "jpg")])}, "t.gcode")
    case("thumb-jpg-odd", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("RGB", 301, 77, 24), subsampling=0), 301, 77, "JPG")])}, "t.gcode")
    case("thumb-jpg-small", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("RGB", 50, 40, 25)), 50, 40, "JPG")])}, "t.gcode")
    case("thumb-jpg-big", {"t.gcode": prusa_with([thumb_block(jpeg_bytes(pil_image("RGB", 800, 600, 26)), 800, 600, "JPG")])}, "t.gcode")
    j = jpeg_bytes(pil_image("RGB", 120, 120, 27))
    case("thumb-jpg-truncated", {"t.gcode": prusa_with([thumb_block(j[:len(j) * 2 // 3], 120, 120, "JPG")])}, "t.gcode")
    case("thumb-jpg-no-eoi", {"t.gcode": prusa_with([thumb_block(j[:-2], 120, 120, "JPG")])}, "t.gcode")
    case("thumb-qoi-rgba", {"t.gcode": prusa_with([thumb_block(qoi_bytes(pil_image("RGBA", 220, 124, 28)), 220, 124, "QOI")])}, "t.gcode")
    case("thumb-qoi-rgb", {"t.gcode": prusa_with([thumb_block(qoi_bytes(pil_image("RGB", 100, 100, 29)), 100, 100, "QOI"),
                                                   thumb_block(qoi_bytes(pil_image("RGB", 16, 16, 30)), 16, 16, "QOI")])}, "t.gcode")
    case("thumb-qoi-is-png", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48, "QOI")])}, "t.gcode",
         note="a thumbnail_QOI block with PNG data: Pillow opens what it is")
    q = qoi_bytes(pil_image("RGBA", 60, 60, 31))
    case("thumb-qoi-truncated", {"t.gcode": prusa_with([thumb_block(q[:len(q) // 3], 60, 60, "QOI")])}, "t.gcode")
    # the blocks themselves
    case("thumb-size-mismatch", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48, size=5)])}, "t.gcode")
    case("thumb-bad-header", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48).replace("48x48 ", "48x48x2 ")])}, "t.gcode")
    case("thumb-unsupported-ext", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48, "BMP"), thumb_block(rgba300, 300, 300)])}, "t.gcode")
    case("thumb-crlf", {"t.gcode": prusa_with([thumb_block(rgba300, 300, 300, crlf=True)])}, "t.gcode")
    case("thumb-bad-padding", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48).replace("=", "")])}, "t.gcode",
         note="base64 'Incorrect padding' outside any try: exit 255")
    case("thumb-bad-padding-qoi", {"t.gcode": prusa_with([thumb_block(qoi_bytes(pil_image("RGB", 10, 10, 1)), 10, 10, "QOI").replace("=", "")])}, "t.gcode")
    case("thumb-dupe-names", {"t.gcode": prusa_with([thumb_block(rgba300, 300, 300), thumb_block(png_bytes(pil_image("RGB", 300, 300, 40)), 300, 300)])}, "t.gcode",
         note="the second overwrites the first; both are listed")
    case("thumb-size-tie", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48), thumb_block(rgba48, 49, 49)])}, "t.gcode")
    case("thumb-huge-dims", {"t.gcode": prusa_with([thumb_block(rgba48, 10**25, 7)])}, "t.gcode",
         note="Python ints in the file name and JSON")
    case("thumb-unicode-in-block", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48).replace("; thumbnail end", "; éé\n; thumbnail end")])}, "t.gcode",
         note=r"\w takes Unicode letters; the size check counts characters")
    case("thumb-thumbs-is-file", {"t.gcode": prusa_with([thumb_block(rgba48, 48, 48)]), ".thumbs": "not a dir"}, "t.gcode",
         note="open() fails: exit 255")
    case("thumb-bambu", {"b.gcode": bambu_file(thumbs=thumb_block(rgba300, 300, 300))}, "b.gcode")
    case("thumb-cura", {"c.gcode": cura_file(thumbs=thumb_block(rgba300, 300, 300))}, "c.gcode")
    case("thumb-slic3rpe-none", {"s.gcode": prusa_file("Slic3r Prusa Edition 1.41.3", thumbs=thumb_block(rgba48, 48, 48))}, "s.gcode")
    case("thumb-subdir", {"sub/dir/t.gcode": prusa_with([thumb_block(rgba300, 300, 300)])}, "sub/dir/t.gcode")
    case("thumb-dotted-name", {"my.part.v2.gcode": prusa_with([thumb_block(rgba48, 48, 48)])}, "my.part.v2.gcode")


def make_ufp(gcode, thumb=None, method=zipfile.ZIP_DEFLATED, model_name="/3D/model.gcode"):
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w", method) as z:
        z.writestr("[Content_Types].xml", "<Types/>")
        z.writestr(model_name, gcode)
        if thumb is not None:
            z.writestr("/Metadata/thumbnail.png", thumb)
    return b.getvalue()


def add_ufp():
    thumb = png_bytes(pil_image("RGBA", 300, 300, 50))
    case("ufp-cura", {"u.ufp": make_ufp(cura_file(), thumb)}, "u.gcode", ufp="u.ufp")
    case("ufp-cura-rgb", {"u.ufp": make_ufp(cura_file(), png_bytes(pil_image("RGB", 200, 150, 51)))}, "u.gcode", ufp="u.ufp")
    case("ufp-stored", {"u.ufp": make_ufp(cura_file(), thumb, zipfile.ZIP_STORED)}, "u.gcode", ufp="u.ufp")
    case("ufp-no-thumb", {"u.ufp": make_ufp(cura_file())}, "u.gcode", ufp="u.ufp")
    case("ufp-prusa-inside", {"u.ufp": make_ufp(prusa_file(), thumb)}, "u.gcode", ufp="u.ufp",
         note="only Cura reads the UFP thumbnail")
    case("ufp-no-model", {"u.ufp": make_ufp(cura_file(), thumb, model_name="model.gcode")}, "u.gcode", ufp="u.ufp")
    case("ufp-not-zip", {"u.ufp": b"not a zip file at all"}, "u.gcode", ufp="u.ufp")
    case("ufp-missing", {}, "u.gcode", ufp="u.ufp")
    bad = bytearray(make_ufp(cura_file(), thumb, zipfile.ZIP_STORED))
    i = bad.find(b"Generated with")
    bad[i] ^= 1
    case("ufp-bad-crc", {"u.ufp": bytes(bad)}, "u.gcode", ufp="u.ufp")


def add_external(path):
    if not os.path.isfile(path):
        return
    for line in open(path):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        sha, name, url = line.split(None, 2)
        src = os.path.join(GCODES, urllib.parse.unquote(url.rsplit("/", 1)[-1]))
        if not os.path.isfile(src):
            print("missing:", src, file=sys.stderr)
            continue
        with open(src, "rb") as f:
            data = f.read()
        if hashlib.sha256(data).hexdigest() != sha:
            print("changed (skipped):", src, file=sys.stderr)
            continue
        base = os.path.basename(src)
        case("ext-" + name, {base: data}, base)
        case("ext-" + name + "-objects", {base: data}, base, check_objects=True)


def write():
    if os.path.isdir(GEN):
        shutil.rmtree(GEN)
    os.makedirs(GEN)
    for name, (files, meta) in CASES.items():
        d = os.path.join(GEN, name)
        os.makedirs(d)
        for rel, data in files.items():
            p = os.path.join(d, rel)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            with open(p, "wb") as f:
                f.write(data.encode() if isinstance(data, str) else data)
            # a fixed mtime (with nanoseconds): the same "modified"
            os.utime(p, ns=(1796058004883069123, 1796058004883069123))
        with open(os.path.join(d, "case.json"), "w") as f:
            json.dump(meta, f)
    print(f"{len(CASES)} cases in {GEN}")


def main():
    random.seed(1)
    add_slicers()
    add_edges()
    add_thumbs()
    add_ufp()
    if "--no-external" not in sys.argv:
        add_external(os.path.join(HERE, "corpus", "external.txt"))
    write()


if __name__ == "__main__":
    main()
