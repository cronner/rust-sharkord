//! Embed the app icon and version info into the Windows executable.
//!
//! Uses whatever resource compiler the toolchain provides (`windres` for GNU,
//! `rc.exe` for MSVC). If none is found the build still succeeds, without the
//! embedded resource, so alternative toolchains keep working.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn version_quad(version: &str) -> String {
    let mut parts: Vec<String> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(4)
        .map(str::to_string)
        .collect();
    while parts.len() < 4 {
        parts.push("0".to_string());
    }
    parts.join(",")
}

fn main() {
    println!("cargo:rerun-if-changed=../../assets/sharkord.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let icon = manifest
        .join("..")
        .join("..")
        .join("assets")
        .join("sharkord.ico");
    let icon = icon
        .canonicalize()
        .unwrap_or(icon)
        .to_string_lossy()
        .replace('\\', "/");
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let quad = version_quad(&version);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    let rc_path = out_dir.join("sharkord.rc");
    let rc = format!(
        "1 ICON \"{icon}\"\n\
         1 VERSIONINFO\n\
         FILEVERSION {quad}\n\
         PRODUCTVERSION {quad}\n\
         FILEOS 0x40004\n\
         FILETYPE 0x1\n\
         BEGIN\n\
           BLOCK \"StringFileInfo\"\n\
           BEGIN\n\
             BLOCK \"040904B0\"\n\
             BEGIN\n\
               VALUE \"CompanyName\", \"Rust Sharkord\"\n\
               VALUE \"FileDescription\", \"Sharkord desktop client\"\n\
               VALUE \"FileVersion\", \"{version}\"\n\
               VALUE \"InternalName\", \"Sharkord\"\n\
               VALUE \"OriginalFilename\", \"Sharkord.exe\"\n\
               VALUE \"ProductName\", \"Sharkord\"\n\
               VALUE \"ProductVersion\", \"{version}\"\n\
             END\n\
           END\n\
           BLOCK \"VarFileInfo\"\n\
           BEGIN\n\
             VALUE \"Translation\", 0x409, 1200\n\
           END\n\
         END\n"
    );
    if fs::write(&rc_path, rc).is_err() {
        return;
    }

    let gnu = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    let (compiler, args, output): (String, Vec<String>, PathBuf) = if gnu {
        let compiler = env::var("WINDRES").unwrap_or_else(|_| "windres".to_string());
        let output = out_dir.join("sharkord-resource.o");
        (
            compiler,
            vec![
                "-O".to_string(),
                "coff".to_string(),
                "-i".to_string(),
                rc_path.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
            ],
            output,
        )
    } else {
        let compiler = env::var("RC").unwrap_or_else(|_| "rc.exe".to_string());
        let output = out_dir.join("sharkord-resource.res");
        (
            compiler,
            vec![
                "/nologo".to_string(),
                "/fo".to_string(),
                output.to_string_lossy().to_string(),
                rc_path.to_string_lossy().to_string(),
            ],
            output,
        )
    };

    match Command::new(&compiler).args(&args).status() {
        Ok(status) if status.success() && output.exists() => {
            println!("cargo:rustc-link-arg-bins={}", output.display());
        }
        Ok(status) => {
            println!(
                "cargo:warning=resource compiler {compiler} exited with {status}; exe icon/version not embedded"
            );
        }
        Err(_) => {
            println!(
                "cargo:warning=resource compiler {compiler} not found; exe icon/version not embedded"
            );
        }
    }
}
