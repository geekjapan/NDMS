// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use ndms_plugins::{ApprovedBinary, BinaryFormat, StagedBinary};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SYNTH: PluginId = PluginId::Vst3([1; 16]);
const HALL: PluginId = PluginId::Vst3([2; 16]);
const NETWORK: PluginId = PluginId::Vst3([3; 16]);
const PLAIN: PluginId = PluginId::Vst2(4);
const REVERB: &str = "Reverb & delay";

/// The whole app over files that only look like plug-ins. Their code is never run.
struct Studio {
    app: Desktop,
    ctx: Context,
}

impl Studio {
    fn open(root: &Path) -> Self {
        let mut studio = Self::open_without_a_track(root);
        studio.add_track();
        studio
    }

    fn open_without_a_track(root: &Path) -> Self {
        let ctx = context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = Desktop::empty(Some(root), Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        app.settings.current = serde_json::from_value(json!({
            "plugin_scan_paths": {"vst3": [root.join("vst3")], "vst2": [], "au": []}
        }))
        .unwrap();
        app.browser_visible = true;
        app.browser.tab = Tab::AudioEffects;
        app.show_mixer = false;
        Self { app, ctx }
    }

    fn add_track(&mut self) {
        let create = Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Fixture".into(),
        };
        self.app.edit(&self.ctx, |session| {
            session.apply(session.stamp(), &[create])
        });
        self.select_track();
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let app = &mut self.app;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 1000.0))),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            let mut actions = Vec::new();
            app.poll_plugin_editor(ctx, &mut actions);
            app.draw(ctx, &mut actions);
            app.dispatch_frame_actions(ctx, actions);
            app.tick_binary_selection(ctx);
        })
    }

    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            if Instant::now() > deadline {
                let shown = labels(&self.frame(Vec::new()));
                panic!("timed out waiting for {what} in {shown:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn shows(&mut self, label: &str) -> bool {
        text_position(&self.frame(Vec::new()), label).is_some()
    }

    fn press(&mut self, label: &str) {
        self.wait(label, |studio| {
            control(&studio.frame(Vec::new()), label, accesskit::Action::Click).is_some()
        });
        let output = self.frame(Vec::new());
        self.frame(vec![click(&output, label)]);
    }

    fn double_click(&mut self, row: &str) {
        self.wait(row, |studio| studio.shows(row));
        let center = text_position(&self.frame(Vec::new()), row).unwrap();
        for pressed in [true, false, true, false] {
            self.frame(pointer(center, egui::PointerButton::Primary, pressed));
        }
    }

    fn select_track(&mut self) {
        let track = self.session().track_id(0).unwrap();
        let workspace = self.app.workspace.as_mut().unwrap();
        workspace.arrangement.select(track);
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn approved(&self) -> Vec<PluginDescriptor> {
        let generation = self.session().stamp().generation;
        self.app.device_editor.browser_plugin_catalog(generation)
    }

    fn record(&self, binary: &ApprovedBinary, from_settings: bool, plugins: &[PluginDescriptor]) {
        self.app
            .settings
            .plugin_catalog
            .record(binary, from_settings, Some(plugins));
    }

    /// Approves the binary on the settings page and answers in place of the scanner.
    fn approve(&mut self, plugins: Vec<PluginDescriptor>) {
        self.press("Approve and scan");
        let session = &self.app.workspace.as_ref().unwrap().session;
        self.app
            .device_editor
            .complete_test_vst3_scan(&self.ctx, session, plugins);
        self.press("Cancel");
    }
}

fn labels(output: &egui::FullOutput) -> BTreeSet<String> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes
        .iter()
        .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
        .collect()
}

fn records(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let files = fs::read_dir(root.join("plugin-catalog-v1")).unwrap();
    files
        .map(|file| file.unwrap().path())
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect()
}

fn vst3(directory: &Path) -> PathBuf {
    let bundle = directory.join("Suite.vst3");
    let module = bundle.join(format!("Contents/{}-linux", std::env::consts::ARCH));
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("Suite.so"), b"synthetic").unwrap();
    bundle
}

fn staged(format: BinaryFormat, path: &Path) -> ApprovedBinary {
    StagedBinary::stage(format, path).unwrap().approve()
}

fn suite() -> Vec<PluginDescriptor> {
    vec![
        plugin(SYNTH, "Suite Synth", true, Some("Instrument|Synth")),
        plugin(HALL, "Suite Hall", false, Some("Fx|Reverb")),
        plugin(NETWORK, "Suite Network", false, Some("Fx|Network")),
    ]
}

fn plugin(id: PluginId, name: &str, instrument: bool, category: Option<&str>) -> PluginDescriptor {
    category_tests::plugin(id, name, instrument, category)
}

#[test]
fn f1748_earlier_scans_fill_the_categories_but_a_review_comes_before_use() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let bundle = staged(BinaryFormat::Vst3, &vst3(&root.path().join("vst3")));
    let library = root.path().join("plain.so");
    fs::write(&library, b"synthetic").unwrap();
    studio.record(&bundle, true, &suite());
    studio.record(
        &staged(BinaryFormat::Vst2, &library),
        false,
        &[plugin(PLAIN, "Plain Synth", true, None)],
    );
    let before = studio.session().document().manifest().clone();

    studio.press(REVERB);
    studio.wait("the earlier scan", |studio| studio.shows("Suite Hall"));
    assert!(studio.shows("VST3 · Studio Fixture · Review required"));
    assert!(!studio.shows("Suite Network"));
    studio.press("Other");
    assert!(studio.shows("Suite Network"));
    assert!(!studio.shows("Suite Hall"));
    studio.press("Instruments");
    studio.press("Synths");
    assert!(studio.shows("Suite Synth"));
    assert!(studio.shows("Plain Synth"));
    studio.press("Audio Effects");
    studio.press(REVERB);
    assert!(studio.approved().is_empty());
    assert!(!studio.app.settings.is_open());

    studio.double_click("Suite Hall");
    assert!(studio.app.settings.is_open());
    studio.wait("the review", |studio| {
        labels(&studio.frame(Vec::new())).contains("Approve and scan")
    });
    assert!(studio.approved().is_empty());
    assert!(studio.app.device_editor.poll_runtime_approval().is_none());
    assert_eq!(studio.session().document().manifest(), &before);

    studio.approve(suite());
    assert_eq!(studio.approved().len(), 3);
    assert_eq!(studio.session().document().manifest(), &before);
    studio.double_click("Suite Hall");
    assert!(!studio.app.settings.is_open());
    let after = studio.session().document().manifest().clone();
    let device = &after["tracks"][0]["devices"][0];
    assert_eq!(device["pluginId"], HALL.to_string());
    studio.app.dispatch(crate::Action::Undo, &studio.ctx);
    assert_eq!(studio.session().document().manifest(), &before);
    studio.app.dispatch(crate::Action::Redo, &studio.ctx);
    assert_eq!(studio.session().document().manifest(), &after);

    let saved = root.path().join("saved.nota");
    ndms_storage::save_as(studio.session().document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    studio.app.replace(reopened, &studio.ctx);
    studio.select_track();
    studio.frame(Vec::new());
    let reopened = studio.session().document().manifest().clone();
    assert_eq!(reopened["tracks"], after["tracks"]);
    assert!(studio.approved().is_empty());
    studio.double_click("Suite Hall");
    assert!(studio.app.settings.is_open());
    assert_eq!(studio.session().document().manifest(), &reopened);
}

/// Nota scans without a project (PluginAvailability.cs:18-45), so a review needs no track.
#[test]
fn f1748_a_project_without_a_track_can_review_a_plugin_and_insert_it_later() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open_without_a_track(root.path());
    let bundle = staged(BinaryFormat::Vst3, &vst3(&root.path().join("vst3")));
    studio.record(&bundle, true, &suite());
    let kept = records(root.path());
    let before = studio.session().document().manifest().clone();
    assert!(studio.session().track_id(0).is_none());

    studio.press(REVERB);
    studio.double_click("Suite Hall");
    studio.wait("the review", |studio| {
        labels(&studio.frame(Vec::new())).contains("Approve and scan")
    });
    assert!(studio.approved().is_empty());
    assert!(studio.app.device_editor.poll_runtime_approval().is_none());
    assert_eq!(records(root.path()), kept);

    studio.approve(suite());
    assert_eq!(studio.approved().len(), 3);
    assert_eq!(studio.session().document().manifest(), &before);
    studio.add_track();
    assert_eq!(studio.approved().len(), 3);
    let empty = studio.session().document().manifest().clone();
    studio.double_click("Suite Hall");
    assert!(!studio.app.settings.is_open());
    let after = studio.session().document().manifest().clone();
    let device = &after["tracks"][0]["devices"][0];
    assert_eq!(device["pluginId"], HALL.to_string());
    studio.app.dispatch(crate::Action::Undo, &studio.ctx);
    assert_eq!(studio.session().document().manifest(), &empty);
    studio.app.dispatch(crate::Action::Redo, &studio.ctx);
    assert_eq!(studio.session().document().manifest(), &after);
}

#[test]
fn f1748_leaving_the_project_ends_a_review_that_has_no_track() {
    let root = tempfile::tempdir().unwrap();
    let bundle = staged(BinaryFormat::Vst3, &vst3(&root.path().join("vst3")));
    for close in [true, false] {
        // The file is still being read, or the review already waits for the answer.
        for shown in [false, true] {
            let mut studio = Studio::open_without_a_track(root.path());
            studio.record(&bundle, true, &suite());
            studio.press(REVERB);
            studio.double_click("Suite Hall");
            if shown {
                studio.wait("the review", |studio| {
                    labels(&studio.frame(Vec::new())).contains("Approve and scan")
                });
            } else {
                assert!(studio.app.pending_binary.is_some());
            }
            if close {
                studio.app.workspace = None;
                studio.frame(Vec::new());
            }
            studio.app.replace(ProjectDocument::new(), &studio.ctx);
            studio.wait("the end of the preparation", |studio| {
                studio.frame(Vec::new());
                studio.app.pending_binary.is_none()
            });
            assert!(studio.app.settings.is_open());
            assert!(!labels(&studio.frame(Vec::new())).contains("Approve and scan"));
            assert!(studio.approved().is_empty());
            // The next review starts from the beginning.
            studio.press("Cancel");
            studio.double_click("Suite Hall");
            studio.wait("a new review", |studio| {
                labels(&studio.frame(Vec::new())).contains("Approve and scan")
            });
            assert!(studio.approved().is_empty());
        }
    }
}

#[test]
fn f1748_the_list_follows_a_change_of_scan_folders() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let bundle = staged(BinaryFormat::Vst3, &vst3(&root.path().join("vst3")));
    studio.record(&bundle, true, &suite());
    studio.press(REVERB);
    studio.wait("the scanned folder", |studio| studio.shows("Suite Hall"));
    for (button, listed) in [("Cancel", true), ("Apply", false)] {
        studio.app.settings.open_plugins();
        studio.press("Remove scan folder");
        studio.press(button);
        studio.wait(button, |studio| studio.shows("Suite Hall") == listed);
    }
}

#[test]
fn f1748_a_new_scan_moves_adds_and_removes_the_listed_classes() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let path = vst3(&root.path().join("vst3"));
    let bundle = staged(BinaryFormat::Vst3, &path);
    studio.record(&bundle, true, &suite());
    studio.press("Other");
    assert!(studio.shows("Suite Network"));

    let added = PluginId::Vst3([5; 16]);
    studio.record(
        &bundle,
        true,
        &[
            plugin(HALL, "Suite Hall", false, Some("Fx|EQ")),
            plugin(added, "Suite Limiter", false, Some("Fx|Dynamics")),
        ],
    );
    studio.wait("the Other chip to go", |studio| !studio.shows("Other"));
    studio.press("EQ & filter");
    assert!(studio.shows("Suite Hall"));
    assert!(!studio.shows("Suite Limiter"));
    studio.press("Dynamics");
    assert!(studio.shows("Suite Limiter"));
    studio.press(REVERB);
    assert!(!studio.shows("Suite Hall"));

    fs::write(path.join("Contents/changed"), b"another version").unwrap();
    let other = root.path().join("other.so");
    fs::write(&other, b"synthetic").unwrap();
    let echo = plugin(PluginId::Vst2(9), "Echo Fixture", false, Some("Reverb"));
    studio.record(&staged(BinaryFormat::Vst2, &other), false, &[echo]);
    studio.wait("the next scan", |studio| studio.shows("Echo Fixture"));
    studio.press("Dynamics");
    assert!(!studio.shows("Suite Limiter"));
}

#[test]
fn f1748_a_file_picked_by_hand_stays_listed_after_its_review() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let path = vst3(&root.path().join("elsewhere"));
    let bundle = staged(BinaryFormat::Vst3, &path);
    studio.record(&bundle, false, &suite());
    studio.press(REVERB);
    studio.double_click("Suite Hall");
    studio.approve(suite());
    // The scanner thread saves what it found for the settings page.
    studio.record(&bundle, true, &suite());
    drop(studio);

    let mut studio = Studio::open(root.path());
    studio.press(REVERB);
    studio.wait("the hand-picked file", |studio| studio.shows("Suite Hall"));
}

#[test]
fn f1748_a_discarded_review_changes_no_record() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let path = vst3(&root.path().join("elsewhere"));
    studio.record(&staged(BinaryFormat::Vst3, &path), false, &suite());
    let before = records(root.path());
    assert_eq!(before.len(), 1);
    studio.press(REVERB);
    studio.double_click("Suite Hall");
    studio.press("Discard selection");
    studio.press("Cancel");
    assert!(studio.approved().is_empty());
    assert_eq!(records(root.path()), before);

    let unknown = root.path().join("unknown.so");
    fs::write(&unknown, b"synthetic").unwrap();
    let session = &studio.app.workspace.as_ref().unwrap().session;
    studio
        .app
        .device_editor
        .select_discovered_plugin(session, BinaryFormat::Vst2, unknown);
    studio.app.settings.open_plugins();
    studio.press("Discard selection");
    studio.press("Cancel");
    assert!(studio.approved().is_empty());
    assert_eq!(records(root.path()), before);
}

#[test]
fn f1748_a_replaced_file_is_not_listed_until_it_is_approved_again() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let path = vst3(&root.path().join("elsewhere"));
    studio.record(&staged(BinaryFormat::Vst3, &path), false, &suite());
    studio.press(REVERB);
    studio.wait("the first version", |studio| studio.shows("Suite Hall"));
    drop(studio);

    fs::write(path.join("Contents/changed"), b"another version").unwrap();
    let marker = root.path().join("marker.so");
    fs::write(&marker, b"synthetic").unwrap();
    let mut studio = Studio::open(root.path());
    let echo = plugin(PluginId::Vst2(9), "Echo Fixture", false, Some("Reverb"));
    studio.record(&staged(BinaryFormat::Vst2, &marker), false, &[echo]);
    studio.press(REVERB);
    studio.wait("the next check", |studio| studio.shows("Echo Fixture"));
    assert!(!studio.shows("Suite Hall"));
    studio.record(&staged(BinaryFormat::Vst3, &path), false, &suite());
    studio.wait("the second version", |studio| studio.shows("Suite Hall"));
}

/// The check of earlier scans ends on its own. A click made at that moment must reach the button.
#[test]
fn f1748_the_settings_buttons_keep_their_identity_when_the_check_ends() {
    const CHECKING: &str = "Checking previous plug-in scans…";
    let root = tempfile::tempdir().unwrap();
    let source = vst3(&root.path().join("vst3"));
    let mut studio = Studio::open(root.path());
    studio.record(&staged(BinaryFormat::Vst3, &source), true, &suite());
    studio.app.settings.open_plugins();
    let checking = studio.frame(Vec::new());
    assert!(labels(&checking).contains(CHECKING));
    studio.wait("the end of the check", |studio| {
        !labels(&studio.frame(Vec::new())).contains(CHECKING)
    });
    let checked = studio.frame(Vec::new());
    for button in [
        "Add folder…",
        "Restore scan defaults",
        "Find plug-in candidates",
        "Search saved folders and rescan approved plug-ins",
    ] {
        let id = |output| control(output, button, accesskit::Action::Click).unwrap();
        assert_eq!(id(&checking), id(&checked), "{button}");
    }
    studio.frame(vec![click(&checking, "Find plug-in candidates")]);
    studio.wait("the found file", |studio| {
        labels(&studio.frame(Vec::new())).contains("VST3 1")
    });
}

#[test]
fn f1748_checking_earlier_scans_adds_no_text_to_the_browser() {
    let quiet = tempfile::tempdir().unwrap();
    let noisy = tempfile::tempdir().unwrap();
    let records = noisy.path().join("plugin-catalog-v1");
    ndms_storage::private::create_dir(&records).unwrap();
    fs::write(records.join("broken.json"), b"{").unwrap();
    let mut quiet = Studio::open(quiet.path());
    let mut noisy = Studio::open(noisy.path());
    for _ in 0..20 {
        let expected = labels(&quiet.frame(Vec::new()));
        let shown = labels(&noisy.frame(Vec::new()));
        assert_eq!(shown, expected);
        std::thread::sleep(Duration::from_millis(5));
    }

    noisy.app.settings.open_plugins();
    let checking = labels(&noisy.frame(Vec::new()));
    assert!(checking.contains("Checking previous plug-in scans…"));
    let warning = "Some previous plug-in scans could not be verified.";
    noisy.wait("the settings page", |studio| {
        labels(&studio.frame(Vec::new())).contains(warning)
    });
}

/// Nota's lists are virtual. A row outside the view must cost no text layout, but the arrow keys
/// and a screen reader still reach it.
#[test]
fn f1748_a_long_list_lays_out_only_the_rows_in_view() {
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let library = root.path().join("many.so");
    fs::write(&library, b"synthetic").unwrap();
    let title = |n: u32| format!("Wide {n:03}");
    let name = |n: u32| format!("{} VST2 · Studio Fixture · Review required", title(n));
    let listed: Vec<_> = (0..300)
        .map(|n| plugin(PluginId::Vst2(n + 1), &title(n), false, Some("Fx|Reverb")))
        .collect();
    studio.record(&staged(BinaryFormat::Vst2, &library), false, &listed);
    studio.press(REVERB);
    studio.wait("the long list", |studio| {
        labels(&studio.frame(Vec::new())).contains(&name(0))
    });
    let drawn = |output: &egui::FullOutput| {
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
        texts
            .filter(|text| text.starts_with("Wide "))
            .collect::<BTreeSet<_>>()
    };
    // The plug-ins follow the built-in effects.
    let last = |studio: &mut Studio| {
        let output = studio.frame(Vec::new());
        let node = control(&output, &name(150), accesskit::Action::Focus).unwrap();
        studio.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Focus,
                target: node,
                data: None,
            },
        )]);
        // The row takes the arrow keys from the frame after it gains the focus.
        studio.frame(Vec::new());
        node
    };
    let output = studio.frame(Vec::new());
    assert!(drawn(&output).len() < 60, "{:?}", drawn(&output));
    let shown = labels(&output);
    assert!((0..300).all(|n| shown.contains(&name(n))));

    let focused = last(&mut studio);
    let step = |studio: &mut Studio| {
        studio.frame(vec![Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        for _ in 0..40 {
            studio.frame(Vec::new());
        }
        studio.frame(Vec::new())
    };
    for n in 151..154 {
        let output = step(&mut studio);
        assert!(drawn(&output).contains(&title(n)), "{:?}", drawn(&output));
        assert!(drawn(&output).len() < 60);
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        assert_ne!(tree.focus, focused);
        let node = control(&output, &name(n), accesskit::Action::Focus);
        assert_eq!(Some(tree.focus), node, "the arrow key moves the focus");
    }

    // With no screen reader and no focus, the other rows are not made at all. The rows in view
    // look the same and keep their ids, so that a click and the keys after it find their row.
    let focused = |studio: &Studio| studio.ctx.memory(|memory| memory.focused());
    let row = focused(&studio).unwrap();
    let before = drawn(&studio.frame(Vec::new()));
    studio.ctx.memory_mut(|memory| memory.surrender_focus(row));
    studio.ctx.disable_accesskit();
    studio.frame(Vec::new());
    let output = studio.frame(Vec::new());
    assert_eq!(drawn(&output), before);
    assert_eq!(focused(&studio), None);
    let place = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == title(153) => {
            Some(text.visual_bounding_rect().center())
        }
        _ => None,
    });
    let place = place.expect("the last row that had the focus");
    for pressed in [true, false] {
        studio.frame(vec![
            Event::PointerMoved(place),
            Event::PointerButton {
                pos: place,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    for _ in 0..3 {
        studio.frame(Vec::new());
        assert_eq!(focused(&studio), Some(row));
    }
    let output = step(&mut studio);
    assert!(drawn(&output).contains(&title(154)));
    assert!(focused(&studio).is_some_and(|id| id != row));
}

/// Prints how long the check and the drawing of a large history take. Set
/// `NDMS_SCAN_HISTORY` to "files,bytes,classes" for another size.
#[test]
#[ignore = "measures 500 synthetic scans; run it alone in a release build"]
fn f1748_time_of_a_large_history() {
    let sizes = std::env::var("NDMS_SCAN_HISTORY").unwrap_or_else(|_| "500,1048576,1".into());
    let sizes: Vec<usize> = sizes.split(',').map(|n| n.parse().unwrap()).collect();
    let [files, bytes, classes] = sizes[..] else {
        panic!("files,bytes,classes");
    };
    let root = tempfile::tempdir().unwrap();
    let mut studio = Studio::open(root.path());
    let folder = root.path().canonicalize().unwrap().join("vst2");
    fs::create_dir(&folder).unwrap();
    studio.app.settings.current = serde_json::from_value(json!({
        "plugin_scan_paths": {"vst3": [], "vst2": [folder], "au": []}
    }))
    .unwrap();
    let frames = |studio: &mut Studio, name: &str| {
        for reader in [true, false] {
            // A screen reader needs a node for every row. Without one, no node is made.
            if reader {
                studio.ctx.enable_accesskit();
            } else {
                studio.ctx.disable_accesskit();
            }
            studio.frame(Vec::new());
            let mut times: Vec<_> = (0..40)
                .map(|_| {
                    let start = Instant::now();
                    studio.frame(Vec::new());
                    start.elapsed()
                })
                .collect();
            times.sort();
            let reader = if reader { "with" } else { "without" };
            println!(
                "{name}, {reader} a screen reader: median {:?}, longest {:?}",
                times[20], times[39]
            );
        }
        studio.ctx.enable_accesskit();
    };
    let until = |studio: &mut Studio, name: &str, done: &dyn Fn(&BTreeSet<String>) -> bool| {
        let start = Instant::now();
        let mut longest = Duration::ZERO;
        loop {
            let frame = Instant::now();
            let shown = labels(&studio.frame(Vec::new()));
            longest = longest.max(frame.elapsed());
            if done(&shown) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(120), "{name}");
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{name}: {:?}, longest frame {longest:?}", start.elapsed());
    };
    frames(&mut studio, "empty browser");
    for file in 0..files {
        let path = folder.join(format!("Plug{file:04}.so"));
        // A sparse file costs no disk space, but is read and hashed in full.
        fs::write(&path, file.to_le_bytes()).unwrap();
        let sparse = fs::OpenOptions::new().write(true).open(&path).unwrap();
        sparse.set_len(bytes as u64).unwrap();
        let listed: Vec<_> = (0..classes)
            .map(|class| {
                let id = PluginId::Vst2((file * classes + class) as u32 + 1);
                let name = format!("Effect {file:04} {class}");
                plugin(id, &name, false, Some("Reverb"))
            })
            .collect();
        studio.record(&staged(BinaryFormat::Vst2, &path), true, &listed);
    }
    let first = |shown: &BTreeSet<String>| shown.iter().any(|text| text.contains("Effect 0000 0"));
    until(&mut studio, "browser check", &first);
    frames(&mut studio, "browser with the list");
    let start = Instant::now();
    for _ in 0..40 {
        studio.app.settings.unreviewed_plugins(&studio.ctx, &[]);
    }
    println!("list for the browser: {:?} a frame", start.elapsed() / 40);
    studio.app.settings.open_plugins();
    studio.frame(Vec::new());
    until(&mut studio, "settings check", &|shown| {
        !shown.contains("Checking previous plug-in scans…")
    });
    frames(&mut studio, "settings page with the list");
    let other = root.path().join("other.so");
    fs::write(&other, b"synthetic").unwrap();
    let echo = plugin(PluginId::Vst2(u32::MAX), "Echo Fixture", false, None);
    studio.record(&staged(BinaryFormat::Vst2, &other), false, &[echo]);
    studio.frame(Vec::new());
    until(&mut studio, "both after a new scan", &|shown| {
        !shown.contains("Checking previous plug-in scans…")
            && shown.iter().any(|text| text.contains("Echo Fixture"))
    });
}
