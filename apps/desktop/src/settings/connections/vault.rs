// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Error, Token, Vault};
use std::sync::Arc;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
struct Native {
    account: String,
    #[cfg(target_os = "linux")]
    tool: std::path::PathBuf,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn system(id: &str) -> Option<Arc<dyn Vault>> {
    #[cfg(target_os = "linux")]
    let tool = [
        "/usr/bin/secret-tool",
        "/bin/secret-tool",
        "/run/current-system/sw/bin/secret-tool",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .find(|path| path.is_file())?;
    Some(Arc::new(Native {
        account: format!("github-themes-{id}"),
        #[cfg(target_os = "linux")]
        tool,
    }))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn system(_: &str) -> Option<Arc<dyn Vault>> {
    None
}
