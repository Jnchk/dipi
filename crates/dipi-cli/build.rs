use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/dipi.rc");
    println!("cargo:rerun-if-changed=../../assets/dipi.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets = manifest.join("../../assets");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out_res = out_dir.join("dipi.res");
    let rc_path = assets.join("dipi.rc");
    let target = std::env::var("TARGET").unwrap_or_default();
    let mut candidates: Vec<OsString> = Vec::new();
    if let Ok(tool) = std::env::var("WINDRES")
        && !tool.trim().is_empty()
    {
        candidates.push(tool.into());
    }
    if !target.is_empty() {
        candidates.push(format!("{target}-windres").into());
    }
    candidates.push("x86_64-w64-mingw32-windres".into());
    candidates.push("windres".into());
    candidates.push("llvm-windres".into());

    let mut last_err = None;
    for tool in candidates {
        let status = Command::new(&tool)
            .arg("--include-dir")
            .arg(&assets)
            .arg("-i")
            .arg(&rc_path)
            .arg("-o")
            .arg(&out_res)
            .arg("-O")
            .arg("coff")
            .status();
        match status {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg-bins={}", out_res.display());
                return;
            }
            Ok(s) => last_err = Some(format!("{} exited with {s}", tool.to_string_lossy())),
            Err(e) => last_err = Some(format!("{}: {e}", tool.to_string_lossy())),
        }
    }
    println!(
        "cargo:warning=dipi icon resource was not embedded (no working windres found{})",
        last_err.map(|e| format!(": {e}")).unwrap_or_default()
    );
}
