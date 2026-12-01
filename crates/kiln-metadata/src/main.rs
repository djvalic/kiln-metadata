//! kiln-metadata: Moonraker's metadata.py (moonraker/components/
//! file_manager/metadata.py at b559b9a81 with Kiln's patches) in Rust. The
//! same command line, the same JSON on stdout, the same thumbnail files
//! and the same exit codes; stderr has the same log lines (Python
//! tracebacks are shortened to their last line).
//!
//! Exit 3 ("defer") is kiln-metadata's own: a case it leaves to
//! metadata.py (README.md lists them) before it changed anything that
//! metadata.py would see differently. Moonraker's patch then runs
//! metadata.py.

mod cli;
mod image;
mod jsonread;
mod md5;
mod py;
mod pyre;
mod pytables;
mod slicers;
mod thumbs;
mod threemf;
mod ufp;
mod zlib;

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;

use py::{Int, Value};
use slicers::{READ_SIZE, Slicer, Text};

/// An exception metadata.py would raise, or a case left to metadata.py
#[derive(Debug)]
pub enum Fail {
    /// exception class and str(e)
    Py(String, String),
    /// not handled here: exit 3 so metadata.py runs instead
    Bail(String),
}

impl Fail {
    pub fn py(exc: &str, msg: &str) -> Fail {
        Fail::Py(exc.into(), msg.into())
    }

    /// The OSError subclass and text an operation on `path` raises
    pub fn os(e: &std::io::Error, path: &str) -> Fail {
        Fail::Py(os_error_class(e).into(), kiln_py::os_error(e, path))
    }
}

/// The OSError subclass CPython raises for an errno
fn os_error_class(e: &std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(2) => "FileNotFoundError",
        Some(1 | 13) => "PermissionError",
        Some(17) => "FileExistsError",
        Some(20) => "NotADirectoryError",
        Some(21) => "IsADirectoryError",
        Some(4) => "InterruptedError",
        Some(32) => "BrokenPipeError",
        _ => "OSError",
    }
}

pub const EXIT_DEFER: i32 = 3;

/// logger.info(msg) of metadata.py's "metadata" logger
/// (logging.basicConfig: "LEVEL:name:message" on stderr)
pub fn log(msg: &str) {
    let _ = writeln!(std::io::stderr(), "INFO:metadata:{msg}");
}

/// logging.info(msg) (the root logger)
pub fn log_root(msg: &str) {
    let _ = writeln!(std::io::stderr(), "INFO:root:{msg}");
}

/// logger.info(traceback.format_exc()): the traceback's frames are not
/// Python's; the first and last lines are
pub fn log_traceback(exc: &str, msg: &str) {
    let last = if msg.is_empty() { exc.to_string() } else { format!("{exc}: {msg}") };
    log(&format!("Traceback (most recent call last):\n  File \"kiln-metadata\", in <module>\n{last}\n"));
}

/// str.isdigit() of one character
pub fn is_digit(c: char) -> bool {
    let u = c as u32;
    let t = &pytables::ISDIGIT;
    let i = t.partition_point(|&(_, b)| b < u);
    t.get(i).is_some_and(|&(a, _)| a <= u)
}

/// sys.exit(-1)
fn exit_fail() -> ! {
    std::process::exit(255)
}

/// Exit 3 before anything was changed that metadata.py would see
fn defer(why: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "kiln-metadata: left to metadata.py: {why}");
    std::process::exit(EXIT_DEFER)
}

/// The config (metadata.py's main(config) argument)
pub struct Config {
    pub filename: String,
    pub gcode_dir: String,
    pub check_objects: bool,
    pub ufp_path: Option<String>,
}

/// metadata.py PPC_REGEX
const PPC_REGEX: &str =
    r"^; Pre-Processed for Cancel-Object support by preprocess_cancellation (?P<version>v?\d+(?:\.\d+)*)";

/// BaseSlicer.from_file
fn from_file(path: &str) -> Result<Slicer, Fail> {
    let mut f = fs::File::open(path).map_err(|e| Fail::os(&e, path))?;
    let size = f.seek(SeekFrom::End(0)).map_err(|e| Fail::os(&e, path))?;
    f.seek(SeekFrom::Start(0)).map_err(|e| Fail::os(&e, path))?;
    let mut head = Vec::with_capacity(READ_SIZE.min(size as usize));
    (&mut f).take(READ_SIZE as u64).read_to_end(&mut head).map_err(|e| Fail::os(&e, path))?;
    let header = py::decode_ignore(&head);
    drop(head);
    let mut tail = String::new();
    if size > 2 * READ_SIZE as u64 {
        f.seek(SeekFrom::Start(size - READ_SIZE as u64)).map_err(|e| Fail::os(&e, path))?;
    }
    if size > READ_SIZE as u64 {
        let mut t = Vec::new();
        f.read_to_end(&mut t).map_err(|e| Fail::os(&e, path))?;
        tail = py::decode_ignore(&t);
    }
    Slicer::identify(path, size, Text::new(header, tail))
}

/// process_objects: preprocess_cancellation is not on Kiln OS, so the
/// import fails as it does for metadata.py there
fn process_objects(slicer: &mut Slicer) -> bool {
    if !slicer.has_objects() {
        return false;
    }
    log("Module 'preprocess-cancellation' failed to load");
    false
}

/// run_gcode_processors with metadata.py's own processor only
fn run_gcode_processors(path: &str, slicer: &mut Slicer, check_objects: bool) -> Vec<String> {
    let mut finished = Vec::new();
    let name = "preprocess_cancellation";
    let short = py::basename(path);
    if let Some(ver) = slicer.check_gcode_processor(PPC_REGEX, "header") {
        let ver = ver.unwrap_or_else(|| "None".into());
        log(&format!("File {short} previously processed by {name} {ver}"));
        finished.push(name.to_string());
        return finished;
    }
    if !check_objects {
        log(&format!("Processor {name} is disabled"));
        return finished;
    }
    if process_objects(slicer) {
        finished.push(name.to_string());
    }
    finished
}

/// os.path.getmtime: st_mtime as CPython makes it (sec + 1e-9 * nsec)
fn mtime(m: &fs::Metadata) -> f64 {
    m.mtime() as f64 + 1e-9 * m.mtime_nsec() as f64
}

/// str(uuid.uuid4())
fn uuid4() -> String {
    let mut b = [0u8; 16];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// extract_metadata
fn extract_metadata(path: &str, check_objects: bool) -> Result<Vec<(String, Value)>, Fail> {
    let mut slicer = from_file(path)?;
    let procs = run_gcode_processors(path, &mut slicer, check_objects);
    let m = fs::metadata(path).map_err(|e| Fail::os(&e, path))?;
    let mut md = vec![
        ("size".to_string(), Value::Int(Int::small(m.len() as i64))),
        ("modified".to_string(), Value::Float(mtime(&m))),
        ("uuid".to_string(), Value::Str(uuid4())),
        ("file_processors".to_string(), Value::List(procs.into_iter().map(Value::Str).collect())),
        ("slicer".to_string(), Value::Str(slicer.name.clone())),
        ("slicer_version".to_string(), Value::Str(slicer.version.clone())),
    ];
    md.extend(slicer.run_parsers()?);
    Ok(md)
}

fn run(config: Config) -> i32 {
    let file_path = py::path_join(&config.gcode_dir, &config.filename);
    if let Some(ufp) = &config.ufp_path {
        ufp::extract_ufp(ufp, &file_path);
    }
    if !fs::metadata(&file_path).is_ok_and(|m| m.is_file()) {
        log(&format!("File Not Found: {file_path}"));
        exit_fail();
    }
    let metadata = match extract_metadata(&file_path, config.check_objects) {
        Ok(m) => m,
        Err(Fail::Py(exc, msg)) => {
            log_traceback(&exc, &msg);
            exit_fail();
        }
        Err(Fail::Bail(why)) => defer(&why),
    };
    let out = Value::Dict(vec![
        ("file".to_string(), Value::Str(config.filename.clone())),
        ("metadata".to_string(), Value::Dict(metadata)),
    ]);
    let mut text = String::with_capacity(4096);
    if let Err(msg) = py::json_dumps(&mut text, &out) {
        // json.dumps is outside main's try: an uncaught exception
        let _ = writeln!(std::io::stderr(), "Traceback (most recent call last):\nValueError: {msg}");
        return 1;
    }
    let mut so = std::io::stdout().lock();
    let _ = so.write_all(text.as_bytes());
    let _ = so.flush();
    0
}

fn main() {
    // kiln-metadata 3mf ...: Kiln's kiln_3mf.py (metadata.py takes no
    // positional argument, so this name is free)
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("3mf") {
        std::process::exit(threemf::main(&args[2..]));
    }
    let config = cli::parse_args();
    std::process::exit(run(config));
}
