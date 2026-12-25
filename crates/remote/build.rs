// SPDX-License-Identifier: AGPL-3.0-only

use std::{env, fs, io, path::Path};

fn assets(root: &Path, directory: &Path, output: &mut String) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(directory)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if entry.file_name() != "tests" {
                assets(root, &path, output)?;
            }
        } else if kind.is_file() && !entry.file_name().to_string_lossy().ends_with(".md") {
            let route = format!(
                "/{}",
                path.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/")
            );
            output.push_str(&format!(
                "({route:?}, include_bytes!({:?})),\n",
                path.to_str().unwrap()
            ));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=client");
    let root = env::current_dir()?.join("client");
    let mut output = String::from("const ASSETS: &[(&str, &[u8])] = &[\n");
    assets(&root, &root, &mut output)?;
    output.push_str("];\n");
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        output,
    )
}
