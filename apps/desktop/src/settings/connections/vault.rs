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
    /// What the user reads in the system's password manager.
    #[cfg(target_os = "linux")]
    label: &'static str,
    #[cfg(target_os = "linux")]
    tool: std::path::PathBuf,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn system(
    account: String,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] label: &'static str,
) -> Option<Arc<dyn Vault>> {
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
        account,
        #[cfg(target_os = "linux")]
        label,
        #[cfg(target_os = "linux")]
        tool,
    }))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn system(_: String, _: &'static str) -> Option<Arc<dyn Vault>> {
    None
}
