// SPDX-License-Identifier: AGPL-3.0-only

use std::{env, fs};

fn main() {
    let exe = env::current_exe().unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["--version"] {
        assert!(env::var_os("NDMS_TEST_AMBIENT").is_none());
        assert_eq!(
            env::current_dir().unwrap(),
            std::path::PathBuf::from(env::var_os("NDMS_DESKTOP_STATE_DIR").unwrap())
        );
        let name = if exe.ends_with("ndms.exe") {
            "ndms-cli"
        } else {
            "ndms-desktop"
        };
        println!("{name} 2.0.0");
    } else {
        if args != ["/S", "/NDMS-STAGE"] {
            assert_eq!(env::var("NDMS_TEST_AMBIENT").unwrap(), "fixture");
        }
        let root = exe.parent().unwrap().parent().unwrap();
        let pending = root.join("restarting");
        fs::write(&pending, args.join("\n")).unwrap();
        fs::rename(pending, root.join("restarted")).unwrap();
    }
}
