// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::{fs, path::PathBuf};

impl Screen {
    pub(super) fn theme(&mut self) -> PathBuf {
        let directory = self.root.path().join("Themes");
        fs::create_dir(&directory).unwrap();
        let path = directory.join("private-filename.json");
        let mut data = theme::templates().studio.data().clone();
        data["id"] = json!("synthetic-night");
        data["name"] = json!("Synthetic Night");
        data["colors"]["Panel"] = json!("#ffabcdef");
        data["extra"] = json!("local-only");
        fs::write(&path, format!("// private comment\n{data}")).unwrap();
        self.settings.open();
        self.draw(vec![]);
        path
    }

    pub(super) fn menu(&mut self, label: &str) -> FullOutput {
        let frame = self.until(label);
        let bounds = node(&frame, label).unwrap().1.bounds().unwrap();
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        );
        let mouse = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.draw(vec![Event::PointerMoved(pos), mouse(true)]);
        self.draw(vec![mouse(false)]);
        self.draw(vec![])
    }
}

#[test]
fn f2082_only_local_cards_offer_submission_and_require_separate_approval() {
    let mut screen = Screen::new(None);
    let path = screen.theme();
    let before = fs::read(&path).unwrap();
    let builtin = screen.menu("Studio Dark");
    assert!(node(&builtin, "Duplicate").is_some());
    assert!(node(&builtin, "Submit theme…").is_none());
    screen.draw(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let local = screen.menu("Synthetic Night");
    assert!(node(&local, "Submit theme…").is_some());
    screen.click("Submit theme…");
    screen.until("Connect to GitHub");
    assert_eq!(screen.server.count(), 0);
    screen.server.grant();
    screen.click("Connect to GitHub");
    let review = screen.until("Open pull request");
    assert!(node(&review, "Open pull request").unwrap().1.is_disabled());
    assert!(node(&review, "GitHub · @mock-user").is_some());
    assert!(node(&review, "Synthetic Night").is_some());
    screen.click("Open pull request");
    assert_eq!(screen.server.count(), 3);
    screen.click("I own this theme and agree to publish it.");
    let review = screen.until("Open pull request");
    assert!(!node(&review, "Open pull request").unwrap().1.is_disabled());
    screen.click("Cancel submission");
    let page = screen.draw(vec![]);
    assert!(node(&page, "Open pull request").is_none());
    assert_eq!(screen.server.count(), 3);
    assert_eq!(fs::read(path).unwrap(), before);
}

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TIP: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const UPSTREAM: &str = "/repos/nota-daw/nota-themes-registry";
const FORK: &str = "/repos/mock-user/nota-themes-registry";
const FILE: &str = "contents/themes/synthetic-night.json";
const FAILED: &str = "The submission failed. Check the registry and your fork before retrying.";

fn fork() -> Value {
    json!({"fork":true,"full_name":"mock-user/nota-themes-registry",
        "source":{"full_name":"nota-daw/nota-themes-registry"}})
}

impl Server {
    fn unpublished(&self) {
        self.reply(200, json!({"default_branch":"registry/v1"}));
        self.reply(404, json!({}));
        self.reply(200, json!([]));
        self.reply(200, json!({"object":{"sha":BASE}}));
    }

    fn create_fork(&self) {
        self.unpublished();
        self.reply(404, json!({}));
        self.reply(202, json!({}));
        self.reply(404, json!({}));
        self.reply(200, fork());
        self.reply(200, json!({"object":{"sha":BASE}}));
        self.reply(404, json!({}));
        self.reply(201, json!({}));
        self.reply(404, json!({}));
        self.reply(201, json!({}));
    }
}

impl Screen {
    fn review(&mut self) -> PathBuf {
        let path = self.theme();
        self.menu("Synthetic Night");
        self.click("Submit theme…");
        self.server.grant();
        self.click("Connect to GitHub");
        self.until("Open pull request");
        path
    }

    fn publish(&mut self) {
        self.click("I own this theme and agree to publish it.");
        self.click("Open pull request");
    }

    fn preview(&mut self) -> String {
        self.click("Preview public JSON");
        let page = self.draw(vec![]);
        let text = page
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.value())
            .find(|text| text.starts_with("{\n"))
            .unwrap()
            .to_owned();
        self.click("Preview public JSON");
        text
    }
}

#[test]
fn f2082_approved_bytes_reach_only_the_registry_fork_and_return_a_fixed_pr_link() {
    use crate::{Action, Desktop};
    use base64::{Engine, engine::general_purpose::STANDARD};

    let mut screen = Screen::new(None);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &screen.ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetVolume {
            track,
            value: 0.24,
        }]),
        &screen.ctx,
    );
    assert!(app.dirty());

    let path = screen.review();
    let preview = screen.preview();
    let data: Value = serde_json::from_str(&preview).unwrap();
    assert_eq!(data["colors"]["Panel"], "#ABCDEF");
    assert_eq!(data["id"], "synthetic-night");
    assert!(data.get("extra").is_none());
    for excluded in ["private comment", "private-filename", "local-only", DUMMY] {
        assert!(!preview.contains(excluded));
    }
    fs::write(&path, "changed after preview").unwrap();
    screen.server.create_fork();
    screen.server.reply(
        201,
        json!({"number":42, "html_url":"https://wrong.invalid/"}),
    );
    screen.publish();
    let page = screen.until("View pull request");
    let pr = "https://github.com/nota-daw/nota-themes-registry/pull/42";
    assert!(node(&page, pr).is_some());
    assert!(page.platform_output.commands.is_empty());
    assert!(
        matches!(&screen.click("View pull request").platform_output.commands[..],
        [egui::OutputCommand::OpenUrl(link)] if link.url == pr)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "changed after preview");

    let branch = format!(
        "nota-theme-{}",
        &ndms_catalog::sha256(preview.as_bytes())[..16]
    );
    let calls = screen.server.calls.lock().unwrap();
    let submission = &calls[3..];
    for call in submission {
        assert_eq!(call.uri().scheme_str(), Some("https"));
        assert_eq!(call.uri().host(), Some("api.github.com"));
        assert!(call.headers()["authorization"].is_sensitive());
        assert!(!call.uri().to_string().contains(DUMMY));
    }
    let events: Vec<_> = submission
        .iter()
        .map(|r| format!("{} {}", r.method(), r.uri().path_and_query().unwrap()))
        .collect();
    assert_eq!(
        events,
        [
            format!("GET {UPSTREAM}"),
            format!("GET {UPSTREAM}/{FILE}?ref=registry%2Fv1"),
            format!("GET {UPSTREAM}/pulls?state=open&head=mock-user%3A{branch}"),
            format!("GET {UPSTREAM}/git/ref/heads/registry%2Fv1"),
            format!("GET {FORK}"),
            format!("POST {UPSTREAM}/forks"),
            format!("GET {FORK}"),
            format!("GET {FORK}"),
            format!("GET {FORK}/git/ref/heads/registry%2Fv1"),
            format!("GET {FORK}/git/ref/heads/{branch}"),
            format!("POST {FORK}/git/refs"),
            format!("GET {FORK}/{FILE}?ref={branch}"),
            format!("PUT {FORK}/{FILE}"),
            format!("POST {UPSTREAM}/pulls"),
        ]
    );
    let body = |i: usize| serde_json::from_slice::<Value>(submission[i].body()).unwrap();
    assert_eq!(body(5), json!({"default_branch_only":true}));
    assert_eq!(
        body(10),
        json!({"ref":format!("refs/heads/{branch}"),"sha":BASE})
    );
    assert_eq!(body(12)["branch"], branch);
    assert!(
        STANDARD
            .decode(body(12)["content"].as_str().unwrap())
            .unwrap()
            == preview.as_bytes()
    );
    assert_eq!(
        body(13),
        json!({"title":"Add theme Synthetic Night","head":format!("mock-user:{branch}"),"base":"registry/v1"})
    );
    drop(calls);
    screen.click("Apply");
    app.settings = screen.settings;
    app.dispatch(Action::Undo, &screen.ctx);
    assert!(!app.dirty());
    app.dispatch(Action::Redo, &screen.ctx);
    assert!(app.dirty());
    let project = screen.root.path().join("synthetic.nota");
    assert!(app.save_to(&screen.ctx, &project, false));
    let saved = ndms_project::ProjectDocument::open(&project).unwrap();
    assert!((saved.manifest()["tracks"][1]["volume"].as_f64().unwrap() - 0.24).abs() < 1e-6);
    let manifest = saved.manifest().to_string();
    assert!(!manifest.contains(DUMMY) && !manifest.contains("mock-user"));
    assert_eq!(screen.server.count(), 17);
}

#[test]
fn f2082_published_and_pending_themes_skip_writes_and_a_racing_pr_is_reused() {
    let mut screen = Screen::new(None);
    screen.review();
    screen.server.reply(200, json!({"default_branch":"main"}));
    screen.server.reply(200, json!({"type":"file"}));
    screen.publish();
    screen.until("This theme ID is already published.");
    assert_eq!(screen.server.count(), 5);

    screen.click("Appearance");
    screen.menu("Synthetic Night");
    screen.click("Submit theme…");
    screen.server.reply(200, json!({"default_branch":"main"}));
    screen.server.reply(404, json!({}));
    screen.server.reply(200, json!([{"number":6}]));
    screen.publish();
    screen.until("https://github.com/nota-daw/nota-themes-registry/pull/6");
    assert!(
        screen.server.calls.lock().unwrap()[3..]
            .iter()
            .all(|r| r.method() == "GET")
    );

    screen.click("Appearance");
    screen.menu("Synthetic Night");
    screen.click("Submit theme…");
    screen.server.create_fork();
    screen.server.reply(422, json!({}));
    screen.server.reply(200, json!([{"number":7}]));
    screen.publish();
    screen.until("https://github.com/nota-daw/nota-themes-registry/pull/7");
    assert_eq!(
        screen
            .server
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.uri().path().ends_with("/pulls") && r.method() == "POST")
            .count(),
        1
    );
}

#[test]
fn f2082_resume_requires_an_identical_file_and_no_unrelated_changes() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut screen = Screen::new(None);
    screen.review();
    let payload = STANDARD.encode(screen.preview());
    for attempt in 0..4 {
        screen.server.unpublished();
        screen.server.reply(200, fork());
        screen.server.reply(200, json!({"object":{"sha":BASE}}));
        screen.server.reply(200, json!({"object":{"sha":TIP}}));
        match attempt {
            0 => screen.server.reply(404, json!({})),
            1 => screen
                .server
                .reply(200, json!({"content":STANDARD.encode("other")})),
            _ => {
                screen
                    .server
                    .reply(200, json!({"content":format!("{payload}\n")}));
                let mut files =
                    vec![json!({"status":"added","filename":"themes/synthetic-night.json"})];
                if attempt == 2 {
                    files.push(json!({"status":"modified","filename":"unrelated"}));
                }
                screen.server.reply(200, json!({"files":files}));
                if attempt == 3 {
                    screen.server.reply(201, json!({"number":19}));
                }
            }
        }
        screen.publish();
        if attempt < 3 {
            let page = screen.until(FAILED);
            assert!(node(&page, "Open pull request").unwrap().1.is_disabled());
            assert!(
                screen.server.calls.lock().unwrap()[3..]
                    .iter()
                    .all(|r| r.method() == "GET")
            );
        }
    }
    screen.until("https://github.com/nota-daw/nota-themes-registry/pull/19");
    let calls = screen.server.calls.lock().unwrap();
    let writes: Vec<_> = calls[3..].iter().filter(|r| r.method() != "GET").collect();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].uri().path(), format!("{UPSTREAM}/pulls"));
}

#[test]
fn f2082_wrong_fork_and_revoked_session_do_not_publish() {
    let store = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(store.clone()));
    screen.review();
    let mut other = fork();
    other["source"]["full_name"] = json!("unrelated/nota-themes-registry");
    screen.server.unpublished();
    screen.server.reply(200, other);
    screen.publish();
    screen.until(FAILED);
    assert_eq!(screen.server.count(), 8);
    assert!(store.stored.load(SeqCst));
    screen.server.reply(401, json!({}));
    screen.publish();
    screen.until("GitHub rejected the connection. Connect again.");
    assert!(!store.stored.load(SeqCst));
    assert_eq!(store.deletes.load(SeqCst), 1);
    assert_eq!(screen.server.count(), 9);
    assert!(
        screen.server.calls.lock().unwrap()[3..]
            .iter()
            .all(|r| r.method() == "GET")
    );
}

#[test]
fn f2082_cancelling_during_fork_creation_stops_before_a_commit() {
    let mut screen = Screen::new(None);
    screen.review();
    screen.server.create_fork();
    screen.server.hold.store(true, SeqCst);
    screen.publish();
    let end = Instant::now() + Duration::from_secs(3);
    while !screen.server.waits.lock().unwrap().contains(&2) {
        assert!(Instant::now() < end);
        std::thread::yield_now();
    }
    screen.click("Cancel submission");
    screen.until("Disconnect");
    assert_eq!(screen.server.count(), 10);
    assert_eq!(
        screen.server.calls.lock().unwrap()[8].uri().path(),
        format!("{UPSTREAM}/forks")
    );
}

#[test]
fn f2082_keyboard_opens_japanese_review_of_light_theme_fonts_and_radii() {
    let mut screen = Screen::new(None);
    screen.settings.current.language = crate::settings::Language::Japanese;
    let path = screen.theme();
    let mut data = theme::templates().studio.data().clone();
    data["formatVersion"] = json!(3);
    data["id"] = json!("synthetic-light");
    data["name"] = json!("合成テーマ");
    data["kind"] = json!("light");
    data["font"] = json!({"family":"  Fixture Sans ", "values":"Fixture Mono"});
    data["radius"] = json!({"scale":1, "steps":{"field":3}});
    fs::write(path, data.to_string()).unwrap();
    screen.click("テーマを再読み込み");
    let frame = screen.until("合成テーマ");
    let target = node(&frame, "合成テーマ").unwrap().0;
    screen.draw(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target,
            action: accesskit::Action::Focus,
            data: None,
        },
    )]);
    screen.draw(vec![Event::Key {
        key: egui::Key::F10,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    }]);
    screen.click("テーマを投稿…");
    screen.server.grant();
    screen.click("GitHub に接続");
    screen.until("テーマの投稿内容を確認");
    screen.click("公開する JSON を確認");
    let frame = screen.draw(vec![]);
    let doc = frame
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.value())
        .find_map(|s| {
            serde_json::from_str::<Value>(s)
                .ok()
                .filter(Value::is_object)
        })
        .unwrap();
    assert_eq!(doc["formatVersion"], 3);
    assert_eq!(doc["kind"], "light");
    assert_eq!(
        doc["font"],
        json!({"family":"Fixture Sans","values":"Fixture Mono"})
    );
    assert_eq!(doc["radius"], json!({"steps":{"field":3}}));
    screen.click("投稿をキャンセル");
    assert_eq!(screen.server.count(), 3);
}
