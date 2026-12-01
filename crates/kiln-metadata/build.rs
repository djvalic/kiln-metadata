// Builds csrc/kiln_shim.c (zlib and libjpeg calls) with the target's C
// compiler against the target's own zlib.h and jpeglib.h, and links the
// system libz and libjpeg (on the printer the ones Pillow uses).
//
// The compiler: $KILN_SHIM_CC, else mipsel-buildroot-linux-gnu-gcc for the
// Kiln MIPS target (on PATH; build-mips.sh puts it there) and cc for the
// host. MIPS flags as the target spec (mips32r5, FP64, NaN2008).
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    println!("cargo:rerun-if-changed=csrc/kiln_shim.c");
    println!("cargo:rerun-if-env-changed=KILN_SHIM_CC");
    let mips = target.contains("mipsel");
    let (cc, ar) = match env::var("KILN_SHIM_CC") {
        Ok(c) => (c, env::var("KILN_SHIM_AR").unwrap_or_else(|_| "ar".into())),
        Err(_) if mips => ("mipsel-buildroot-linux-gnu-gcc".into(), "mipsel-buildroot-linux-gnu-ar".into()),
        Err(_) => ("cc".into(), "ar".into()),
    };
    let obj = out.join("kiln_shim.o");
    let mut c = Command::new(&cc);
    c.args(["-c", "-O2", "-fPIC", "-Wall", "-o"]).arg(&obj).arg("csrc/kiln_shim.c");
    if mips {
        c.args(["-march=mips32r5", "-mhard-float", "-mfp64", "-mnan=2008", "-mabs=2008"]);
    }
    let st = c.status().unwrap_or_else(|e| panic!("{cc}: {e}"));
    assert!(st.success(), "{cc} failed on csrc/kiln_shim.c");
    let lib = out.join("libkiln_shim.a");
    let _ = std::fs::remove_file(&lib);
    let st = Command::new(&ar).arg("crs").arg(&lib).arg(&obj).status().unwrap_or_else(|e| panic!("{ar}: {e}"));
    assert!(st.success(), "{ar} failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=kiln_shim");
    println!("cargo:rustc-link-lib=dylib=jpeg");
    println!("cargo:rustc-link-lib=dylib=z");
}
