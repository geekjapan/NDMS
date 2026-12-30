// SPDX-License-Identifier: AGPL-3.0-only

use egui::{Context, Event, RawInput, Rect, accesskit};
use ndms_mcp::PresetSave;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::PluginId;
use serde_json::json;

use super::super::library::Preferences;
use super::*;

const MASTER: TrackId = TrackId::MASTER;

fn frame(
    ctx: &Context,
    browser: &mut PresetState,
    session: &ProjectSession,
    prefs: &Preferences,
    events: Vec<Event>,
) -> accesskit::TreeUpdate {
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 700.));
    let input = RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let target = crate::browser::BrowserTarget {
                session,
                selected_track: None,
                plugins: &[],
                plugin_visibility: &Default::default(),
                master_selected: true,
                blocked: false,
            };
            let stored = (&prefs.presets[..], &prefs.preset_trash[..]);
            let mut rows = crate::browser::audition::rows::Rows::new(None);
            browser.show(ui, &target, stored, true, &mut rows, |_| {});
        });
    });
    output.platform_output.accesskit_update.unwrap()
}

fn shows(update: &accesskit::TreeUpdate, label: &str) -> bool {
    update
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
}

fn click(
    ctx: &Context,
    browser: &mut PresetState,
    session: &ProjectSession,
    prefs: &Preferences,
    label: &str,
) {
    let target = frame(ctx, browser, session, prefs, vec![])
        .nodes
        .into_iter()
        .find_map(|(id, node)| {
            (node.label() == Some(label) && node.supports_action(accesskit::Action::Click))
                .then_some(id)
        })
        .unwrap_or_else(|| panic!("Missing enabled button {label}"));
    let request = Event::AccessKitActionRequest(accesskit::ActionRequest {
        target,
        action: accesskit::Action::Click,
        data: None,
    });
    frame(ctx, browser, session, prefs, vec![request]);
}

fn rack(name: &str) -> RackState {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: name.into(),
        effects: vec![Child {
            plugin_id: PluginId::Vst2(42).to_string(),
            bypassed: true,
            ..Child::default()
        }],
        ..Chain::default()
    });
    rack
}

/// Nota saves and replaces devices of its Master like those of any track
/// (MainWindow.Browser.cs:237-276, TrackCollection.cs:54-58).
#[test]
fn f1659_browser_saves_and_applies_master_racks_and_effects() {
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack("Old chain").encode().unwrap())
        .unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [],
        "master": {"devices": [
            {"builtinKind": 4, "name": "Output gain", "params": [3.0]},
            {"builtinKind": 28},
            {"builtinKind": 5, "state": reference}
        ]}
    });
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let master = |index| session.master_audio_device_id(index).unwrap();
    let (gain, rack_id) = (master(0), master(2));
    // A Custom device on the Master needs a source review, so the list leaves it out.
    let listed: Vec<_> = devices(&session, MASTER)
        .iter()
        .map(|device| (device.id, device.index))
        .collect();
    assert_eq!(listed, [(gain, 0), (rack_id, 2)]);

    let folder = tempfile::tempdir().unwrap();
    let mut prefs = Preferences::load(&folder.path().join("browser.json")).unwrap();
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut browser = PresetState::default();
    for (target, name) in [(gain, "Saved gain"), (rack_id, "Saved rack")] {
        frame(&ctx, &mut browser, &session, &prefs, vec![]);
        browser.target = Some(target);
        browser.name = name.into();
        click(&ctx, &mut browser, &session, &prefs, "Save preset");
        assert_eq!(
            browser.pump(&mut session, &mut prefs.presets),
            Ok((false, true))
        );
    }
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(prefs.presets[0].params[0], 3.0);
    let saved = RackState::decode(
        RackKind::Audio,
        &prefs.presets[1].rack.as_ref().unwrap().0.state,
    )
    .unwrap();
    assert_eq!(saved, rack("Old chain"));

    // The rack holds a hosted device, so replacing it asks first.
    browser.active = Some(1);
    browser.target = Some(rack_id);
    let stamp = session.stamp();
    click(&ctx, &mut browser, &session, &prefs, "Apply preset");
    let modal = frame(&ctx, &mut browser, &session, &prefs, vec![]);
    assert!(shows(&modal, "Replace rack contents?"));
    assert!(shows(&modal, "Master · Audio Effect Rack at position 3"));
    click(&ctx, &mut browser, &session, &prefs, "Cancel");
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((false, false))
    );
    assert_eq!(session.stamp(), stamp);
    Arc::make_mut(&mut prefs.presets[1].rack.as_mut().unwrap().0).state =
        rack("New chain").encode().unwrap();
    click(&ctx, &mut browser, &session, &prefs, "Apply preset");
    click(
        &ctx,
        &mut browser,
        &session,
        &prefs,
        "Replace rack contents",
    );
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((true, false))
    );
    assert_eq!(session.rack_state(rack_id).unwrap(), rack("New chain"));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    click(&ctx, &mut browser, &session, &prefs, "Add rack to Master");
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((true, false))
    );
    let added = session.master_audio_device_id(3).unwrap();
    assert_eq!(session.rack_state(added).unwrap(), rack("New chain"));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f2254_mcp_saves_every_built_in_master_effect_except_custom() {
    let mut saved = 0;
    for kind in 0..64 {
        if !ndms_effects::builtin_is_supported(kind) {
            continue;
        }
        let device = json!({"builtinKind": kind});
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "tracks": [{"type": 0, "devices": [device]}],
                    "master": {"devices": [device]}
                }))
                .unwrap(),
        );
        let capture = |track, index| {
            let save = PresetSave {
                track,
                kind: DeviceKind::Audio,
                index,
                display_name: "Saved".into(),
            };
            Preset::mcp_capture(&session, &save, &[])
                .map(|preset| serde_json::to_value(preset).unwrap())
        };
        let expected = capture(session.track_id(0).unwrap(), 0).filter(|_| kind != 28);
        assert_eq!(capture(MASTER, 0), expected, "{kind}");
        assert_eq!(capture(MASTER, 1), None);
        saved += usize::from(expected.is_some());
    }
    assert!(saved > 20, "{saved}");
}
