use std::{env, fs, path::PathBuf, process::Command};

fn receiver() -> String {
    const SOURCE: &str = "receivers/rx47.html";
    println!("cargo:rerun-if-changed={SOURCE}");
    if !cfg!(feature = "compact-receiver") {
        return fs::read_to_string(SOURCE).unwrap().replace("\r\n", "\n");
    }
    println!("cargo:rerun-if-changed=receivers/compact.cjs");
    let output = Command::new("node")
        .args(["receivers/compact.cjs", SOURCE])
        .output()
        .expect("Install Node.js for compact-receiver (see README.md)");
    assert!(
        output.status.success(),
        "rx47: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn main() {
    println!("cargo:rerun-if-changed=TypeRelay.ico");
    println!("cargo:rerun-if-changed=TypeRelay.manifest");
    println!("cargo:rerun-if-changed=TypeRelay.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let html = receiver();
    // Only printable US keys and explicit line breaks are safe in a plain editor.
    assert!(html.starts_with("<!doctype html>") && html.trim_end().ends_with("</script>"));
    assert!(html.bytes().all(|b| matches!(b, b' '..=b'~' | b'\n')));
    fs::write(out.join("rx47.html"), html).unwrap();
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
