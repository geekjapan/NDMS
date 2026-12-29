// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures_lite::{StreamExt, future::or};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy};

use super::{Mode, Options};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const TIMEOUT: Duration = Duration::from_secs(4);

fn settings<'a>(
    dialog: &'a Options,
    mode: Mode,
    token: &'a str,
) -> HashMap<&'static str, Value<'a>> {
    let mut options = HashMap::from([
        ("handle_token", Value::from(token)),
        ("modal", Value::from(true)),
    ]);
    if mode == Mode::Save {
        if !dialog.file_name.is_empty() {
            options.insert("current_name", Value::from(dialog.file_name.as_str()));
        }
    } else {
        options.insert("directory", Value::from(mode == Mode::Folder));
        options.insert("multiple", Value::from(dialog.many(mode)));
    }
    if let Some(dir) = dialog.directory.as_ref().filter(|path| path.is_absolute()) {
        let mut bytes = dir.as_os_str().as_bytes().to_vec();
        bytes.push(0);
        options.insert("current_folder", Value::from(bytes));
    }
    if !dialog.filters.is_empty() && mode != Mode::Folder {
        let filters: Vec<_> = dialog
            .filters
            .iter()
            .map(|(label, extensions)| {
                let globs: Vec<_> = extensions
                    .iter()
                    .map(|extension| {
                        let glob = if extension == "*" {
                            "*".to_owned()
                        } else {
                            format!("*.{extension}")
                        };
                        (0u32, glob)
                    })
                    .collect();
                (label.as_str(), globs)
            })
            .collect();
        options.insert("filters", Value::from(filters));
    }
    options
}

// None means that the portal failed. Cancel is a completed, empty selection.
fn selection(
    many: bool,
    status: u32,
    mut data: HashMap<String, OwnedValue>,
) -> Option<Vec<PathBuf>> {
    match status {
        1 => return Some(Vec::new()),
        0 => {}
        _ => return None,
    }
    let uris = Vec::<String>::try_from(data.remove("uris")?).ok()?;
    if uris.is_empty() || (!many && uris.len() != 1) {
        return None;
    }
    uris.into_iter()
        .map(|uri| {
            let url = url::Url::parse(&uri).ok()?;
            if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
                return None;
            }
            let path = url.to_file_path().ok()?;
            (path.is_absolute() && !path.as_os_str().as_bytes().contains(&0)).then_some(path)
        })
        .collect()
}

// A portal request handle acknowledges receipt, not the presence of a chooser.
struct Focus {
    deadline: Instant,
    shown: bool,
    active_since: Option<Instant>,
}

impl Focus {
    fn new(start: Instant) -> Self {
        Self {
            deadline: start + TIMEOUT,
            shown: false,
            active_since: None,
        }
    }

    fn observe(&mut self, active: bool, now: Instant) -> bool {
        if !active {
            self.shown |= self.active_since.take().is_some() || now >= self.deadline;
            return false;
        }
        let since = *self.active_since.get_or_insert(now);
        if self.shown {
            now.saturating_duration_since(since.max(self.deadline)) >= TIMEOUT
        } else {
            now >= self.deadline
        }
    }

    fn finish(self, paths: Vec<PathBuf>, active: bool) -> Option<Vec<PathBuf>> {
        (!paths.is_empty() || self.shown || !active).then_some(paths)
    }
}

pub(super) async fn choose(
    dialog: Options,
    mode: Mode,
    ctx: eframe::egui::Context,
) -> Option<Vec<PathBuf>> {
    let mut focus = Focus::new(Instant::now());
    let active = || ctx.input(|input| input.focused);
    focus.observe(active(), Instant::now());
    let token = "ndms";
    let connect = async {
        let bus = Connection::session().await.ok()?;
        let id = bus
            .unique_name()?
            .as_str()
            .trim_start_matches(':')
            .replace('.', "_");
        let path = format!("{DESKTOP}/request/{id}/{token}");
        let request = Proxy::new_owned(
            bus.clone(),
            SERVICE,
            path.clone(),
            "org.freedesktop.portal.Request",
        )
        .await
        .ok()?;
        // Subscribe first so an immediate Cancel cannot be lost between method and signal.
        let signals = request.receive_signal("Response").await.ok()?;
        let owners = request.receive_owner_changed().await.ok()?;
        let portal = Proxy::new_owned(bus, SERVICE, DESKTOP, "org.freedesktop.portal.FileChooser")
            .await
            .ok()?;
        Some((request, signals, owners, portal, path))
    };
    let (request, mut signals, mut owners, portal, path) = or(connect, async {
        async_io::Timer::after(TIMEOUT).await;
        None
    })
    .await?;
    let receive = async {
        let method = if mode == Mode::Save {
            "SaveFile"
        } else {
            "OpenFile"
        };
        let title = if dialog.title.is_empty() {
            "Choose a file"
        } else {
            &dialog.title
        };
        // The portal must acknowledge the request even if a different app has focus.
        let reply = or(
            async {
                portal
                    .call_method(method, &("", title, settings(&dialog, mode, token)))
                    .await
                    .ok()
            },
            async {
                async_io::Timer::after(TIMEOUT).await;
                None
            },
        )
        .await?;
        let owner = reply.header().sender()?.as_str().to_owned();
        let handle: OwnedObjectPath = reply.body().deserialize().ok()?;
        if handle.as_str() != path {
            return None;
        }
        or(signals.next(), async {
            while let Some(Some(name)) = owners.next().await {
                if name.as_str() != owner {
                    break;
                }
            }
            None
        })
        .await
    };
    let response = or(receive, async {
        while !focus.observe(active(), Instant::now()) {
            async_io::Timer::after(Duration::from_millis(40)).await;
        }
        None
    })
    .await;
    let Some(response) = response else {
        let _ = or(
            async { request.call_noreply("Close", &()).await.ok() },
            async {
                async_io::Timer::after(Duration::from_millis(250)).await;
                None
            },
        )
        .await;
        return None;
    };
    let (status, data) = response.body().deserialize().ok()?;
    let paths = selection(dialog.many(mode), status, data)?;
    focus.finish(paths, active())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_acknowledged_but_invisible_picker_expires_only_while_the_owner_is_active() {
        let start = Instant::now();
        let mut unfocused = Focus::new(start);
        assert!(!unfocused.observe(false, start));
        assert!(!unfocused.observe(false, start + TIMEOUT));
        assert!(!unfocused.observe(true, start + TIMEOUT * 3));
        assert!(unfocused.observe(true, start + TIMEOUT * 4));
        let mut focus = Focus::new(start);
        assert!(!focus.observe(true, start));
        assert!(focus.observe(true, start + TIMEOUT));
        assert!(!focus.shown);
        assert!(!focus.observe(false, start + TIMEOUT));
        assert!(!focus.observe(false, start + TIMEOUT * 4));
        assert!(focus.shown);
        assert!(!focus.observe(true, start + TIMEOUT * 5));
        assert!(focus.observe(true, start + TIMEOUT * 6));
    }

    #[test]
    fn cancel_is_final_if_the_dialog_owns_focus_or_previously_took_it() {
        let start = Instant::now();
        assert_eq!(Focus::new(start).finish(vec![], false), Some(vec![]));
        assert_eq!(Focus::new(start).finish(vec![], true), None);
        let mut shown = Focus::new(start);
        assert!(!shown.observe(true, start));
        assert!(!shown.observe(false, start));
        assert!(!shown.observe(true, start));
        assert!(!shown.observe(true, start + TIMEOUT));
        assert_eq!(shown.finish(vec![], true), Some(vec![]));
    }

    fn results(uris: &[&str]) -> HashMap<String, OwnedValue> {
        HashMap::from([(
            "uris".to_owned(),
            OwnedValue::try_from(Value::from(uris.to_vec())).unwrap(),
        )])
    }

    #[test]
    fn cancellation_is_final_and_failure_requests_the_builtin_chooser() {
        assert_eq!(selection(false, 1, HashMap::new()), Some(vec![]));
        assert_eq!(selection(false, 2, HashMap::new()), None);
        assert_eq!(selection(false, 0, HashMap::new()), None);
        assert_eq!(selection(false, 0, results(&[])), None);
    }

    #[test]
    fn accepts_complete_local_byte_paths_only() {
        let uris = ["file:///tmp/a%20b", "file:///tmp/c%FF"];
        let paths = selection(true, 0, results(&uris)).unwrap();
        assert_eq!(paths[0], PathBuf::from("/tmp/a b"));
        assert_eq!(paths[1].as_os_str().as_bytes(), b"/tmp/c\xff");
        assert_eq!(selection(false, 0, results(&uris)), None);
        for bad in [
            "https://example.invalid/a",
            "file://server/tmp/a",
            "file:///tmp/%00",
            "file:///tmp/a?b",
        ] {
            assert_eq!(selection(true, 0, results(&[uris[0], bad])), None);
        }
    }

    #[test]
    fn options_match_portal_wire_types_and_modes() {
        let dialog = Options {
            file_name: "out.wav".into(),
            directory: Some("/tmp".into()),
            filters: vec![("Audio".into(), vec!["wav".into()])],
            ..Default::default()
        };
        let open = settings(&dialog, Mode::Many, "token");
        assert_eq!(open["filters"].value_signature().to_string(), "a(sa(us))");
        assert_eq!(open["current_folder"].value_signature().to_string(), "ay");
        assert_eq!(open["multiple"], Value::from(true));
        assert!(!open.contains_key("current_name"));
        let save = settings(&dialog, Mode::Save, "token");
        assert_eq!(save["current_name"], Value::from("out.wav"));
        assert!(!save.contains_key("multiple"));
        let folders = settings(&dialog, Mode::Folder, "token");
        assert_eq!(folders["directory"], Value::from(true));
        assert!(!folders.contains_key("filters"));
        assert_eq!(folders["multiple"], Value::from(false));
        let several = Options {
            folders: true,
            ..Default::default()
        };
        let folders = settings(&several, Mode::Folder, "token");
        assert_eq!(folders["directory"], Value::from(true));
        assert_eq!(folders["multiple"], Value::from(true));
    }
}
