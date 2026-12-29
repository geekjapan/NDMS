// SPDX-License-Identifier: AGPL-3.0-only
// Host identification follows Nota RemoteService.cs and RemoteHub.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::LocalAddressKind;

pub(super) fn computer_name() -> String {
    #[cfg(target_os = "macos")]
    let preferred = system_name("/usr/sbin/scutil", &["--get", "ComputerName"]);
    #[cfg(not(target_os = "macos"))]
    let preferred = None;
    display_name(preferred, || {
        #[cfg(target_os = "macos")]
        {
            system_name("/bin/hostname", &[])
        }
        #[cfg(target_os = "linux")]
        {
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .or_else(|| std::env::var("HOSTNAME").ok())
        }
        #[cfg(target_os = "windows")]
        {
            std::env::var("COMPUTERNAME").ok()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            std::env::var("HOSTNAME").ok()
        }
    })
}

#[cfg(target_os = "macos")]
fn system_name(command: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(command)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())?
}

fn display_name(preferred: Option<String>, fallback: impl FnOnce() -> Option<String>) -> String {
    let clean = |name: String| {
        let text: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        (!text.is_empty()).then_some(text)
    };
    preferred
        .and_then(clean)
        .or_else(|| fallback().and_then(clean))
        .unwrap_or_else(|| "NDMS".into())
}

pub(super) fn link_badge(kind: Option<LocalAddressKind>) -> &'static str {
    if kind == Some(LocalAddressKind::Usb) {
        "usb"
    } else {
        "wifi"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_name_wins_and_missing_names_fall_back_without_control_characters() {
        assert_eq!(
            display_name(Some("  Studio Mac\n".into()), || unreachable!()),
            "Studio Mac"
        );
        assert_eq!(
            display_name(Some("   ".into()), || Some("Studio\r\nA".into())),
            "StudioA"
        );
        assert_eq!(display_name(None, || None), "NDMS");
    }

    #[test]
    fn the_usb_badge_requires_an_approved_usb_interface() {
        assert_eq!(link_badge(Some(LocalAddressKind::Usb)), "usb");
        for kind in [
            None,
            Some(LocalAddressKind::Wifi),
            Some(LocalAddressKind::Ethernet),
        ] {
            assert_eq!(link_badge(kind), "wifi");
        }
    }
}
