// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Error, Native, Token, Vault};
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

impl Native {
    fn run(&self, args: &[&str], input: Option<&Token>) -> io::Result<Option<String>> {
        let mut child = Command::new(&self.tool)
            .args(args)
            .args(["service", "NDMS", "account", &self.account])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = (|| {
            let mut stdin = child.stdin.take().unwrap();
            if let Some(token) = input {
                stdin.write_all(token.0.as_bytes())?;
            }
            drop(stdin);
            while Instant::now() < deadline {
                if let Some(status) = child.try_wait()? {
                    if !status.success() {
                        return Ok(None);
                    }
                    let mut text = String::new();
                    child
                        .stdout
                        .take()
                        .unwrap()
                        .take(1026)
                        .read_to_string(&mut text)?;
                    return Ok(Some(text));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(io::ErrorKind::TimedOut.into())
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

impl Vault for Native {
    fn load(&self) -> Result<Option<Token>, Error> {
        self.run(&["lookup"], None)
            .map_err(|_| Error::Failed)?
            .map(|value| Token::parse(value.trim_end_matches('\n').to_owned()))
            .transpose()
    }

    fn save(&self, token: &Token) -> bool {
        let label = format!("--label={}", self.label);
        matches!(self.run(&["store", &label], Some(token)), Ok(Some(_)))
    }

    fn forget(&self) -> bool {
        matches!(self.run(&["clear"], None), Ok(Some(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn f2082_linux_store_uses_private_pipes_and_scoped_attributes() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("mock-tool");
        fs::write(
            &tool,
            r#"#!/bin/sh
action=$1
shift
if [ "$action" = store ]; then
  [ "$1" = '--label=NDMS (GitHub themes)' ] || exit 2
  shift
fi
[ "$#" = 4 ] && [ "$*" = "service NDMS account github-themes-mock" ] || exit 2
case "$action" in
  store) [ "$(wc -c)" -eq 16 ] ;;
  lookup) printf '%016d\n' 0 ;;
  clear) exit 0 ;;
  *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        let vault = Native {
            account: "github-themes-mock".into(),
            label: "NDMS (GitHub themes)",
            tool,
        };
        assert!(vault.save(&Token("0".repeat(16))));
        assert!(vault.load().unwrap().unwrap().0 == "0".repeat(16));
        assert!(vault.forget());
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
        let other = Native {
            account: "unrelated".into(),
            ..vault
        };
        assert!(!other.save(&Token("0".repeat(16))));
        assert!(other.load().unwrap().is_none());
        assert!(!other.forget());
    }
}
