// Embed Windows resources (exe icon + version info from assets/app.rc)
// when cross-compiling for Windows. Uses llvm-rc (llvm-mingw toolchain or
// system llvm-rc); a missing rc compiler only warns, it must not break
// the build, but then the exe has no icon/version info.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/EasyMuse.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.res");
    let rc_file = manifest.join("assets").join("app.rc");
    let include = manifest.join("assets");

    // llvm-rc needs the Windows SDK headers (windows.h/winver.h) from the
    // llvm-mingw toolchain; find a toolchain bin dir if one is around.
    let mut candidates: Vec<PathBuf> = vec![];
    if let Some(home) = std::env::var_os("HOME") {
        let tc = PathBuf::from(home).join("workspace/tools/.toolchain");
        if let Ok(rd) = std::fs::read_dir(&tc) {
            for e in rd.flatten() {
                candidates.push(e.path().join("bin/llvm-rc"));
            }
        }
    }

    candidates.push(PathBuf::from("llvm-rc"));
    candidates.push(PathBuf::from("llvm-rc-23"));
    for rc in candidates {
        let mut cmd = Command::new(&rc);
        cmd.arg("/C").arg("65001"); // app.rc is UTF-8 (Chinese strings)
        // Include dirs: assets (icon) + llvm-mingw SDK headers next to llvm-rc.
        cmd.arg(format!("/I{}", include.display()));
        if let Some(bin) = rc.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Some(root) = bin.parent() {
                for sub in [
                    "x86_64-w64-mingw32/include",
                    "generic-w64-mingw32/include",
                ] {
                    let inc = root.join(sub);
                    if inc.exists() {
                        cmd.arg(format!("/I{}", inc.display()));
                    }
                }
            }
        }
        cmd.arg(format!("/fo{}", out.display())).arg(&rc_file);
        match cmd.output() {
            Ok(o) if o.status.success() && out.exists() => {
                println!("cargo:rustc-link-arg={}", out.display());
                return;
            }
            Ok(o) => {
                println!(
                    "cargo:warning=llvm-rc {} failed: {}",
                    rc.display(),
                    String::from_utf8_lossy(&o.stderr)
                );
            }
            Err(_) => continue,
        }
    }
    println!("cargo:warning=no working llvm-rc found; exe will have no icon/version info");
}
