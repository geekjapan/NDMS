// SPDX-License-Identifier: AGPL-3.0-only

fn main() {
    println!("cargo:rerun-if-changed=vendor");
    let mut dsp = cc::Build::new();
    dsp.cpp(true)
        .std("c++20")
        // Keep cache preparation fast and the DSP arithmetic consistent across Cargo profiles.
        .opt_level(3)
        .include("vendor")
        .file("vendor/stretch_bridge.cc");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        dsp.flag("/EHsc");
    }
    dsp.compile("ndms_signalsmith");
}
