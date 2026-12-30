// SPDX-License-Identifier: AGPL-3.0-only

mod managed;
use super::{Preferences, Translation};
use crate::Action;
use crate::settings::loc;
use chrono::{DateTime, Local, Utc};
use eframe::egui::{Context, Ui};
pub(crate) use managed::Ready;
#[cfg(windows)]
pub(crate) use managed::apply_pending;
use managed::{Asset, Download, Installation};
use ndms_network::Network;
use semver::Version;
use serde::Deserialize;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const LATEST: &str = "https://api.github.com/repos/geekjapan/NDMS/releases/latest";
const RETRY: Duration = Duration::from_secs(30 * 60);
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, PartialEq)]
enum Check {
    Empty,
    Current,
    New(Offer),
    Failed,
}

#[derive(Debug, PartialEq)]
struct Offer {
    tag: String,
    asset: Option<Asset>,
}

#[derive(Default)]
enum Transfer {
    #[default]
    Idle,
    Downloading(Download),
    Failed,
    Ready(Ready),
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<serde_json::Value>,
}

fn compare(body: &[u8], installed: &str) -> Check {
    let Ok(Release {
        tag_name,
        draft: false,
        prerelease: false,
        assets,
    }) = serde_json::from_slice(body)
    else {
        return Check::Failed;
    };
    let tag = tag_name.strip_prefix('v').unwrap_or(&tag_name);
    let (Ok(latest), Ok(current)) = (Version::parse(tag), Version::parse(installed)) else {
        return Check::Failed;
    };
    if !latest.pre.is_empty() || !latest.build.is_empty() {
        return Check::Failed;
    }
    if latest > current {
        Check::New(Offer {
            asset: Asset::select(&tag_name, &assets),
            tag: tag_name,
        })
    } else {
        Check::Current
    }
}

fn latest(network: &Network) -> Check {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(12)))
        .http_status_as_error(false);
    let Ok(mut response) = network
        .agent(LATEST, config)
        .get(LATEST)
        .header("User-Agent", "NDMS-release-check")
        .header("Accept", "application/vnd.github+json")
        .call()
    else {
        return Check::Failed;
    };
    match response.status().as_u16() {
        404 => Check::Empty,
        200 => match response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_vec()
        {
            Ok(body) => compare(&body, env!("CARGO_PKG_VERSION")),
            Err(_) => Check::Failed,
        },
        _ => Check::Failed,
    }
}

#[derive(Default)]
pub(crate) struct Updates {
    pending: Option<Receiver<Check>>,
    outcome: Option<Check>,
    last_check_failed: bool,
    dismissed: bool,
    next: Option<Instant>,
    installation: std::sync::OnceLock<Option<Installation>>,
    approval: String,
    transfer: Transfer,
    #[cfg(test)]
    fixture: Option<std::path::PathBuf>,
    #[cfg(test)]
    test_query: Option<fn() -> Check>,
}

impl Updates {
    fn manual_check(&mut self, ctx: &Context) {
        self.dismissed = false;
        self.request(ctx);
    }

    fn request(&mut self, ctx: &Context) {
        let query = || latest(&Network::default());
        #[cfg(test)]
        let query = self.test_query.unwrap_or(query);
        self.request_with(ctx, query);
    }

    fn request_with(&mut self, ctx: &Context, query: impl FnOnce() -> Check + Send + 'static) {
        if self.pending.is_some() || self.busy() {
            return;
        }
        self.next = Some(Instant::now() + RETRY);
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("release-check".into())
            .spawn(move || {
                let _ = tx.send(query());
                ctx.request_repaint();
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(_) => self.last_check_failed = true,
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Context, prefs: &mut Preferences) {
        if let Transfer::Downloading(job) = &self.transfer {
            if !job.worker.is_finished() {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            if let Transfer::Downloading(job) = std::mem::take(&mut self.transfer) {
                let cancelled = job.cancelled();
                self.transfer = match job.worker.join() {
                    _ if cancelled => Transfer::Idle,
                    Ok(Ok(ready)) => Transfer::Ready(ready),
                    _ => {
                        crate::daily_log::error("Update download failed");
                        Transfer::Failed
                    }
                };
            }
        }
        if self.ready() {
            return;
        }
        if let Some(rx) = &self.pending {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => Check::Failed,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_secs(1));
                    return;
                }
            };
            self.last_check_failed = result == Check::Failed;
            if self.last_check_failed {
                crate::daily_log::error("Update check failed");
            } else {
                self.next = Some(Instant::now() + INTERVAL);
                if self.outcome.as_ref() != Some(&result) {
                    self.dismissed = false;
                    self.approval.clear();
                    self.transfer = Transfer::Idle;
                }
                prefs.last_update_check = Some(Utc::now().timestamp());
                self.outcome = Some(result);
            }
            self.pending = None;
        }
        if prefs.automatic_update_checks {
            if self.next.is_none_or(|next| next <= Instant::now()) {
                self.request(ctx);
            }
            if let Some(next) = self.next {
                ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
            }
        }
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.transfer, Transfer::Ready(_))
    }

    fn busy(&self) -> bool {
        self.ready() || matches!(self.transfer, Transfer::Downloading(_))
    }

    pub(crate) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        self.pending = None;
        if matches!(self.transfer, Transfer::Downloading(_))
            && let Transfer::Downloading(job) = std::mem::take(&mut self.transfer)
        {
            job.cancel();
            shutdown.join("update download", job.worker, |_| Ok(()));
        }
    }

    pub(crate) fn take_ready(&mut self) -> Option<Ready> {
        match std::mem::take(&mut self.transfer) {
            Transfer::Ready(ready) => Some(ready),
            _ => None,
        }
    }

    fn installation(&self) -> Option<&Installation> {
        self.installation
            .get_or_init(Installation::running)
            .as_ref()
    }

    pub(crate) fn notice(&mut self, ui: &mut Ui, lang: &Translation, actions: &mut Vec<Action>) {
        let Some(Check::New(offer)) = &self.outcome else {
            return;
        };
        if self.dismissed {
            return;
        }
        if let Transfer::Downloading(job) = &self.transfer {
            progress(ui, lang, job);
            return;
        }
        if offer.asset.is_some() && self.installation().is_some() {
            let label = match self.transfer {
                Transfer::Ready(_) => "Restart to update",
                Transfer::Failed => "Try again",
                _ => "Update available",
            };
            if ui
                .small_button(format!("{} {}", lang.text(label), offer.tag))
                .clicked()
            {
                if self.ready() {
                    actions.push(Action::Transition(crate::Transition::RestartSettings(
                        super::Restart::Update,
                    )));
                } else {
                    actions.push(Action::OpenUpdates { check: false });
                }
            }
        } else {
            release_link(ui, lang, offer);
        }
        if ui.small_button(lang.text("Later")).clicked() {
            self.dismissed = true;
        }
    }

    fn offer(&mut self, ui: &mut Ui, lang: &Translation) {
        let Some(Check::New(offer)) = &self.outcome else {
            return;
        };
        release_link(ui, lang, offer);
        let (Some(asset), Some(installation)) = (&offer.asset, self.installation().cloned()) else {
            ui.small(lang.text("Open the release page to update this copy of NDMS."));
            return;
        };
        match &self.transfer {
            Transfer::Downloading(job) => progress(ui, lang, job),
            Transfer::Ready(_) => {
                ui.label(lang.text(
                    "Verified. The update applies on clean exit. Restart now or continue working.",
                ));
                if ui.button(lang.text("Discard update")).clicked() {
                    self.transfer = Transfer::Idle;
                    self.approval.clear();
                }
            }
            Transfer::Idle | Transfer::Failed => {
                if cfg!(windows) && matches!(self.transfer, Transfer::Failed) {
                    ui.small(lang.text("Open the release page to update this copy of NDMS."));
                }
                ui.label(lang.text(if cfg!(windows) {
                    "Enter the Windows installer SHA-256 from an independent trusted source. The verified update applies when you quit."
                } else if cfg!(target_os = "macos") {
                    "Enter the artifact.json SHA-256 from an independent trusted source. The verified update applies when you quit."
                } else {
                    "Enter the AppImage SHA-256 from an independent trusted source. The verified update applies when you quit."
                }));
                let hash = ui.add(
                    eframe::egui::TextEdit::singleline(&mut self.approval)
                        .hint_text(loc("SHA-256"))
                        .char_limit(64)
                        .desired_width(ui.available_width()),
                );
                hash.widget_info(|| {
                    eframe::egui::WidgetInfo::labeled(
                        eframe::egui::WidgetType::TextEdit,
                        true,
                        loc("SHA-256"),
                    )
                });
                let approved = asset.approved(&self.approval);
                if !approved && self.approval.len() == 64 {
                    ui.label(lang.text("Checksum differs. Do not use this download."));
                }
                let label = if matches!(self.transfer, Transfer::Failed) {
                    "Try again"
                } else {
                    "Download and update on quit"
                };
                if ui
                    .add_enabled(approved, eframe::egui::Button::new(lang.text(label)))
                    .clicked()
                {
                    self.dismissed = false;
                    self.last_check_failed = false;
                    self.transfer = match Download::start(
                        installation,
                        asset.clone(),
                        &self.approval,
                        #[cfg(test)]
                        self.fixture.clone(),
                    ) {
                        Ok(job) => Transfer::Downloading(job),
                        Err(_) => Transfer::Failed,
                    };
                    ui.ctx().request_repaint();
                }
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, draft: &mut Preferences, checked: Option<i64>) {
        let lang = draft.translation();
        let tr = |label: &'static str| lang.text(label);
        super::settings_switch(
            ui,
            &mut draft.automatic_update_checks,
            tr("Check automatically at startup and daily"),
        );
        ui.label(tr(
            "Checks contact GitHub for public NDMS releases. No project data is sent.",
        ));
        ui.add_space(8.0);
        let time = checked
            .and_then(|secs| DateTime::from_timestamp(secs, 0))
            .map(|time| {
                time.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| tr("Never").to_owned());
        ui.label(format!("{}  {time}", tr("Last check")));
        ui.label(format!("NDMS v{}", env!("CARGO_PKG_VERSION")));
        let pending = self.pending.is_some();
        let status = if pending {
            tr("Checking for updates…")
        } else if matches!(self.transfer, Transfer::Downloading(_)) {
            tr("Downloading and verifying…")
        } else if self.ready() {
            tr("Restart to update")
        } else if matches!(self.transfer, Transfer::Failed) {
            tr("Download or validation failed. The current version is unchanged.")
        } else if self.last_check_failed {
            tr("Could not check for updates. Try again later.")
        } else {
            match self.outcome {
                Some(Check::Empty) => tr("No public NDMS release was found."),
                Some(Check::Current) => tr("NDMS is up to date."),
                Some(Check::New(_)) => tr("Update available"),
                None | Some(Check::Failed) => "",
            }
        };
        let status = ui.label(status);
        ui.ctx().accesskit_node_builder(status.id, |node| {
            node.set_live(eframe::egui::accesskit::Live::Polite);
        });
        if ui
            .add_enabled(
                !pending && !self.busy(),
                eframe::egui::Button::new(tr("Check now")),
            )
            .clicked()
        {
            self.manual_check(ui.ctx());
        }
        if !pending {
            self.offer(ui, &lang);
        }
    }
}

fn release_link(ui: &mut Ui, lang: &Translation, offer: &Offer) {
    ui.hyperlink_to(
        format!("{} {}", lang.text("Update available"), offer.tag),
        format!(
            "https://github.com/geekjapan/NDMS/releases/tag/{}",
            offer.tag
        ),
    );
}

fn progress(ui: &mut Ui, lang: &Translation, job: &Download) {
    ui.horizontal(|ui| {
        let progress = job.progress();
        if progress >= 1.0 {
            ui.label(lang.text("Verifying…"));
        } else {
            ui.add(
                eframe::egui::ProgressBar::new(progress)
                    .desired_width(92.0)
                    .show_percentage(),
            );
        }
        if ui
            .add_enabled(
                !job.cancelled(),
                eframe::egui::Button::new(lang.text("Cancel download")),
            )
            .clicked()
        {
            job.cancel();
        }
    });
}

impl super::Settings {
    pub(crate) fn open_updates(&mut self, ctx: &Context, check: bool) {
        if !self.is_open() {
            self.open();
        }
        self.page = super::Page::Updates;
        self.reveal_settings_page = true;
        if check {
            self.updates.manual_check(ctx);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The first line that reaches a proxy on this computer while `work` runs. The proxy turns every
    /// request away, so nothing leaves the computer.
    pub(crate) fn asked_of_a_proxy(work: impl FnOnce(&ndms_network::Network)) -> String {
        use std::io::{BufRead, BufReader, Write};
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = proxy.local_addr().unwrap();
        let asked = std::thread::spawn(move || {
            let (mut stream, _) = proxy.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            line.trim_end().to_owned()
        });
        let network = ndms_network::Network::new(move |name| {
            (name == "https_proxy").then(|| address.to_string().into())
        });
        work(&network);
        // If nobody asked, this connection says nothing in their place.
        drop(std::net::TcpStream::connect(address));
        asked.join().unwrap()
    }

    #[test]
    fn f1964_release_checks_and_downloads_go_through_the_proxy() {
        let asked = asked_of_a_proxy(|network| assert_eq!(latest(network), Check::Failed));
        assert_eq!(asked, "CONNECT api.github.com:443 HTTP/1.1");
        assert_eq!(
            asked_of_a_proxy(managed::tests::open_an_asset),
            "CONNECT github.com:443 HTTP/1.1"
        );
    }

    impl Updates {
        pub(crate) fn mock_release_for_test(&mut self) {
            self.test_query = Some(|| {
                Check::New(Offer {
                    tag: "v2.1.0".into(),
                    asset: None,
                })
            });
        }

        pub(crate) fn finish_check(&mut self, ctx: &Context, prefs: &mut Preferences) {
            let until = Instant::now() + Duration::from_secs(3);
            assert!(self.pending.is_some());
            while self.pending.is_some() {
                assert!(Instant::now() < until);
                self.poll(ctx, prefs);
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn f1964_only_new_stable_release_tags_offer_a_link() {
        let result = |tag, draft, prerelease| {
            let response = serde_json::json!({
                "tag_name": tag, "draft": draft, "prerelease": prerelease,
                "html_url": "https://example.invalid/", "assets": []
            });
            compare(response.to_string().as_bytes(), "0.9.0")
        };
        assert_eq!(
            result("v0.10.0", false, false),
            Check::New(Offer {
                tag: "v0.10.0".into(),
                asset: None
            })
        );
        for tag in ["0.9.0", "v0.1.99"] {
            assert_eq!(result(tag, false, false), Check::Current);
        }
        for tag in ["", "v1.0", "v1.0.0/..", "1.0.0-rc.1", "1.0.0+extra"] {
            assert_eq!(result(tag, false, false), Check::Failed);
        }
        assert_eq!(result("1.0.0", true, false), Check::Failed);
        assert_eq!(result("1.0.0", false, true), Check::Failed);
        assert_eq!(compare(b"{}", "0.9.0"), Check::Failed);
    }

    #[test]
    fn f2079_failed_checks_preserve_the_last_success_and_the_available_release() {
        let ctx = Context::default();
        let mut prefs = Preferences::default();
        let mut updates = Updates::default();
        updates.mock_release_for_test();
        updates.request(&ctx);
        updates.finish_check(&ctx, &mut prefs);
        prefs.last_update_check = Some(123);
        updates.request_with(&ctx, || Check::Failed);
        updates.finish_check(&ctx, &mut prefs);
        assert_eq!(prefs.last_update_check, Some(123));
        assert!(matches!(updates.outcome, Some(Check::New(_))));
        updates.request_with(&ctx, || Check::Current);
        updates.finish_check(&ctx, &mut prefs);
        assert_eq!(updates.outcome, Some(Check::Current));
        assert!(prefs.last_update_check.unwrap() > 123);
    }

    #[test]
    fn f2079_no_background_request_until_enabled_and_manual_checks_coalesce() {
        let ctx = Context::default();
        let mut prefs: Preferences = serde_json::from_str("{}").unwrap();
        let mut updates = Updates::default();
        updates.poll(&ctx, &mut prefs);
        assert!(updates.pending.is_none() && updates.next.is_none());
        updates.request_with(&ctx, || Check::Empty);
        updates.request_with(&ctx, || Check::Current);
        updates.finish_check(&ctx, &mut prefs);
        assert_eq!(updates.outcome, Some(Check::Empty));
        assert!(prefs.last_update_check.is_some());
        prefs.automatic_update_checks = true;
        updates.poll(&ctx, &mut prefs);
        assert!(updates.pending.is_none());
        let restored: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(restored.last_update_check, prefs.last_update_check);
        assert!(restored.automatic_update_checks);
        let mut relaunched = Updates::default();
        relaunched.mock_release_for_test();
        relaunched.poll(&ctx, &mut prefs);
        relaunched.finish_check(&ctx, &mut prefs);
        assert!(relaunched.next.unwrap() > Instant::now() + INTERVAL - Duration::from_secs(5));
        relaunched.poll(&ctx, &mut prefs);
        assert!(relaunched.pending.is_none());
        relaunched.next = Some(Instant::now());
        prefs.automatic_update_checks = false;
        relaunched.poll(&ctx, &mut prefs);
        assert!(relaunched.pending.is_none());
        prefs.automatic_update_checks = true;
        relaunched.poll(&ctx, &mut prefs);
        relaunched.finish_check(&ctx, &mut prefs);
    }
}
