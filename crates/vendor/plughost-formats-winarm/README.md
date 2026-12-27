# plughost-formats for Windows on Arm

The Windows loader in [plughost-formats 0.6.2](https://crates.io/crates/plughost-formats/0.6.2)
defines its VST3 architecture directory only on x86-64. This path dependency
adds the native Windows Arm64 directory `arm64-win` in `src/vst3/module.rs`.
Other NDMS targets use the registry release. Remove this copy once a registry
release supports the same directory. Arm64X bundles need separate support.

The [upstream source](https://github.com/emulette/plughost/tree/a6a7b15d1ba45eab4de1670f25b2a17d64953661/crates/plughost-formats)
is licensed under MIT or Apache-2.0. Both license files are included.
The crate archive has SHA-256 `d489142d8b1cd6d6c57fedb60dfa5caffbb806cedb338ed594b6e2c12e5ff8bf`.
The local manifest selects VST3 only. The Rust files are copied from the
archive's `src` except for `au/`, `clap/` and `corpus/`. The local library root
omits the two unused format modules. The Windows loader has the two-line
architecture selection above. All other source files are unchanged.
