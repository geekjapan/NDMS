// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{settings::Settings, theme};
use egui::{Event, FullOutput, accesskit};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Instant,
};
use ureq::{
    Body,
    http::{Request, Response},
};

#[test]
fn f2082_github_is_reached_through_the_proxy() {
    let asked = crate::settings::updates::tests::asked_of_a_proxy(|network| {
        let request = Request::post("https://github.com/login/device/code");
        let answer = network.send(request.body(Vec::new()).unwrap());
        assert!(matches!(answer, Err(Error::Failed)));
    });
    assert_eq!(asked, "CONNECT github.com:443 HTTP/1.1");
}

const DUMMY: &str = "dummy-only";
fn challenge() -> Value {
    json!({"user_code":"MOCK-CODE", "device_code":"device-only", "interval":3, "expires_in":900,
        "verification_uri":"https://wrong.invalid/"})
}

#[derive(Default)]
struct Server {
    replies: Mutex<VecDeque<(u16, Value)>>,
    calls: Mutex<Vec<Request<Vec<u8>>>>,
    waits: Mutex<Vec<u64>>,
    hold: AtomicBool,
}

impl Server {
    fn reply(&self, status: u16, body: Value) {
        self.replies.lock().unwrap().push_back((status, body));
    }

    fn grant(&self) {
        self.reply(200, challenge());
        self.reply(200, json!({"access_token":DUMMY, "scope":"public_repo"}));
        self.reply(200, json!({"login":"mock-user"}));
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Http for Server {
    fn send(&self, request: Request<Vec<u8>>) -> Result<Response<Body>, Error> {
        self.calls.lock().unwrap().push(request);
        let (status, value) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(Error::Failed)?;
        Ok(Response::builder()
            .status(status)
            .body(Body::builder().data(serde_json::to_vec(&value).unwrap()))
            .unwrap())
    }

    fn wait(&self, stop: &Receiver<()>, seconds: u64) -> Result<(), Error> {
        self.waits.lock().unwrap().push(seconds);
        if self.hold.load(SeqCst) {
            let _ = stop.recv_timeout(Duration::from_secs(5));
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Memory {
    stored: AtomicBool,
    refused: AtomicBool,
    /// Reading fails, or waits until this is taken back.
    unreadable: AtomicBool,
    hold: AtomicBool,
    reads: AtomicUsize,
    writes: AtomicUsize,
    deletes: AtomicUsize,
}

impl Vault for Memory {
    fn load(&self) -> Result<Option<Token>, Error> {
        self.reads.fetch_add(1, SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        while self.hold.load(SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.unreadable.load(SeqCst) {
            return Err(Error::Failed);
        }
        Ok(self.stored.load(SeqCst).then(|| Token(DUMMY.into())))
    }

    fn save(&self, token: &Token) -> bool {
        self.writes.fetch_add(1, SeqCst);
        if self.refused.load(SeqCst) || token.0 != DUMMY {
            return false;
        }
        self.stored.store(true, SeqCst);
        true
    }

    fn forget(&self) -> bool {
        self.deletes.fetch_add(1, SeqCst);
        if self.refused.load(SeqCst) {
            return false;
        }
        self.stored.store(false, SeqCst);
        true
    }
}

struct Screen {
    root: tempfile::TempDir,
    ctx: egui::Context,
    settings: Settings,
    server: Arc<Server>,
}

fn node<'a>(frame: &'a FullOutput, text: &str) -> Option<&'a (accesskit::NodeId, accesskit::Node)> {
    frame
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(text) || n.value() == Some(text))
}

impl Screen {
    fn new(vault: Option<Arc<Memory>>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.);
        let server = Arc::new(Server::default());
        let mut settings = Settings::with_state_root(Some(root.path()));
        settings.connections.client = Some(Client {
            id: "mock-id".into(),
            http: server.clone(),
            vault: vault.map(|v| v as Arc<dyn Vault>),
        });
        settings.open();
        Self {
            root,
            ctx,
            settings,
            server,
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 900.),
                )),
                events,
                ..Default::default()
            },
            |ctx| self.settings.show(ctx, true, &[], &[], None, |_, _, _| {}),
        )
    }

    fn until(&mut self, label: &str) -> FullOutput {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let frame = self.draw(vec![]);
            if node(&frame, label).is_some() {
                return frame;
            }
            assert!(Instant::now() < end, "missing {label}");
            std::thread::yield_now();
        }
    }

    fn shows(&mut self, label: &str) -> bool {
        node(&self.draw(vec![]), label).is_some()
    }

    /// Leave Connections and open it again.
    fn revisit(&mut self) {
        self.click("Appearance");
        self.click("Connections");
    }

    fn click(&mut self, label: &str) -> FullOutput {
        let frame = self.until(label);
        let target = node(&frame, label).unwrap().0;
        self.draw(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )])
    }
}

#[test]
fn f2082_unconfigured_settings_explain_setup_and_disable_connection() {
    let mut screen = Screen::new(None);
    screen.settings.connections = Connections::configured();
    screen.click("Connections");
    let page = screen.until("Connect to GitHub");
    assert!(node(&page, "Connect to GitHub").unwrap().1.is_disabled());
    assert!(
        page.platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, n)| n
                .value()
                .is_some_and(|s| s.contains("NDMS_GITHUB_CLIENT_ID")))
    );
    assert_eq!(screen.server.count(), 0);
}

#[test]
fn f2082_code_requires_consent_and_cancels_on_navigation_or_close() {
    let vault = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(vault.clone()));
    screen.server.hold.store(true, SeqCst);
    screen.click("Connections");
    screen.until("Connect to GitHub");
    assert_eq!(screen.server.count(), 0);
    // Opening the page looks for a saved connection once
    // (PreferencesWindow.Connections.cs:118, GitHubThemeRegistry.Connection.cs:94).
    assert_eq!(vault.reads.load(SeqCst), 1);
    for (i, cancel) in ["Cancel connection", "Appearance", "Cancel"]
        .into_iter()
        .enumerate()
    {
        screen.server.reply(200, challenge());
        screen.click("Connect to GitHub");
        let code = screen.until("MOCK-CODE");
        assert!(code.platform_output.commands.is_empty());
        assert!(
            matches!(&screen.click("Copy code").platform_output.commands[..],
            [egui::OutputCommand::CopyText(value)] if value == "MOCK-CODE")
        );
        assert!(
            matches!(&screen.click("Open GitHub").platform_output.commands[..],
            [egui::OutputCommand::OpenUrl(link)] if link.url == "https://github.com/login/device")
        );
        screen.click(cancel);
        if cancel == "Cancel" {
            screen.settings.open();
        }
        if cancel == "Appearance" {
            screen.click("Connections");
        }
        screen.until("Connect to GitHub");
        assert_eq!(screen.server.count(), i + 1);
        assert_eq!(vault.writes.load(SeqCst), 0);
    }
    assert_eq!(vault.reads.load(SeqCst), 1);
}

#[test]
fn f2082_device_polling_backs_off_and_restore_checks_identity_before_disconnect() {
    let vault = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(vault.clone()));
    screen.server.reply(200, challenge());
    for error in ["authorization_pending", "slow_down"] {
        screen.server.reply(200, json!({"error":error}));
    }
    screen
        .server
        .reply(200, json!({"access_token":DUMMY, "scope":"public_repo"}));
    screen.server.reply(200, json!({"login":"mock-user"}));
    screen.click("Connections");
    screen.click("Connect to GitHub");
    screen.until("Saved in the system password store.");
    assert_eq!(vault.writes.load(SeqCst), 1);
    assert_eq!(*screen.server.waits.lock().unwrap(), [3, 3, 8]);
    {
        let calls = screen.server.calls.lock().unwrap();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[0].uri(), "https://github.com/login/device/code");
        assert!(calls[0].body() == b"client_id=mock-id&scope=public_repo");
        for call in &calls[..4] {
            assert_eq!(call.method(), "POST");
            assert!(!call.headers().contains_key("authorization"));
        }
        for call in &calls[1..4] {
            assert_eq!(call.uri(), "https://github.com/login/oauth/access_token");
            assert!(
                call.body()
                    .starts_with(b"client_id=mock-id&device_code=device-only&grant_type=")
            );
        }
        assert_eq!(calls[4].uri(), "https://api.github.com/user");
        assert!(calls[4].headers()["authorization"].is_sensitive());
        assert!(calls[4].headers()["authorization"] == format!("Bearer {DUMMY}"));
    }
    screen.click("Apply");
    let prefs = serde_json::to_string(&screen.settings.current).unwrap();
    assert!(
        !prefs.contains(DUMMY) && !prefs.contains("mock-user") && !prefs.contains("device-only")
    );
    assert_eq!(screen.root.path().read_dir().unwrap().count(), 0);
    drop(screen);
    let mut reopened = Screen::new(Some(vault.clone()));
    let reads = vault.reads.load(SeqCst);
    reopened.server.reply(200, json!({"login":"renamed-user"}));
    // Without a button (PreferencesWindow.Connections.cs:118).
    reopened.click("Connections");
    reopened.until("GitHub · @renamed-user");
    assert_eq!(vault.reads.load(SeqCst), reads + 1);
    reopened.click("Disconnect");
    reopened.until("Connect to GitHub");
    assert!(!vault.stored.load(SeqCst));
    assert_eq!(vault.deletes.load(SeqCst), 1);
    // Nothing is left to restore in this run (GitHubThemeRegistry.Connection.cs:61).
    reopened.revisit();
    reopened.until("Connect to GitHub");
    assert!(!reopened.shows("Restore saved connection"));
    assert_eq!(vault.reads.load(SeqCst), reads + 1);
    assert_eq!(reopened.server.count(), 1);
}

#[test]
fn f2082_missing_or_refusing_vault_keeps_only_the_session() {
    let vault = Arc::new(Memory::default());
    vault.refused.store(true, SeqCst);
    for store in [None, Some(vault.clone())] {
        let mut screen = Screen::new(store);
        screen.server.grant();
        screen.click("Connections");
        screen.click("Connect to GitHub");
        screen.until("Connected for this session only. The password store is unavailable or refused the save.");
        screen.click("Cancel");
        screen.settings.open();
        screen.until("GitHub · @mock-user");
        screen.click("Disconnect");
        screen.until("Connect to GitHub");
    }
    assert_eq!(vault.writes.load(SeqCst), 1);
    assert_eq!(vault.deletes.load(SeqCst), 0);
    assert!(!vault.stored.load(SeqCst));
}

#[test]
fn f2082_offline_restore_retains_saved_access_and_revocation_reports_delete_failure() {
    let vault = Arc::new(Memory::default());
    vault.stored.store(true, SeqCst);
    let mut screen = Screen::new(Some(vault.clone()));
    screen.click("Connections");
    screen.click("Restore saved connection");
    screen.until("GitHub request failed. Try again.");
    assert!(vault.stored.load(SeqCst));
    assert_eq!(vault.deletes.load(SeqCst), 0);
    vault.refused.store(true, SeqCst);
    screen.server.reply(401, json!({}));
    screen.click("Restore saved connection");
    screen.until("Retry removal");
    assert!(vault.stored.load(SeqCst));
    vault.refused.store(false, SeqCst);
    screen.click("Retry removal");
    screen.until("Connect to GitHub");
    assert!(!vault.stored.load(SeqCst));
}

#[test]
fn f2082_denial_expiry_invalid_login_and_redirect_never_persist() {
    let vault = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(vault.clone()));
    screen.click("Connections");
    for error in ["access_denied", "expired_token"] {
        screen.server.reply(200, challenge());
        screen.server.reply(200, json!({"error":error}));
        screen.click("Connect to GitHub");
        screen.until("Approval was denied or the code expired.");
    }
    let mut expired = challenge();
    expired["expires_in"] = json!(0);
    screen.server.reply(200, expired);
    screen.click("Connect to GitHub");
    screen.until("Approval was denied or the code expired.");
    assert_eq!(screen.server.count(), 5);
    screen.server.reply(200, challenge());
    screen
        .server
        .reply(200, json!({"access_token":DUMMY, "scope":"public_repo"}));
    screen.server.reply(200, json!({"login":"../someone"}));
    screen.click("Connect to GitHub");
    screen.until("GitHub request failed. Try again.");
    screen.server.reply(302, challenge());
    screen.click("Connect to GitHub");
    screen.until("GitHub request failed. Try again.");
    assert_eq!(screen.server.count(), 9);
    assert_eq!(vault.writes.load(SeqCst), 0);
}

mod proxies;
mod restore;
mod submission;

#[test]
fn f2082_the_client_id_comes_from_the_start_or_else_from_the_build() {
    // GitHubThemeRegistry.Connection.cs:19-22.
    for (start, build, id) in [
        (None, None, None),
        (Some(" own-1\n"), Some("built_2"), Some("own-1")),
        (Some("  "), Some("built_2"), Some("built_2")),
        (None, Some(" built_2 "), Some("built_2")),
        (Some("own-1"), None, Some("own-1")),
        (Some("two words"), Some("built_2"), Some("built_2")),
        (Some("a&scope=repo"), None, None),
        (None, Some("../built"), None),
    ] {
        let found = github::client_id(start, build);
        assert_eq!(found.as_deref(), id, "{start:?} {build:?}");
    }
    assert_eq!(github::client_id(Some(&"a".repeat(129)), None), None);
}

#[test]
fn f2082_wrong_or_missing_scope_and_oversized_responses_stop_before_identity() {
    let store = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(store.clone()));
    screen.click("Connections");
    for reply in [
        json!({"access_token":DUMMY, "scope":"repo"}),
        json!({"access_token":DUMMY}),
        json!({"access_token":DUMMY, "scope":"public_repo", "padding":"x".repeat(4*1024*1024)}),
    ] {
        screen.server.reply(200, challenge());
        screen.server.reply(200, reply);
        screen.click("Connect to GitHub");
        screen.until("GitHub request failed. Try again.");
        assert!(
            screen
                .server
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|r| !r.headers().contains_key("authorization"))
        );
    }
    assert_eq!(screen.server.count(), 6);
    assert_eq!(store.writes.load(SeqCst), 0);
}
