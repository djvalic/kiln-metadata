//! metadata.py's command line (its argparse parser and the start of
//! `__main__`): -c/--config, -f/--filename, -p/--path, -u/--ufp,
//! -o/--check-objects, -h/--help, with argparse's long-option prefixes,
//! "-cVALUE", "--config=VALUE", usage wrapping and error texts.

use std::io::Write as _;

use crate::py::Value;
use crate::{Config, Fail, defer, exit_fail, jsonread, log, log_traceback};

/// (short, long, metavar or None for the flag)
const OPTS: [(&str, &str, Option<&str>); 5] = [
    ("-c", "--config", Some("<config_file>")),
    ("-f", "--filename", Some("<filename>")),
    ("-p", "--path", Some("<path>")),
    ("-u", "--ufp", Some("<ufp file>")),
    ("-o", "--check-objects", None),
];

const HELP_OPTIONS: &str = "options:
  -h, --help            show this help message and exit
  -c, --config <config_file>
                        Optional json configuration file for metadata.py
  -f, --filename <filename>
                        name gcode file to parse
  -p, --path <path>     optional path to folder containing the file
  -u, --ufp <ufp file>  optional path of ufp file to extract
  -o, --check-objects   process gcode file for exclude object functionality
";

/// argparse's HelpFormatter width: $COLUMNS (else 80), minus 2
fn width() -> usize {
    let cols = std::env::var("COLUMNS").ok().and_then(|c| c.parse::<usize>().ok()).filter(|&c| c > 0);
    cols.unwrap_or(80).saturating_sub(2)
}

/// HelpFormatter._format_usage for this parser
fn usage(prog: &str) -> String {
    let parts = ["[-h]", "[-c <config_file>]", "[-f <filename>]", "[-p <path>]", "[-u <ufp file>]", "[-o]"];
    let prefix = "usage: ";
    let full = format!("{prog} {}", parts.join(" "));
    let text_width = width();
    if prefix.len() + full.chars().count() <= text_width {
        return format!("{prefix}{full}\n");
    }
    let get_lines = |parts: &[&str], indent: &str, prefix: Option<&str>| -> Vec<String> {
        let mut lines = Vec::new();
        let mut line: Vec<&str> = Vec::new();
        let ilen = indent.chars().count();
        let mut line_len = match prefix {
            Some(p) => p.len() as isize - 1,
            None => ilen as isize - 1,
        };
        for &part in parts {
            let plen = part.chars().count() as isize;
            if line_len + 1 + plen > text_width as isize && !line.is_empty() {
                lines.push(format!("{indent}{}", line.join(" ")));
                line.clear();
                line_len = ilen as isize - 1;
            }
            line.push(part);
            line_len += plen + 1;
        }
        if !line.is_empty() {
            lines.push(format!("{indent}{}", line.join(" ")));
        }
        if prefix.is_some() {
            lines[0] = lines[0].chars().skip(ilen).collect();
        }
        lines
    };
    let prog_len = prog.chars().count();
    let lines = if (prefix.len() + prog_len) as f64 <= 0.75 * text_width as f64 {
        let indent = " ".repeat(prefix.len() + prog_len + 1);
        let mut all = vec![prog];
        all.extend(parts);
        get_lines(&all, &indent, Some(prefix))
    } else {
        let indent = " ".repeat(prefix.len());
        let mut lines = vec![prog.to_string()];
        lines.extend(get_lines(&parts, &indent, None));
        lines
    };
    format!("{prefix}{}\n", lines.join("\n"))
}

/// ArgumentParser.error: usage and the message on stderr, exit 2
fn error(prog: &str, msg: &str) -> ! {
    let mut e = std::io::stderr();
    let _ = write!(e, "{}{prog}: error: {msg}\n", usage(prog));
    std::process::exit(2)
}

fn arg_name(k: usize) -> String {
    format!("argument {}/{}", OPTS[k].0, OPTS[k].1)
}

/// One option argument as argparse's _parse_optional sees it: the
/// matching options (index into OPTS, 5 for -h) with the separator and
/// explicit value; an empty list is an unknown option
type Tuples = Vec<(usize, String, Option<String>, Option<String>)>;

const HELP: usize = 5;

fn opt_strings() -> Vec<(usize, &'static str)> {
    let mut v = vec![(HELP, "-h"), (HELP, "--help")];
    for (k, o) in OPTS.iter().enumerate() {
        v.push((k, o.0));
        v.push((k, o.1));
    }
    // argparse's dict order: -h, --help, then each option's strings
    v
}

fn lookup(s: &str) -> Option<usize> {
    opt_strings().into_iter().find(|(_, o)| *o == s).map(|(k, _)| k)
}

/// ArgumentParser._parse_optional: None for a positional ('A')
fn parse_optional(a: &str) -> Option<Tuples> {
    if a.is_empty() || !a.starts_with('-') {
        return None;
    }
    if let Some(k) = lookup(a) {
        return Some(vec![(k, a.to_string(), None, None)]);
    }
    if a.chars().count() == 1 {
        return None;
    }
    if let Some((o, v)) = a.split_once('=')
        && let Some(k) = lookup(o)
    {
        return Some(vec![(k, o.to_string(), Some("=".into()), Some(v.to_string()))]);
    }
    // _get_option_tuples
    let mut out: Tuples = Vec::new();
    let (prefix, sep, explicit) = match a.split_once('=') {
        Some((p, v)) => (p, Some("=".to_string()), Some(v.to_string())),
        None => (a, None, None),
    };
    if a.starts_with("--") {
        for (k, o) in opt_strings() {
            if o.starts_with(prefix) {
                out.push((k, o.to_string(), sep.clone(), explicit.clone()));
            }
        }
    } else {
        let cut = a.char_indices().nth(2).map_or(a.len(), |(i, _)| i);
        let (short, short_arg) = (&a[..cut], &a[cut..]);
        for (k, o) in opt_strings() {
            if o == short {
                out.push((k, o.to_string(), Some(String::new()), Some(short_arg.to_string())));
            } else if o.starts_with(prefix) {
                out.push((k, o.to_string(), sep.clone(), explicit.clone()));
            }
        }
    }
    if !out.is_empty() {
        return Some(out);
    }
    // _negative_number_matcher.match: '-\.?\d'
    let b = a.as_bytes();
    let neg = b.get(1).is_some_and(|c| c.is_ascii_digit())
        || (b.get(1) == Some(&b'.') && b.get(2).is_some_and(|c| c.is_ascii_digit()));
    if neg || a.contains(' ') {
        return None;
    }
    Some(Vec::new())
}

fn print_help(prog: &str) -> ! {
    print!("{}\nGCode Metadata Extraction Utility\n\n{HELP_OPTIONS}", usage(prog));
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

/// ArgumentParser.parse_args for this parser, then metadata.py's checks:
/// the config to run
pub fn parse_args() -> Config {
    let argv: Vec<String> = std::env::args_os()
        .map(|a| a.into_string().unwrap_or_else(|_| defer("a command line argument is not UTF-8")))
        .collect();
    let prog = argv.first().map(|p| crate::py::basename(p).to_string()).unwrap_or_else(|| "kiln-metadata".into());
    let args = &argv[1..];
    // the pattern: 'A' positional, 'O' optional, '-' the first "--"
    let mut kinds: Vec<Option<Tuples>> = Vec::new();
    let mut pattern: Vec<u8> = Vec::new();
    let mut after_dd = false;
    for a in args {
        if after_dd {
            kinds.push(None);
            pattern.push(b'A');
        } else if a == "--" {
            after_dd = true;
            kinds.push(None);
            pattern.push(b'-');
        } else {
            let t = parse_optional(a);
            pattern.push(if t.is_some() { b'O' } else { b'A' });
            kinds.push(t);
        }
    }
    let mut vals: [Option<String>; 4] = Default::default();
    let mut check_objects = false;
    let mut extras: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let Some(tuples) = &kinds[i] else {
            extras.push(args[i].clone());
            i += 1;
            continue;
        };
        // consume_optional
        if tuples.len() > 1 {
            let names: Vec<&str> = tuples.iter().map(|t| t.1.as_str()).collect();
            error(&prog, &format!("ambiguous option: {} could match {}", args[i], names.join(", ")));
        }
        let Some((mut k, mut os, mut sep, mut explicit)) = tuples.first().cloned() else {
            extras.push(args[i].clone());
            i += 1;
            continue;
        };
        let mut stop = i + 1;
        loop {
            let takes_arg = k < 4;
            let name = |k: usize| if k == HELP { "argument -h/--help".to_string() } else { arg_name(k) };
            if let Some(ex) = explicit.clone() {
                if !takes_arg && !os[1..].starts_with('-') && !ex.is_empty() {
                    if sep.as_deref().is_some_and(|s| !s.is_empty()) || ex.starts_with('-') {
                        error(&prog, &format!("{}: ignored explicit argument {}", name(k), kiln_py::repr_str(&ex)));
                    }
                    // take this flag, then the next character as an option
                    if k == HELP {
                        print_help(&prog);
                    }
                    check_objects = true;
                    let c = ex.chars().next().unwrap();
                    let next = format!("-{c}");
                    match lookup(&next) {
                        Some(n) => {
                            k = n;
                            os = next;
                            let rest = &ex[c.len_utf8()..];
                            if rest.is_empty() {
                                sep = None;
                                explicit = None;
                            } else if let Some(r) = rest.strip_prefix('=') {
                                sep = Some("=".into());
                                explicit = Some(r.to_string());
                            } else {
                                sep = Some(String::new());
                                explicit = Some(rest.to_string());
                            }
                            continue;
                        }
                        None => {
                            extras.push(format!("-{ex}"));
                            break;
                        }
                    }
                } else if takes_arg {
                    vals[k] = Some(ex);
                    break;
                } else {
                    error(&prog, &format!("{}: ignored explicit argument {}", name(k), kiln_py::repr_str(&ex)));
                }
            } else {
                if k == HELP {
                    print_help(&prog);
                }
                if !takes_arg {
                    check_objects = true;
                    break;
                }
                // one argument: the next must be a positional
                if pattern.get(i + 1) == Some(&b'A') {
                    vals[k] = Some(args[i + 1].clone());
                    stop = i + 2;
                    break;
                }
                error(&prog, &format!("{}: expected one argument", name(k)));
            }
        }
        i = stop;
    }
    if !extras.is_empty() {
        error(&prog, &format!("unrecognized arguments: {}", extras.join(" ")));
    }
    let [config, filename, path, ufp] = vals;
    let (mut cfg, gcode_dir) = match config {
        None => {
            let Some(filename) = filename else {
                log("The '--filename' (-f) option must be specified when  --config is not set");
                exit_fail();
            };
            (Config { filename, gcode_dir: String::new(), check_objects, ufp_path: ufp }, path)
        }
        Some(c) => read_config(&c),
    };
    cfg.gcode_dir = gcode_dir.unwrap_or_else(own_dir);
    cfg
}

/// os.path.abspath(os.path.dirname(__file__)): the directory of this
/// program (metadata.py's is Moonraker's file_manager folder)
fn own_dir() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
        .unwrap_or_else(|| ".".into())
}

/// json.load of the config file and metadata.py's checks; the config and
/// its gcode_dir (None: not given)
fn read_config(path: &str) -> (Config, Option<String>) {
    let text = match std::fs::read(path) {
        Ok(t) => t,
        Err(e) => {
            let f = Fail::os(&e, path);
            if let Fail::Py(exc, msg) = f {
                log_traceback(&exc, &msg);
            }
            exit_fail();
        }
    };
    // open(path, "r"): UTF-8 (the printer's locale)
    let Ok(text) = String::from_utf8(text) else { defer("the config file is not UTF-8") };
    let v = match jsonread::parse(&text) {
        Ok(v) => v,
        Err(e) => {
            log_traceback("json.decoder.JSONDecodeError", &e);
            exit_fail();
        }
    };
    if !matches!(v, Value::Dict(_)) {
        defer("the config is not a JSON object");
    }
    let filename = match jsonread::get(&v, "filename") {
        None | Some(Value::Null) => {
            log("The 'filename' field must be present in the configuration");
            exit_fail();
        }
        Some(Value::Str(s)) => s.clone(),
        Some(_) => defer("the config's filename is not a string"),
    };
    let gcode_dir = match jsonread::get(&v, "gcode_dir") {
        None | Some(Value::Null) => None,
        Some(Value::Str(s)) => Some(s.clone()),
        Some(_) => defer("the config's gcode_dir is not a string"),
    };
    let ufp_path = match jsonread::get(&v, "ufp_path") {
        None | Some(Value::Null) => None,
        Some(Value::Str(s)) => Some(s.clone()),
        Some(_) => defer("the config's ufp_path is not a string"),
    };
    match jsonread::get(&v, "processors") {
        None | Some(Value::Null) => {}
        Some(Value::List(l)) if l.is_empty() => {}
        Some(_) => defer("the config has file processors"),
    }
    let check_objects = jsonread::get(&v, "check_objects").is_some_and(jsonread::truthy);
    (Config { filename, gcode_dir: String::new(), check_objects, ufp_path }, gcode_dir)
}
