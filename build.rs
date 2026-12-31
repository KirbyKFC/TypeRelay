use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=TypeRelay.ico");
    println!("cargo:rerun-if-changed=TypeRelay.manifest");
    println!("cargo:rerun-if-changed=TypeRelay.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let file = out.join(if msvc { "TypeRelay.res" } else { "TypeRelay.o" });
    let result = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&file)
            .arg("TypeRelay.rc")
            .status()
    } else {
        // Omit the PE link time so repeated builds of the same input compare byte for byte.
        println!("cargo:rustc-link-arg-bin=TypeRelay=-Wl,--no-insert-timestamp");
        Command::new("x86_64-w64-mingw32-windres")
            .args(["TypeRelay.rc", "-O", "coff", "-o"])
            .arg(&file)
            .status()
    };
    if msvc
        && result
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        println!("cargo:warning=Use a VS Developer PowerShell for version resources.");
        println!("cargo:rustc-link-arg-bin=TypeRelay=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=TypeRelay=/MANIFESTINPUT:TypeRelay.manifest");
        return;
    }
    assert!(
        result
            .expect("Windows SDK resource compiler or llvm-mingw is required")
            .success()
    );
    println!("cargo:rustc-link-arg-bin=TypeRelay={}", file.display());
}
