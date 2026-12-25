use std::{env, path::Path, process::Command};

fn main() {
    if env::var("TARGET").as_deref() != Ok("x86_64-apple-darwin") {
        return;
    }
    // LAME's __builtin_cpu_supports uses compiler-rt even when rustc links with -nodefaultlibs.
    let output = Command::new("clang")
        .args([
            "--target=x86_64-apple-darwin",
            "-print-file-name=libclang_rt.osx.a",
        ])
        .output()
        .expect("clang is required for Intel macOS MP3 export");
    let path = String::from_utf8(output.stdout).expect("invalid clang library path");
    let archive = Path::new(path.trim());
    assert!(
        output.status.success() && archive.is_file(),
        "clang could not locate libclang_rt.osx.a for Intel macOS"
    );
    println!(
        "cargo::rustc-link-search=native={}",
        archive.parent().unwrap().display()
    );
    println!("cargo::rustc-link-lib=static:-bundle=clang_rt.osx");
}
