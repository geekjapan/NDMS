// SPDX-License-Identifier: AGPL-3.0-only

use std::{env, fs};

fn main() {
    let exe = env::current_exe().unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["--version"] {
        let name = if exe.ends_with("ndms.exe") {
            "ndms-cli"
        } else {
            "ndms-desktop"
        };
        println!("{name} 2.0.0");
    } else {
        fs::write(
            exe.parent().unwrap().parent().unwrap().join("restarted"),
            args.join("\n"),
        )
        .unwrap();
    }
}
