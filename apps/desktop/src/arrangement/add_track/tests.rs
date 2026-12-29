// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2,
};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, View, Workspace};

struct Ui {
    ctx: Context,
    app: Desktop,
    width: f32,
}

impl Ui {
    fn new(width: f32) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"name":"Root group", "type":3, "groupId":-1},
            {"name":"Nested group", "type":3, "groupId":0},
            {"name":"Nested child", "type":0, "groupId":1, "sends":[0.5,0,0,0]},
            {"name":"Outside", "type":0, "groupId":-1, "mainOutput":2},
            {"name":"Original return", "type":2, "groupId":-1, "returnIndex":0}
        ]);
        manifest["sceneCount"] = json!(1);
        let workspace = Workspace::new(document.with_manifest(manifest).unwrap(), &ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(workspace);
        Self { ctx, app, width }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(self.width, 970.))),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                self.app.draw(ctx, &mut actions);
                for action in actions {
                    self.app.dispatch(action, ctx);
                }
            },
        )
    }

    fn click_at(&mut self, position: Pos2, button: PointerButton) -> FullOutput {
        self.frame(vec![Event::PointerMoved(position)]);
        let click = |pressed| Event::PointerButton {
            pos: position,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![click(true)]);
        self.frame(vec![click(false)]);
        self.frame(vec![])
    }

    fn click(&mut self, label: &str) -> FullOutput {
        let frame = self.frame(vec![]);
        let bounds = node(&frame, label).1.bounds().unwrap();
        assert!(
            bounds.x0 >= 0. && bounds.x1 <= f64::from(self.width),
            "{label} outside viewport: {bounds:?}"
        );
        let target = node(&frame, label).0;
        self.frame(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                target,
                action: egui::accesskit::Action::Click,
                data: None,
            },
        )]);
        self.frame(vec![])
    }

    fn right_click(&mut self, label: &str) {
        let frame = self.frame(vec![]);
        let bounds = node(&frame, label).1.bounds().unwrap();
        self.click_at(
            pos2(bounds.x0 as f32 + 10., bounds.y0 as f32 + 10.),
            PointerButton::Secondary,
        );
    }

    fn workspace(&self) -> &Workspace {
        self.app.workspace.as_ref().unwrap()
    }

    fn session(&self) -> &ProjectSession {
        &self.workspace().session
    }

    fn row(&self, track: TrackId) -> &Value {
        &self.session().document().manifest()["tracks"][self.session().track_index(track).unwrap()]
    }

    fn selected(&self) -> TrackId {
        self.workspace().arrangement.selection.unwrap().track
    }
}

fn node<'a>(
    frame: &'a FullOutput,
    label: &str,
) -> (egui::accesskit::NodeId, &'a egui::accesskit::Node) {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(id, node)| {
            (node.role() == egui::accesskit::Role::Button
                && node
                    .label()
                    .or(node.value())
                    .is_some_and(|name| name == label || name.strip_suffix(" ⏵") == Some(label)))
            .then_some((*id, node))
        })
        .max_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0))
        .unwrap_or_else(|| {
            let labels: Vec<_> = frame
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .filter_map(|(_, node)| node.label().or(node.value()))
                .filter(|label| {
                    label.contains("track")
                        || label.contains("Add")
                        || matches!(*label, "Audio" | "Instrument" | "Return" | "Recent")
                })
                .collect();
            panic!("missing accessibility control {label}; related labels {labels:?}")
        })
}

#[test]
fn f0366_toolbar_creates_typed_tracks_and_preserves_return_slots() {
    let mut ui = Ui::new(1440.);
    let source = ui.session().track_id(2).unwrap();
    let old_return = ui.session().track_id(4).unwrap();
    let before = ui.session().stamp();
    ui.click("+ Instrument");
    let instrument = ui.selected();
    assert_eq!(ui.session().stamp().revision, before.revision + 1);
    assert_eq!(ui.session().track_index(instrument), Some(4));
    assert_eq!(ui.row(instrument)["type"], 1);
    assert_eq!(ui.row(instrument)["instrument"]["kind"], 6);
    assert_eq!(ui.row(instrument)["midiClips"][0]["startBeat"], 0.);
    assert_eq!(ui.row(instrument)["midiClips"][0]["lengthBeats"], 4.);
    ui.click("+ Audio");
    let audio = ui.selected();
    assert_eq!(ui.row(audio)["type"], 0);
    assert!(ui.row(audio)["instrument"].is_null());
    assert_eq!(ui.session().track_index(audio), Some(5));
    for slot in 1..=3 {
        ui.click("+ Return");
        assert_eq!(ui.row(ui.selected())["type"], 2);
        assert_eq!(ui.row(ui.selected())["returnIndex"], slot);
    }
    assert_eq!(ui.row(old_return)["returnIndex"], 0);
    assert_eq!(ui.row(source)["sends"][0], 0.5);
    let full = ui.session().stamp();
    let selected = ui.selected();
    ui.click("+ Return");
    assert_eq!(ui.session().stamp(), full);
    assert_eq!(ui.selected(), selected);
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("all four return buses")
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().track_index(selected), None);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.row(selected)["returnIndex"], 3);
}

#[test]
fn f0366_arrangement_and_session_headers_share_add_after_and_recent() {
    let mut ui = Ui::new(1440.);
    let group = ui.session().track_id(0).unwrap();
    let child = ui.session().track_id(2).unwrap();
    let outside = ui.session().track_id(3).unwrap();
    ui.right_click("Root group");
    ui.click("Add track ⏵");
    ui.click("Instrument");
    let added = ui.selected();
    assert_eq!(ui.session().track_index(group), Some(0));
    assert_eq!(ui.session().track_index(child), Some(2));
    assert_eq!(ui.session().track_index(added), Some(3));
    assert_eq!(ui.row(added)["groupId"], 0);
    assert_eq!(ui.row(outside)["mainOutput"], 2);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().track_index(added), None);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().track_index(added), Some(3));

    ui.app.settings.current.recent_instruments = vec![
        Instrument::Builtin(0),
        Instrument::Builtin(7),
        Instrument::Builtin(6),
    ];
    for view in [View::Arrangement, View::Session] {
        ui.app.view = view;
        ui.right_click("Nested child");
        ui.click("Add track ⏵");
        let menu = ui.click("Recent");
        let controls = &menu
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        for name in ["Synth", "Bass"] {
            assert!(
                !controls.iter().any(|(_, item)| item.label() == Some(name)),
                "{name} in recent instruments"
            );
        }
        node(&menu, "Nota Volt");
        if ui.app.view == View::Arrangement {
            ui.click_at(pos2(950., 250.), PointerButton::Primary);
        }
    }
    ui.click("Nota Volt");
    let recent = ui.selected();
    assert_ne!(recent, added);
    assert_eq!(ui.session().track_index(recent), Some(3));
    assert_eq!(ui.row(recent)["groupId"], 1);
    assert_eq!(ui.row(recent)["instrument"]["kind"], 6);
    assert_eq!(ui.session().track_index(added), Some(4));
    assert_eq!(ui.row(outside)["mainOutput"], 2);
}

#[test]
fn rhythm_from_recent_instruments_has_its_default_kit_in_one_undo() {
    let mut ui = Ui::new(1440.);
    ui.app.settings.current.recent_instruments = vec![Instrument::Builtin(12)];
    let before = ui.session().document().manifest().clone();
    let start = ui.session().stamp();
    ui.right_click("Nested child");
    ui.click("Add track ⏵");
    ui.click("Recent");
    ui.click("Rhythm");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while ui.session().stamp() == start {
        ui.frame(vec![]);
        assert!(std::time::Instant::now() < deadline, "kit did not finish");
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    assert_eq!(ui.session().stamp().revision, start.revision + 1);
    let added = ui.selected();
    assert_eq!(ui.session().track_index(added), Some(3));
    assert_eq!(ui.row(added)["groupId"], 1);
    assert_eq!(ui.row(added)["name"], "Rhythm");
    assert_eq!(ui.row(added)["midiClips"][0]["lengthBeats"], 4.);
    assert_eq!(
        ui.session()
            .rhythm_state(added)
            .unwrap()
            .factory_kit_id
            .as_deref(),
        Some(crate::browser::DEFAULT_RHYTHM_KIT)
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &before);
    assert!(!ui.session().can_undo());
}

#[test]
fn f0366_compact_header_and_empty_area_keep_add_controls_reachable() {
    let mut ui = Ui::new(520.);
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    ui.click("Add track");
    let menu = ui.frame(vec![]);
    let target = node(&menu, "Audio").0;
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    ui.frame(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(ui.row(ui.selected())["type"], 0);
    let stamp = ui.session().stamp();
    ui.click_at(pos2(300., 780.), PointerButton::Secondary);
    ui.click("Return");
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
    assert_eq!(ui.row(ui.selected())["returnIndex"], 1);
}

#[derive(Default)]
struct MemoryStorage(std::collections::HashMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn f0366_recent_is_persisted_deduplicated_and_accepts_only_available_instruments() {
    let mut ui = Ui::new(1440.);
    let hosted = PluginId::Vst3([17; 16]);
    for kind in [1, 2, 6, 8, 9, 10, 6, 0, 7] {
        ui.app.dispatch(
            Action::Commands(vec![Command::CreateInstrumentTrack { kind }]),
            &ui.ctx,
        );
    }
    let recent = &ui.app.settings.current.recent_instruments;
    assert_eq!(recent.len(), 5);
    assert_eq!(recent[0], Instrument::Builtin(6));
    assert_eq!(
        recent
            .iter()
            .filter(|entry| **entry == Instrument::Builtin(6))
            .count(),
        1
    );
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut ui.app, &mut storage);
    let prefs = crate::settings::Preferences::load(Some(&storage));
    assert_eq!(
        prefs.recent_instruments,
        ui.app.settings.current.recent_instruments
    );
    assert_eq!(
        visible(
            &[
                Instrument::Hosted(hosted),
                Instrument::Builtin(6),
                Instrument::Builtin(6),
                Instrument::Builtin(0),
                Instrument::Builtin(7),
                Instrument::Builtin(u32::MAX)
            ],
            |_| None
        ),
        vec![(Instrument::Builtin(6), "Nota Volt".into())],
    );

    let stale = ui.session().stamp();
    ui.app.dispatch(
        Action::Commands(vec![Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Intervening edit".into(),
        }]),
        &ui.ctx,
    );
    let now = ui.session().stamp();
    ui.app.dispatch(
        Action::AddTrack(
            stale,
            AddTrack {
                kind: NewTrack::Audio,
                after: None,
            },
        ),
        &ui.ctx,
    );
    assert_eq!(ui.session().stamp(), now);
    ui.app.dispatch(
        Action::AddTrack(
            now,
            AddTrack {
                kind: NewTrack::Instrument(Instrument::Hosted(hosted)),
                after: None,
            },
        ),
        &ui.ctx,
    );
    assert_eq!(ui.session().stamp(), now);
    assert!(
        !ui.app
            .settings
            .current
            .recent_instruments
            .contains(&Instrument::Hosted(hosted))
    );
}

#[test]
fn f0366_approved_hosted_entry_authors_a_bypassed_track_without_approval() {
    let ui = Ui::new(1440.);
    let document = ui.session().document().clone();
    let mut draft = ProjectSession::new(document);
    let anchor = draft.track_id(2).unwrap();
    let plugin = PluginId::Vst3([21; 16]);
    let (created, batch) = commands(
        &draft,
        AddTrack {
            kind: NewTrack::Instrument(Instrument::Hosted(plugin)),
            after: Some(anchor),
        },
        StartingInstrument::None,
        |id| (id == plugin).then(|| "Synthetic instrument".into()),
    )
    .unwrap();
    draft.apply(draft.stamp(), &batch).unwrap();
    assert_eq!(draft.track_index(created), Some(3));
    let row = &draft.document().manifest()["tracks"][3];
    assert_eq!(
        row["instrument"]["pluginId"],
        serde_json::to_value(plugin).unwrap()
    );
    assert_eq!(row["instrument"]["bypassed"], true);
    assert_eq!(row["groupId"], 1);
    assert_eq!(row["midiClips"][0]["lengthBeats"], 4.);
}

#[test]
fn f0366_arrangement_reveals_a_new_track_below_the_viewport() {
    let mut ui = Ui::new(1440.);
    for i in 0..14 {
        ui.app.dispatch(
            Action::Commands(vec![Command::CreateTrack {
                kind: TrackKind::Audio,
                name: format!("Source {i}"),
            }]),
            &ui.ctx,
        );
    }
    ui.click("+ Instrument");
    let selected = ui.selected();
    let mut frame = ui.frame(vec![]);
    for _ in 0..32 {
        frame = ui.frame(vec![]);
    }
    let target = node(&frame, "Nota Volt").1.bounds().unwrap();
    assert!(
        target.y0 >= 0.0 && target.y1 < 720.0,
        "added track is outside the Arrangement: {target:?}"
    );
    assert_eq!(ui.row(selected)["instrument"]["kind"], 6);
}

// PreferencesWindow.Editing.cs 82-107 and MainWindow.axaml.cs 798-824.
#[test]
fn f1160_new_instrument_tracks_start_empty_when_the_setting_says_none() {
    let mut ui = Ui::new(1440.);
    ui.app.settings.open_page(crate::settings::Page::Editing);
    ui.click("None (empty)");
    ui.click("Apply");
    assert!(!ui.app.settings.is_open());
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut ui.app, &mut storage);
    let prefs = crate::settings::Preferences::load(Some(&storage));
    assert_eq!(prefs.starting_instrument, StartingInstrument::None);

    let before = ui.session().document().manifest().clone();
    ui.click("+ Instrument");
    let row = ui.row(ui.selected());
    assert_eq!(row["type"], 1);
    assert_eq!(row["name"], "Instrument");
    assert_eq!(row["instrument"]["kind"], -2);
    assert_eq!(row["midiClips"].as_array().unwrap().len(), 1);
    assert_eq!(row["midiClips"][0]["startBeat"], 0.);
    assert_eq!(row["midiClips"][0]["lengthBeats"], 4.);
    // An empty slot is no instrument to offer under Recent.
    assert!(ui.app.settings.current.recent_instruments.is_empty());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &before);
    assert!(!ui.session().can_undo());

    // An instrument picked by name still comes with the track.
    let add = AddTrack {
        kind: NewTrack::Instrument(Instrument::Builtin(VOLT)),
        after: None,
    };
    let stamp = ui.session().stamp();
    ui.app.dispatch(Action::AddTrack(stamp, add), &ui.ctx);
    assert_eq!(ui.row(ui.selected())["instrument"]["kind"], 6);

    ui.app.settings.current.starting_instrument = StartingInstrument::Volt;
    ui.click("+ Instrument");
    assert_eq!(ui.row(ui.selected())["instrument"]["kind"], 6);
    assert_eq!(
        crate::settings::Preferences::default().starting_instrument,
        StartingInstrument::Volt
    );
}
