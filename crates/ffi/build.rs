// SPDX-License-Identifier: AGPL-3.0-only

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // Chained fixups keep the release dylib's string pool aligned on Apple ld.
        println!("cargo:rustc-cdylib-link-arg=-Wl,-fixup_chains");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libnota_engine.dylib");
    }
}
