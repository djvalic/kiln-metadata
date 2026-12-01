//! metadata.py's slicer classes (BaseSlicer and its subclasses) and the
//! regex helpers they use, in metadata.py's order. Each method names the
//! Python it ports.

use crate::py::{self, Int, Value};
use crate::pyre::{self, Flags, Regex, MULTILINE, MULTILINE_DOTALL, NOFLAGS};
use crate::{Fail, log, log_root};

/// metadata.py READ_SIZE
pub const READ_SIZE: usize = 1024 * 1024;

fn re(p: &str, f: Flags) -> Regex {
    Regex::new(p, f).unwrap_or_else(|e| panic!("pattern {p:?}: {e}"))
}

fn search<'t>(p: &str, data: &'t str) -> Option<pyre::Captures<'t>> {
    re(p, NOFLAGS).search(data)
}

/// re.findall(pattern, data) for a pattern with one group, or with none
/// (the whole match); None for more groups (a list of tuples, which every
/// caller turns into its "except" branch)
fn findall<'t>(p: &str, data: &'t str) -> Option<Vec<&'t str>> {
    let r = re(p, NOFLAGS);
    let g = r.groups();
    if g > 1 {
        return if r.search(data).is_some() { None } else { Some(Vec::new()) };
    }
    Some(r.find_iter(data).map(|c| if g == 1 { c.get_or_empty(1) } else { c.group0() }).collect())
}

const F: &str = r"([0-9]*\.?[0-9]+)";

/// regex_find_floats
pub fn find_floats(pattern: &str, data: &str) -> Vec<f64> {
    let p = pattern.replace("(%F)", F);
    match findall(&p, data) {
        Some(m) => m.iter().map(|h| py::float(h)).collect::<Option<Vec<f64>>>().unwrap_or_default(),
        None => Vec::new(),
    }
}

/// regex_find_ints
pub fn find_ints(pattern: &str, data: &str) -> Vec<Int> {
    let p = pattern.replace("(%D)", "([0-9]+)");
    match findall(&p, data) {
        Some(m) => m.iter().map(|h| Int::parse(h)).collect::<Option<Vec<Int>>>().unwrap_or_default(),
        None => Vec::new(),
    }
}

/// regex_find_strings
pub fn find_strings(pattern: &str, separators: &str, data: &str) -> Vec<String> {
    let p = pattern.replace("(%S)", "(.*)");
    let Some(m) = search(&p, data) else { return Vec::new() };
    let Some(g1) = m.get(1).filter(|s| !s.is_empty()) else { return Vec::new() };
    let seps = pyre::escape(separators);
    let inner = re(&format!(r#"\s*(")(?:\\"|[^"])*"\s*|[^{seps}]+"#), NOFLAGS);
    let mut out = Vec::new();
    for c in inner.find_iter(g1) {
        let mut val = kiln_py::strip(c.group0()).to_string();
        if let Some(sep) = c.get(1) {
            // val[1:-1].replace(rf'\{sep}', sep).strip()
            let mut chars = val.chars();
            chars.next();
            chars.next_back();
            val = kiln_py::strip(&chars.as_str().replace(&format!("\\{sep}"), sep)).to_string();
        }
        if !val.is_empty() {
            out.push(val);
        }
    }
    out
}

/// regex_find_float
pub fn find_float(pattern: &str, data: &str) -> Option<f64> {
    let p = pattern.replace("(%F)", F);
    let m = search(&p, data)?;
    py::float(m.get(1)?)
}

/// regex_find_int
pub fn find_int(pattern: &str, data: &str) -> Option<Int> {
    let p = pattern.replace("(%D)", "([0-9]+)");
    let m = search(&p, data)?;
    Int::parse(m.get(1)?)
}

/// regex_find_string
pub fn find_string(pattern: &str, data: &str) -> Option<String> {
    let p = pattern.replace("(%S)", "(.*)");
    let m = search(&p, data)?;
    // match.group(1).strip('"'); (.*) always takes part
    Some(m.get(1).unwrap_or("").trim_matches('"').to_string())
}

/// min(list) / max(list) of floats: the first of the smallest/largest
fn fmin(v: &[f64]) -> Option<f64> {
    let mut it = v.iter().copied();
    let mut m = it.next()?;
    for x in it {
        if x < m {
            m = x;
        }
    }
    Some(m)
}

fn fmax(v: &[f64]) -> Option<f64> {
    let mut it = v.iter().copied();
    let mut m = it.next()?;
    for x in it {
        if x > m {
            m = x;
        }
    }
    Some(m)
}

/// regex_find_min_float
pub fn find_min_float(pattern: &str, data: &str) -> Option<f64> {
    fmin(&find_floats(pattern, data))
}

/// regex_find_max_float
pub fn find_max_float(pattern: &str, data: &str) -> Option<f64> {
    fmax(&find_floats(pattern, data))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    PrusaSlicer,
    Slic3rPE,
    Slic3r,
    BambuStudio,
    Cura,
    Simplify3D,
    KISSlicer,
    IdeaMaker,
    IceSL,
    KiriMoto,
}

impl Kind {
    /// isinstance(slicer, PrusaSlicer)
    pub fn is_prusa(self) -> bool {
        matches!(self, Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r | Kind::BambuStudio)
    }
}

/// SlicerType.registered_slicers: children before their parents
const REGISTERED: [Kind; 10] = [
    Kind::Slic3rPE,
    Kind::Slic3r,
    Kind::BambuStudio,
    Kind::PrusaSlicer,
    Kind::Cura,
    Kind::Simplify3D,
    Kind::KISSlicer,
    Kind::IdeaMaker,
    Kind::IceSL,
    Kind::KiriMoto,
];

/// The file's text as BaseSlicer holds it: data = header + tail
pub struct Text {
    pub data: String,
    /// bytes of `header` (the first READ_SIZE bytes, decoded)
    pub header_len: usize,
    /// data[:READ_SIZE] and data[-READ_SIZE:] (characters) as byte ranges
    pub header_end: usize,
    pub footer_start: usize,
}

impl Text {
    pub fn new(header: String, tail: String) -> Text {
        let header_len = header.len();
        let mut data = header;
        data.push_str(&tail);
        let header_end = data.char_indices().nth(READ_SIZE).map_or(data.len(), |(i, _)| i);
        let footer_start = if data.len() <= READ_SIZE {
            // fewer bytes than READ_SIZE: fewer characters too
            0
        } else {
            data.char_indices().rev().nth(READ_SIZE - 1).map_or(0, |(i, _)| i)
        };
        Text { data, header_len, header_end, footer_start }
    }
}

pub struct Slicer {
    pub kind: Kind,
    pub name: String,
    pub version: String,
    pub path: String,
    pub size: u64,
    pub text: Text,
    layer_height: Option<f64>,
    pub has_m486_objects: bool,
}

pub type R<T> = Result<T, Fail>;

impl Slicer {
    /// BaseSlicer.from_file's identification over the registered slicers
    pub fn identify(path: &str, size: u64, text: Text) -> R<Slicer> {
        let header = &text.data[..text.header_len];
        let mut found = None;
        for k in REGISTERED {
            if let Some((n, v)) = identify(k, header)? {
                found = Some((k, n, v));
                break;
            }
        }
        let (kind, name, version) = found.unwrap_or((Kind::Unknown, "Unknown".into(), "?".into()));
        Ok(Slicer { kind, name, version, path: path.to_string(), size, text, layer_height: None, has_m486_objects: false })
    }

    pub fn header_data(&self) -> &str {
        &self.text.data[..self.text.header_end]
    }

    pub fn footer_data(&self) -> &str {
        &self.text.data[self.text.footer_start..]
    }

    pub fn file_data(&self) -> &str {
        &self.text.data
    }

    /// PrusaSlicer.config_data (BambuStudio's: the header)
    fn config_data(&self) -> &str {
        if self.kind == Kind::BambuStudio { self.header_data() } else { self.footer_data() }
    }

    /// BaseSlicer._check_has_objects
    fn check_has_objects(&mut self, pattern: Option<&str>) -> bool {
        let data = self.header_data();
        if let Some(m) = search(r"\n((DEFINE_OBJECT)|(EXCLUDE_OBJECT_DEFINE)) NAME=", data) {
            let fname = py::basename(&self.path);
            log(&format!("File '{fname}' currently supports cancellation, processing aborted"));
            if m.get(1).unwrap_or("").starts_with("DEFINE_OBJECT") {
                log("Legacy object processing detected.  This is not compatible with official versions of Klipper.");
            }
            return false;
        }
        let mut patterns = vec![r"\nM486"];
        patterns.extend(pattern);
        for p in patterns {
            if search(p, data).is_some() {
                self.has_m486_objects = p == r"\nM486";
                return true;
            }
        }
        false
    }

    /// has_objects (BaseSlicer, PrusaSlicer, Cura, IdeaMaker)
    pub fn has_objects(&mut self) -> bool {
        let p = match self.kind {
            k if k.is_prusa() => Some(r"\n; printing object"),
            Kind::Cura => Some(r"\n;MESH:"),
            Kind::IdeaMaker => Some(r"\n;PRINTING:"),
            _ => None,
        };
        self.check_has_objects(p)
    }

    /// BaseSlicer.check_gcode_processor (PPC_REGEX only: other processors
    /// are left to metadata.py): the match's "version" group
    pub fn check_gcode_processor(&self, regex: &str, location: &str) -> Option<Option<String>> {
        let data = if location == "header" { self.header_data() } else { self.footer_data() };
        let r = re(regex, MULTILINE);
        let m = r.search(data)?;
        Some(r.group_index("version").and_then(|g| m.get(g)).map(str::to_string))
    }

    /// BaseSlicer.run_parsers: every parse_ method in BaseSlicer's order;
    /// None results are left out
    pub fn run_parsers(&mut self) -> R<Vec<(String, Value)>> {
        let mut out = Vec::new();
        macro_rules! field {
            ($name:literal, $v:expr) => {
                if let Some(v) = $v {
                    out.push(($name.to_string(), v));
                }
            };
        }
        let f = |x: Option<f64>| x.map(Value::Float);
        let i = |x: Option<Int>| x.map(Value::Int);
        let s = |x: Option<String>| x.map(Value::Str);
        let sl = |x: Option<Vec<String>>| x.map(|v| Value::List(v.into_iter().map(Value::Str).collect()));
        let il = |x: Option<Vec<Int>>| x.map(|v| Value::List(v.into_iter().map(Value::Int).collect()));
        let fl = |x: Option<Vec<f64>>| x.map(|v| Value::List(v.into_iter().map(Value::Float).collect()));
        field!("gcode_start_byte", i(self.gcode_start_byte()));
        field!("gcode_end_byte", i(self.gcode_end_byte()));
        field!("layer_count", i(self.layer_count()));
        field!("object_height", f(self.object_height()));
        field!("estimated_time", self.estimated_time());
        field!("nozzle_diameter", f(self.nozzle_diameter()));
        field!("layer_height", f(self.parse_layer_height()));
        field!("first_layer_height", f(self.first_layer_height()));
        field!("first_layer_extr_temp", f(self.first_layer_extr_temp()));
        field!("first_layer_bed_temp", f(self.first_layer_bed_temp()));
        field!("chamber_temp", f(self.chamber_temp()));
        field!("filament_name", s(self.filament_name()));
        field!("filament_type", s(self.filament_type()));
        field!("filament_colors", sl(self.filament_colors()));
        field!("filament_change_count", i(self.filament_change_count()));
        field!("extruder_colors", sl(self.extruder_colors()));
        field!("filament_temps", il(self.filament_temps()));
        field!("referenced_tools", il(self.referenced_tools()));
        field!("mmu_print", i(self.mmu_print()));
        field!("filament_total", f(self.filament_total()));
        field!("filament_weight_total", self.filament_weight_total()?);
        field!("filament_weights", fl(self.filament_weights()));
        field!("printer_vendor", s(self.printer_vendor()));
        field!("printer_model", s(self.printer_model()));
        field!("printer_variant", s(self.printer_variant()));
        field!("profile_version", s(self.profile_version()));
        field!("thumbnails", crate::thumbs::parse_thumbnails(self)?);
        Ok(out)
    }

    /// BaseSlicer.parse_gcode_start_byte
    fn gcode_start_byte(&self) -> Option<Int> {
        let m = search(r"\n[MG]\d+\s.*\n", self.header_data())?;
        // len(self.header_data[:m.start()].encode())
        Some(Int::small(m.start() as i64))
    }

    /// BaseSlicer.parse_gcode_end_byte
    fn gcode_end_byte(&self) -> Option<Int> {
        let rev: String = self.footer_data().chars().rev().collect();
        let m = search(r"\n.*\s\d+[MG]\n", &rev)?;
        Some(Int::small(self.size as i64 - m.start() as i64))
    }

    fn layer_count(&self) -> Option<Int> {
        match self.kind {
            // PrusaSlicer.parse_layer_count
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                find_int(r"; total layers count = (%D)", self.config_data())
            }
            // BambuStudio.parse_layer_count
            Kind::BambuStudio => find_int(r"; total layer number: (%D)", self.config_data()),
            // Cura.parse_layer_count
            Kind::Cura => find_int(r";LAYER_COUNT\:(%D)", self.header_data()),
            // IceSL.parse_layer_count
            Kind::IceSL => find_int(r";\slayer_count\s:\s+(%D)", self.header_data()),
            // KiriMoto.parse_layer_count
            Kind::KiriMoto => {
                let m = findall(r";; --- layer (\d+) \(.+", self.footer_data())?;
                let last = m.last()?;
                Int::parse(last).map(|n| n.mul_add(1, &Int::small(1)))
            }
            _ => None,
        }
    }

    fn object_height(&self) -> Option<f64> {
        match self.kind {
            // UnknownSlicer / Simplify3D .parse_object_height
            Kind::Unknown | Kind::Simplify3D => find_max_float(r"G1\sZ(%F)\s", self.footer_data()),
            // PrusaSlicer.parse_object_height
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                let m = findall(r";BEFORE_LAYER_CHANGE\n(?:.*\n)?;(\d+\.?\d*)", self.footer_data())
                    .unwrap_or_default();
                if !m.is_empty()
                    && let Some(v) = m.iter().map(|x| py::float(x)).collect::<Option<Vec<f64>>>()
                {
                    return fmax(&v);
                }
                find_max_float(r"G1\sZ(%F)\sF", self.footer_data())
            }
            // BambuStudio.parse_object_height
            Kind::BambuStudio => find_float(r"; max_z_height: (%F)", self.config_data()),
            // Cura.parse_object_height
            Kind::Cura => find_float(r";MAXZ:(%F)", self.header_data()),
            // KISSlicer.parse_object_height
            Kind::KISSlicer => find_max_float(r";\sEND_LAYER_OBJECT\sz=(%F)", self.footer_data()),
            // IdeaMaker.parse_object_height
            Kind::IdeaMaker => find_float(r";Bounding Box:(?:\s+(%F))+", self.header_data()),
            // IceSL.parse_object_height
            Kind::IceSL => find_float(r";\sprint_height_mm\s:\s+(%F)", self.header_data()),
            // KiriMoto.parse_object_height
            Kind::KiriMoto => find_max_float(r"G1 Z(%F) (?:; z-hop end|F\d+\n)", self.footer_data()),
        }
    }

    /// The estimate: an int or a float, as each slicer's method returns it
    fn estimated_time(&self) -> Option<Value> {
        match self.kind {
            // PrusaSlicer.parse_estimated_time (Kiln patch 0011: the line
            // must start with "; estimated printing time")
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::BambuStudio => {
                let m = re(r"^;\sestimated\sprinting\stime.*", MULTILINE).search(self.config_data())?;
                let pats = [(r"(\d+)d", 24 * 60 * 60), (r"(\d+)h", 60 * 60), (r"(\d+)m", 60), (r"(\d+)s", 1)];
                time_sum(m.group0(), &pats).map(Value::Int)
            }
            // Slic3r.parse_estimated_time
            Kind::Slic3r => None,
            // Cura.parse_estimated_time
            Kind::Cura => find_max_float(r";TIME:(%F)", self.header_data()).map(Value::Float),
            // Simplify3D.parse_estimated_time
            Kind::Simplify3D => {
                let m = search(r";\s+Build (t|T)ime:.*", self.footer_data())?;
                let pats = [(r"(\d+)\shours?", 60 * 60), (r"(\d+)\smin", 60), (r"(\d+)\ssec", 1)];
                time_sum(m.group0(), &pats).map(Value::Int)
            }
            // KISSlicer.parse_estimated_time
            Kind::KISSlicer => {
                let t = find_float(r";\sCalculated.*Build\sTime:\s(%F)\sminutes", self.footer_data())?;
                Some(Value::Float(kiln_py::round_ndigits(t * 60.0, 2)))
            }
            // IdeaMaker.parse_estimated_time
            Kind::IdeaMaker => find_float(r";Print\sTime:\s(%F)", self.footer_data()).map(Value::Float),
            // IceSL.parse_estimated_time
            Kind::IceSL => find_float(r";\sestimated_print_time_s\s:\s+(%F)", self.header_data()).map(Value::Float),
            // KiriMoto.parse_estimated_time (regex_find_int)
            Kind::KiriMoto => find_int(r"; --- print time: (%D)s", self.footer_data()).map(Value::Int),
            Kind::Unknown => None,
        }
    }

    fn nozzle_diameter(&self) -> Option<f64> {
        match self.kind {
            k if k.is_prusa() => find_float(r";\snozzle_diameter\s=\s(%F)", self.config_data()),
            Kind::Cura => find_float(r";Nozzle\sdiameter\s=\s(%F)", self.header_data()),
            Kind::Simplify3D => {
                find_float(r";\s+(?:extruderDiameter|nozzleDiameter),(%F)", self.header_data())
            }
            Kind::IdeaMaker => find_float(r";Dimension:(?:\s\d+\.\d+){3}\s(%F)", self.header_data()),
            Kind::IceSL => find_float(r";\snozzle_diameter_mm_0\s:\s+(%F)", self.header_data()),
            _ => None,
        }
    }

    /// parse_layer_height: also sets self.layer_height where the Python
    /// does
    fn parse_layer_height(&mut self) -> Option<f64> {
        let v = match self.kind {
            k if k.is_prusa() => find_float(r"; layer_height = (%F)", self.config_data()),
            Kind::Cura => find_float(r";Layer\sheight:\s(%F)", self.header_data()),
            Kind::Simplify3D => find_float(r";\s+layerHeight,(%F)", self.header_data()),
            Kind::KISSlicer => find_float(r";\s+max_layer_thickness_mm\s=\s(%F)", self.header_data()),
            // IdeaMaker.parse_layer_height does not set self.layer_height
            Kind::IdeaMaker => return find_float(r";LAYER:1\s*.*\s*;HEIGHT:(%F)", self.header_data()),
            Kind::IceSL => find_float(r";\sz_layer_height_mm\s:\s+(%F)", self.header_data()),
            Kind::KiriMoto => find_float(r"; sliceHeight = (%F)", self.header_data()),
            Kind::Unknown => return None,
            _ => unreachable!(),
        };
        self.layer_height = v;
        v
    }

    fn first_layer_height(&self) -> Option<f64> {
        match self.kind {
            Kind::Unknown | Kind::Simplify3D => find_min_float(r"G1\sZ(%F)\s", self.header_data()),
            // PrusaSlicer.parse_first_layer_height
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                if let Some(pct) = find_float(r"; first_layer_height = (%F)%", self.config_data()) {
                    let lh = self.layer_height?;
                    return Some(kiln_py::round_ndigits(pct / 100.0 * lh, 6));
                }
                find_float(r"; first_layer_height = (%F)", self.config_data())
            }
            Kind::BambuStudio => find_float(r"; initial_layer_print_height = (%F)", self.config_data()),
            Kind::Cura => find_float(r";MINZ:(%F)", self.header_data()),
            Kind::KISSlicer => find_float(r";\s+first_layer_thickness_mm\s=\s(%F)", self.header_data()),
            Kind::IdeaMaker => find_float(r";LAYER:0\s*.*\s*;HEIGHT:(%F)", self.header_data()),
            Kind::IceSL => find_float(r";\sz_layer_height_first_layer_mm\s:\s+(%F)", self.header_data()),
            Kind::KiriMoto => find_float(r"; firstSliceHeight = (%F)", self.header_data()),
        }
    }

    fn first_layer_extr_temp(&self) -> Option<f64> {
        match self.kind {
            Kind::Unknown | Kind::Cura => find_float(r"M109 S(%F)", self.header_data()),
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                find_float(r"; first_layer_temperature = (%F)", self.config_data())
            }
            Kind::BambuStudio => find_float(r"; nozzle_temperature_initial_layer = (%F)", self.config_data()),
            Kind::Simplify3D => {
                if self.is_v5() { self.s3d_temp_v5("extruder") } else { self.s3d_temp("Extruder 1") }
            }
            Kind::KISSlicer => find_float(r"; first_layer_C = (%F)", self.header_data()),
            Kind::IdeaMaker => find_float(r"M109 T0 S(%F)", self.header_data()),
            Kind::IceSL => find_float(r";\sextruder_temp_degree_c_0\s:\s+(%F)", self.header_data()),
            Kind::KiriMoto => find_float(r"; firstLayerNozzleTemp = (%F)", self.header_data()),
        }
    }

    fn first_layer_bed_temp(&self) -> Option<f64> {
        match self.kind {
            Kind::Unknown | Kind::Cura | Kind::IdeaMaker => find_float(r"M190 S(%F)", self.header_data()),
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                find_float(r"; first_layer_bed_temperature = (%F)", self.config_data())
            }
            Kind::BambuStudio => find_float(r"; hot_plate_temp_initial_layer = (%F)", self.config_data()),
            Kind::Simplify3D => {
                if self.is_v5() { self.s3d_temp_v5("platform") } else { self.s3d_temp("Heated Bed") }
            }
            Kind::KISSlicer => find_float(r"; bed_C = (%F)", self.header_data()),
            Kind::IceSL => find_float(r";\sbed_temp_degree_c\s:\s+(%F)", self.header_data()),
            Kind::KiriMoto => find_float(r"; firstLayerBedTemp = (%F)", self.header_data()),
        }
    }

    fn chamber_temp(&self) -> Option<f64> {
        match self.kind {
            Kind::Unknown | Kind::Cura | Kind::IdeaMaker => find_float(r"M191 S(%F)", self.header_data()),
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                find_float(r"; chamber_temperature = (%F)", self.config_data())
            }
            Kind::BambuStudio => find_float(r"; chamber_temperatures = (%F)", self.config_data()),
            Kind::KISSlicer => find_float(r"; chamber_C = (%F)", self.header_data()),
            Kind::IceSL => find_float(r";\schamber_temp_degree_c\s:\s+(%F)", self.header_data()),
            _ => None,
        }
    }

    /// PrusaSlicer.parse_filament_type / parse_filament_name: one name, or
    /// json.dumps of the list
    fn prusa_names(&self, key: &str) -> Option<String> {
        let r = find_strings(&format!(r";\s{key}\s=\s(%S)"), ",;", self.config_data());
        match r.len() {
            0 => None,
            1 => r.into_iter().next(),
            _ => {
                let mut s = String::new();
                let v = Value::List(r.into_iter().map(Value::Str).collect());
                py::json_dumps(&mut s, &v).expect("strings only");
                Some(s)
            }
        }
    }

    fn filament_name(&self) -> Option<String> {
        match self.kind {
            k if k.is_prusa() => self.prusa_names("filament_settings_id"),
            Kind::Cura => find_string(r";Filament\sname\s=\s(%S)", self.header_data()),
            Kind::Simplify3D => find_string(r";\s+printMaterial,(%S)", self.header_data()),
            // IdeaMaker: `a or b` (an empty first string falls through)
            Kind::IdeaMaker => find_string(r";Filament\sName\s.\d:\s(%S)", self.header_data())
                .filter(|s| !s.is_empty())
                .or_else(|| find_string(r";Filament\sname\s=\s(%S)", self.header_data())),
            Kind::IceSL => find_string(r";\sfilament_name\s:\s+(%S)", self.header_data()),
            _ => None,
        }
    }

    fn filament_type(&self) -> Option<String> {
        match self.kind {
            k if k.is_prusa() => self.prusa_names("filament_type"),
            Kind::Cura => find_string(r";Filament\stype\s=\s(%S)", self.header_data()),
            Kind::Simplify3D => find_string(r";\s+makerBotModelMaterial,(%S)", self.footer_data()),
            Kind::IdeaMaker => find_string(r";Filament\sType\s.\d:\s(%S)", self.header_data())
                .filter(|s| !s.is_empty())
                .or_else(|| find_string(r";Filament\stype\s=\s(%S)", self.header_data())),
            Kind::IceSL => find_string(r";\sfilament_type\s:\s+(%S)", self.header_data()),
            _ => None,
        }
    }

    /// PrusaSlicer.parse_filament_colors: the list, even when empty
    fn filament_colors(&self) -> Option<Vec<String>> {
        self.kind.is_prusa().then(|| find_strings(r";\sfilament_colour\s=\s(%S)", ",;", self.config_data()))
    }

    /// PrusaSlicer.parse_filament_change_count
    fn filament_change_count(&self) -> Option<Int> {
        if !self.kind.is_prusa() {
            return None;
        }
        find_int(r"; total toolchanges = (%D)", self.config_data())
            .or_else(|| find_int(r"; total filament change = (%D)", self.config_data()))
    }

    /// PrusaSlicer.parse_extruder_colors
    fn extruder_colors(&self) -> Option<Vec<String>> {
        self.kind.is_prusa().then(|| find_strings(r";\sextruder_colour\s=\s(%S)", ",;", self.config_data()))
    }

    /// [int(t) for t in strings]; None on a ValueError
    fn ints(v: Vec<String>) -> Option<Vec<Int>> {
        v.iter().map(|t| Int::parse(t)).collect()
    }

    /// PrusaSlicer.parse_filament_temps
    fn filament_temps(&self) -> Option<Vec<Int>> {
        if !self.kind.is_prusa() {
            return None;
        }
        Self::ints(find_strings(r";\s(?:nozzle_)?temperature\s=\s(%S)", ",;", self.config_data()))
    }

    /// PrusaSlicer.parse_referenced_tools
    fn referenced_tools(&self) -> Option<Vec<Int>> {
        if !self.kind.is_prusa() {
            return None;
        }
        Self::ints(find_strings(r";\sreferenced_tools\s=\s(%S)", ",;", self.config_data()))
    }

    /// PrusaSlicer.parse_mmu_print
    fn mmu_print(&self) -> Option<Int> {
        if !self.kind.is_prusa() {
            return None;
        }
        find_int(r";\ssingle_extruder_multi_material\s=\s(%D)", self.config_data())
    }

    fn filament_total(&self) -> Option<f64> {
        match self.kind {
            // PrusaSlicer.parse_filament_total
            Kind::PrusaSlicer => {
                let line = find_string(r"filament\sused\s\[mm\]\s=\s(%S)\n", self.config_data())?;
                if line.is_empty() {
                    return None;
                }
                py::fsum_like_sum(&find_floats(r"(%F)", &line))
            }
            // Slic3rPE.parse_filament_total
            Kind::Slic3rPE => find_float(r"filament\sused\s=\s(%F)mm", self.footer_data()),
            // Slic3r.parse_filament_total
            Kind::Slic3r => find_float(r";\sfilament\_length\_m\s=\s(%F)", self.footer_data()).map(|f| f * 1000.0),
            Kind::BambuStudio => find_float(r"; total filament length \[mm\] : (%F)", self.config_data()),
            // Cura.parse_filament_total: sum(length * 1000 for length in ..)
            Kind::Cura => {
                let line = find_string(r";Filament\sused:\s(%S)\n", self.header_data())?;
                if line.is_empty() {
                    return None;
                }
                let v: Vec<f64> = find_floats(r"(%F)", &line).iter().map(|l| l * 1000.0).collect();
                py::fsum_like_sum(&v)
            }
            Kind::Simplify3D => find_float(
                r";\s+(?:Filament\slength|Material\sLength):\s(%F)\smm",
                self.footer_data(),
            ),
            Kind::KISSlicer => py::fsum_like_sum(&find_floats(r";\s+Ext #\d+\s+=\s+(%F)\s*mm", self.footer_data())),
            Kind::IdeaMaker => py::fsum_like_sum(&find_floats(r";Material.\d\sUsed:\s+(%F)", self.footer_data())),
            Kind::IceSL => find_float(r";\sfilament_used_mm\s:\s+(%F)", self.header_data()),
            Kind::KiriMoto => find_float(r"; --- filament used: (%F) mm", self.footer_data()),
            Kind::Unknown => None,
        }
    }

    /// The total weight: a float, or IdeaMaker's int 0 (sum of an empty
    /// list); Err for IdeaMaker's OverflowError from diameter ** 2
    fn filament_weight_total(&self) -> R<Option<Value>> {
        let f = |x: Option<f64>| Ok(x.map(Value::Float));
        match self.kind {
            Kind::PrusaSlicer | Kind::Slic3rPE => {
                f(find_float(r"total\sfilament\sused\s\[g\]\s=\s(%F)", self.config_data()))
            }
            Kind::Slic3r => f(find_float(r";\sfilament\smass\_g\s=\s(%F)", self.footer_data())),
            Kind::BambuStudio => f(find_float(r"; total filament weight \[g\] : (%F)", self.config_data())),
            // Cura.parse_filament_weight_total
            Kind::Cura => f(self.filament_weights().and_then(|w| py::fsum_like_sum(&w))),
            Kind::Simplify3D => f(find_float(
                r";\s+(?:Plastic\sweight|Material\sWeight):\s(%F)\sg",
                self.footer_data(),
            )),
            // IdeaMaker.parse_filament_weight_total
            Kind::IdeaMaker => {
                let pi = 3.141592653589793f64;
                let length = find_floats(r";Material.\d\sUsed:\s+(%F)", self.footer_data());
                let diameter = find_floats(r";Filament\sDiameter\s.\d:\s+(%F)", self.header_data());
                let density = find_floats(r";Filament\sDensity\s.\d:\s+(%F)", self.header_data());
                if !(length.len() == density.len() && density.len() == diameter.len()) {
                    return Ok(None);
                }
                let mut weights = Vec::with_capacity(length.len());
                for k in 0..length.len() {
                    // pi/4 * diameter[i]**2 * length[i] * density[i]/10**6
                    let d2 = float_pow2(diameter[k])?;
                    weights.push(pi / 4.0 * d2 * length[k] * density[k] / 1e6);
                }
                Ok(Some(match py::fsum_like_sum(&weights) {
                    Some(w) => Value::Float(w),
                    None => Value::Int(Int::small(0)),
                }))
            }
            Kind::IceSL => f(find_float(r";\sfilament_used_g\s:\s+(%F)", self.header_data())),
            _ => Ok(None),
        }
    }

    fn filament_weights(&self) -> Option<Vec<f64>> {
        match self.kind {
            // PrusaSlicer.parse_filament_weights
            Kind::PrusaSlicer | Kind::Slic3rPE | Kind::Slic3r => {
                let line = find_string(r"filament\sused\s\[g\]\s=\s(%S)\n", self.config_data())?;
                let w = if line.is_empty() { Vec::new() } else { find_floats(r"(%F)", &line) };
                (!w.is_empty()).then_some(w)
            }
            // Cura.parse_filament_weights
            Kind::Cura => {
                let line = find_string(r";Filament\sweight\s=\s\[(%S)\]", self.header_data())?;
                let w = if line.is_empty() { Vec::new() } else { find_floats(r"(%F)", &line) };
                (!w.is_empty()).then_some(w)
            }
            _ => None,
        }
    }

    fn prusa_footer_string(&self, key: &str) -> Option<String> {
        if !self.kind.is_prusa() {
            return None;
        }
        find_string(&format!("; {key} = (%S)"), self.footer_data())
    }

    fn printer_vendor(&self) -> Option<String> {
        self.prusa_footer_string("printer_vendor")
    }

    fn printer_model(&self) -> Option<String> {
        self.prusa_footer_string("printer_model")
    }

    fn printer_variant(&self) -> Option<String> {
        self.prusa_footer_string("printer_variant")
    }

    fn profile_version(&self) -> Option<String> {
        self.prusa_footer_string("profile_version")
    }

    /// Simplify3D.is_v5
    fn is_v5(&self) -> bool {
        self.version.starts_with('5')
    }

    /// Simplify3D._get_temp_items
    fn s3d_items(&self, pattern: &str) -> Vec<String> {
        match search(pattern, self.header_data()) {
            None => Vec::new(),
            Some(m) => m.group0().split(',').skip(1).map(str::to_string).collect(),
        }
    }

    /// Simplify3D._get_first_layer_temp
    fn s3d_temp(&self, heater: &str) -> Option<f64> {
        let heaters = self.s3d_items(r"temperatureName.*");
        let temps = self.s3d_items(r"temperatureSetpointTemperatures.*");
        for (h, t) in heaters.iter().zip(temps.iter()) {
            if h == heater {
                return py::float(t);
            }
        }
        None
    }

    /// Simplify3D._get_first_layer_temp_v5
    fn s3d_temp_v5(&self, heater_type: &str) -> Option<f64> {
        let p = format!(
            r";\s+temperatureController,.+?;\s+temperatureType,{heater_type}.+?;\s+temperatureSetpoints,\d+\|(\d+)"
        );
        let m = re(&p, MULTILINE_DOTALL).search(self.header_data())?;
        py::float(m.get(1)?)
    }

    /// Cura's thumbnails: the base parser, then the one a UFP left
    pub fn is_cura(&self) -> bool {
        self.kind == Kind::Cura
    }

    /// Slic3rPE and Slic3r have no thumbnails
    pub fn has_thumbnail_parser(&self) -> bool {
        !matches!(self.kind, Kind::Slic3rPE | Kind::Slic3r)
    }
}

/// `diameter ** 2` (float_pow with an int 2): libm pow, OverflowError
/// when the result overflows
fn float_pow2(d: f64) -> R<f64> {
    unsafe extern "C" {
        fn pow(x: f64, y: f64) -> f64;
    }
    if d == 0.0 || d.is_nan() {
        return Ok(if d == 0.0 { 0.0 } else { d });
    }
    if d.is_infinite() {
        return Ok(f64::INFINITY);
    }
    if d == 1.0 {
        return Ok(1.0);
    }
    // black_box: LLVM would make pow(x, 2.0) a multiplication
    let r = unsafe { pow(d, std::hint::black_box(2.0)) };
    if r.is_infinite() {
        return Err(Fail::py("OverflowError", "(34, 'Numerical result out of range')"));
    }
    Ok(r)
}

/// The estimated-time sum of PrusaSlicer and Simplify3D: total_time +=
/// int(t.group(1)) * multiplier; round(int, 2) is the int; None when int()
/// fails (the except branch)
fn time_sum(group: &str, pats: &[(&str, u32)]) -> Option<Int> {
    let mut total = Int::small(0);
    for &(p, mult) in pats {
        if let Some(t) = search(p, group) {
            let n = Int::parse(t.get(1)?)?;
            total = n.mul_add(mult, &total);
        }
    }
    Some(total)
}

/// Each slicer's identify(); Err for IceSL's IndexError (an empty version)
fn identify(k: Kind, data: &str) -> R<Option<(String, String)>> {
    let g = |m: &pyre::Captures, i| m.get(i).unwrap_or("").to_string();
    Ok(match k {
        // PrusaSlicer.identify
        Kind::PrusaSlicer => {
            match search(r"; generated by (.+?) on \d{4}-\d{2}-\d{2} at \d{2}:\d{2}:\d{2}", data) {
                Some(m) => {
                    let g1 = m.get(1).unwrap_or("");
                    let (name, version) = match g1.rfind(' ') {
                        Some(i) => (&g1[..i], &g1[i + 1..]),
                        None => ("", g1),
                    };
                    // get_exclusions(): the subclasses' regex_id().lower()
                    let lower = name.to_lowercase();
                    if ["slic3r prusa edition", "slic3r", "bambustudio"].contains(&lower.as_str()) {
                        None
                    } else {
                        Some((name.to_string(), version.to_string()))
                    }
                }
                None => {
                    let aliases = "PrusaSlicer|SuperSlicer|OrcaSlicer|MomentSlicer|SliCR-3D|A3dp-Slicer|QIDISlicer";
                    let m = search(&format!(r"({aliases})\s(.*)\son"), data);
                    m.map(|m| {
                        log_root(&format!("Detected PrusaSlicer fork via fallback: {}", g(&m, 1)));
                        (g(&m, 1), g(&m, 2))
                    })
                }
            }
        }
        Kind::Slic3rPE => search(r"Slic3r\sPrusa\sEdition\s(.*)\son", data).map(|m| ("Slic3r PE".into(), g(&m, 1))),
        Kind::Slic3r => search(r"Slic3r\s(\d.*)\son", data).map(|m| ("Slic3r".into(), g(&m, 1))),
        Kind::BambuStudio => search(r"; BambuStudio[^ ]* ([^\n]+)", data).map(|m| ("BambuStudio".into(), g(&m, 1))),
        Kind::Cura => search(r"Cura_SteamEngine\s(.*)", data).map(|m| ("Cura".into(), g(&m, 1))),
        Kind::Simplify3D => search(r"Simplify3D\(R\)\sVersion\s(.*)", data).map(|m| ("Simplify3D".into(), g(&m, 1))),
        Kind::KISSlicer => search(r";\sKISSlicer", data).map(|_| {
            let version = match search(r";\sversion\s(.*)", data) {
                Some(v) => g(&v, 1).replace(' ', "-"),
                None => "?".into(),
            };
            ("KISSlicer".into(), version)
        }),
        Kind::IdeaMaker => search(r"\sideaMaker\s(.*),", data).map(|m| ("IdeaMaker".into(), g(&m, 1))),
        Kind::IceSL => match search(r"<IceSL\s(.*)>", data) {
            Some(m) => {
                let v = g(&m, 1);
                let first = v.chars().next().ok_or_else(|| Fail::py("IndexError", "string index out of range"))?;
                Some(("IceSL".into(), if crate::is_digit(first) { v } else { "-".into() }))
            }
            None => None,
        },
        Kind::KiriMoto => {
            let variants = [
                ("Kiri:Moto", r"; Generated by Kiri:Moto (\d.+)"),
                ("SimplyPrint", r"; Generated by Kiri:Moto \(SimplyPrint\) (.+)"),
            ];
            variants.iter().find_map(|(name, p)| search(p, data).map(|m| (name.to_string(), g(&m, 1))))
        }
        Kind::Unknown => None,
    })
}
