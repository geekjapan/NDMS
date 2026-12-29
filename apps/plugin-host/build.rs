// SPDX-License-Identifier: AGPL-3.0-only

use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/au/workgroup.m");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-env-changed=SDKROOT");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    if !cfg!(target_os = "macos") && env::var_os("SDKROOT").is_none() {
        println!("cargo:warning=No macOS SDK. Only Rust type checking is available.");
        return;
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let object = out.join("workgroup.o");
    let target = env::var("TARGET").unwrap();
    let minimum = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| {
        if target.starts_with("x86_64") {
            "10.12".into()
        } else {
            "11.0".into()
        }
    });
    let mut clang = Command::new("clang");
    clang
        .arg(format!("--target={target}"))
        .arg(format!("-mmacosx-version-min={minimum}"));
    if let Some(sdk) = env::var_os("SDKROOT") {
        clang.arg("-isysroot").arg(sdk);
    }
    assert!(
        clang
            .args([
                "-fblocks",
                "-fno-objc-arc",
                "-c",
                "src/au/workgroup.m",
                "-o"
            ])
            .arg(&object)
            .status()
            .expect("macOS workgroups require clang")
            .success()
    );
    assert!(
        Command::new("ar")
            .arg("crs")
            .arg(out.join("libndms_au_workgroup.a"))
            .arg(object)
            .status()
            .expect("macOS workgroups require ar")
            .success()
    );
    println!("cargo:rustc-link-lib=framework=CoreAudio");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ndms_au_workgroup");
}
