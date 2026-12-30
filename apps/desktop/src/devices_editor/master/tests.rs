// SPDX-License-Identifier: AGPL-3.0-only
//! A Master insert must offer the controls that the same card has on a track.

use eframe::egui::{self, Event, FullOutput, Pos2, Rect};
use ndms_engine::{EffectId, EffectTarget, NodeId, Renderer};
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceKind, ProjectSession, TrackId,
};
use serde_json::{Value, json};

use super::super::{
    DeviceEditor, EffectRequest,
    effect_panel::{
        self,
        preview::drag::{Handle, drag, handles},
        tests::{button, key},
    },
    take_effect_previews,
    tests::test_context,
};
use crate::settings::Language;

mod cards;

const MASTER: EffectTarget = EffectTarget::Insert(EffectId {
    node: NodeId::Master,
    slot: Some(0),
});

/// The same device as the only insert of the first track and of the Master.
fn song(device: &Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,
                "tracks":[{"type":0,"devices":[device]},{"type":0,"name":"Key"}],
                "master":{"devices":[device]}}))
            .unwrap(),
    )
}

fn device(kind: u32, compact: bool) -> Value {
    let params: Vec<_> = ndms_effects::builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|p| match p.name {
            "View" => f32::from(compact),
            _ => p.default,
        })
        .collect();
    json!({"builtinKind":kind,"params":params})
}

struct Surface {
    ctx: egui::Context,
    editor: DeviceEditor,
    track: TrackId,
    width: f32,
}

impl Surface {
    fn new(song: &ProjectSession, track: TrackId) -> Self {
        Self::with_width(song, track, 700.0)
    }

    fn with_width(song: &ProjectSession, track: TrackId, width: f32) -> Self {
        let mut editor = DeviceEditor::default();
        editor.track_selection(Some((song.stamp().generation, track)));
        editor.select_one(song.device_id(track, DeviceKind::Audio, 0));
        let ctx = test_context();
        ctx.enable_accesskit();
        let mut surface = Self {
            ctx,
            editor,
            track,
            width,
        };
        for _ in 0..3 {
            surface.frame(song, vec![]);
        }
        surface
    }

    fn frame(&mut self, song: &ProjectSession, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        let mut commands = Vec::new();
        let modifiers = events.iter().find_map(|event| match event {
            Event::PointerButton { modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(self.width, 2400.),
            )),
            modifiers: modifiers.unwrap_or_default(),
            events,
            ..Default::default()
        };
        let output = self.ctx.run(input, |ctx| {
            commands.clear();
            egui::CentralPanel::default().show(ctx, |ui| {
                if self.track == TrackId::MASTER {
                    self.editor
                        .show_master_chain(ui, song, Language::English, &mut commands);
                } else {
                    let track = Some(self.track);
                    self.editor
                        .show_dock(ui, song, track, Language::English, &mut commands);
                }
            });
            let shortcuts = |_: &egui::Context, _| {};
            self.editor.show_window(
                ctx,
                song,
                Language::English,
                false,
                &mut commands,
                shortcuts,
            );
        });
        (output, commands)
    }

    fn click(&mut self, song: &ProjectSession, label: &str) -> Vec<Command> {
        let at = at(&self.frame(song, vec![]).0, label);
        let press = vec![Event::PointerMoved(at), button(at, true)];
        let mut edits = self.frame(song, press).1;
        edits.extend(self.frame(song, vec![button(at, false)]).1);
        edits
    }

    fn controls(&mut self, song: &ProjectSession) -> Vec<Handle> {
        let drags = |handle: &Handle| handle.drags;
        let output = self.frame(song, vec![]).0;
        handles(&output).into_iter().filter(drags).collect()
    }
}

fn at(output: &FullOutput, label: &str) -> Pos2 {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let found = nodes.iter().find(|(_, node)| node.label() == Some(label));
    let bounds = found
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    )
}

fn labels(handles: &[Handle]) -> Vec<&str> {
    let mut labels: Vec<_> = handles.iter().map(|h| h.label.as_str()).collect();
    labels.sort_unstable();
    labels
}

#[test]
fn every_built_in_effect_offers_its_track_controls_and_hears_them_on_the_master() {
    let mut numbers = 0;
    for kind in (0..64).filter(|&kind| effect_panel::has_panel(kind)) {
        for compact in [false, true] {
            if compact && !effect_panel::supports_compact(kind) {
                continue;
            }
            let kind = kind as u32;
            let song = song(&device(kind, compact));
            let name = format!("kind {kind} compact {compact}");
            let mut track = Surface::new(&song, song.track_id(0).unwrap());
            let mut master = Surface::new(&song, TrackId::MASTER);
            let expected = track.controls(&song);
            let shown = master.controls(&song);
            assert!(!expected.is_empty(), "{name}");
            assert_eq!(labels(&shown), labels(&expected), "{name}");

            let heard: Vec<_> = Renderer::prepare(song.document(), 48_000)
                .unwrap()
                .effect_parameter_previews()
                .filter(|(target, _, _)| *target == MASTER)
                .map(|(_, index, _)| index as usize)
                .collect();
            let id = song.device_id(TrackId::MASTER, DeviceKind::Audio, 0);
            for handle in shown.iter().filter(|handle| !handle.graph) {
                let from = handle.rect.center();
                let ctx = master.ctx.clone();
                let result = drag(&ctx, &song, from, egui::vec2(0., -40.), |events| {
                    master.frame(&song, events).1
                });
                assert!(result.early.is_empty(), "{name} {}", handle.label);
                for edit in result.saved {
                    let Command::SetDeviceParameter {
                        device,
                        index,
                        value,
                    } = edit
                    else {
                        continue;
                    };
                    assert_eq!(Some(device), id, "{name} {}", handle.label);
                    if heard.contains(&index) {
                        let touch = (MASTER, index as u32, value as f32);
                        assert!(
                            result.held.contains(&touch),
                            "{name} {}: saved {touch:?}, held {:?}",
                            handle.label,
                            result.held
                        );
                        numbers += 1;
                    }
                }
            }
        }
    }
    eprintln!("{numbers} Master numbers");
    assert!(numbers > 100);
}

/// A held synth note through one Master insert.
fn note(insert: Value) -> ProjectSession {
    let manifest = json!({"formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":0},"midiClips":[{"startBeat":0,"lengthBeats":8,
            "notes":[{"pitch":48,"start":0,"length":8,"velocity":0.9}]}]}],
        "master":{"devices":[insert]}});
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

/// The last blocks of the note with these controls held from the start.
fn listen(song: &ProjectSession, touches: &[ndms_engine::EffectTouch]) -> Vec<[f32; 2]> {
    let stamp = ndms_realtime::GraphStamp {
        generation: song.stamp().generation,
        revision: song.stamp().revision,
    };
    let renderer = Renderer::prepare(song.document(), 48_000).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
    control.play();
    assert!(control.preview_effect_parameters(stamp, touches));
    let mut frames = vec![[0.; 2]; 128 * 96];
    for block in frames.chunks_mut(128) {
        audio.process(block);
    }
    frames.split_off(128 * 64)
}

fn difference(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    let gap = |(a, b): (&[f32; 2], &[f32; 2])| (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
    a.iter().zip(b).map(gap).fold(0., f32::max)
}

/// Hold a number, compare it with the saved edit, then follow Escape, Undo and Redo.
fn check_number(song: &mut ProjectSession, label: &str, by: egui::Vec2, target: EffectTarget) {
    let mut surface = Surface::new(song, TrackId::MASTER);
    let from = at(&surface.frame(song, vec![]).0, label);
    let original = song.document().manifest().clone();
    let ctx = surface.ctx.clone();
    let own = listen(song, &[]);

    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(from + by)],
    ] {
        assert!(surface.frame(song, events).1.is_empty());
    }
    let held = take_effect_previews(&ctx, song);
    assert!(held.iter().all(|touch| touch.0 == target), "{held:?}");
    let heard = listen(song, &held);
    assert!(difference(&heard, &own) > 0.005, "{label} was not heard");
    let escape = key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(surface.frame(song, escape).1.is_empty());
    let after = take_effect_previews(&ctx, song);
    assert!(after.is_empty(), "{after:?}");
    let release = vec![button(from + by, false)];
    assert!(surface.frame(song, release).1.is_empty());

    let result = drag(&ctx, song, from, by, |events| surface.frame(song, events).1);
    assert!(result.early.is_empty());
    assert_eq!(result.held, held, "{label}");
    assert!(!result.saved.is_empty(), "{label}");
    song.apply_manual(song.stamp(), &result.saved).unwrap();
    let saved = song.document().manifest().clone();
    let gap = difference(&heard, &listen(song, &[]));
    assert!(gap < 1e-4, "{label}: the saved edit differs by {gap}");
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
    assert!(!song.can_undo());
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &saved);
}

#[test]
fn a_held_master_gain_sounds_like_its_saved_edit() {
    let mut song = note(device(4, false));
    check_number(&mut song, "Gain", egui::vec2(0., 60.), MASTER);
}

#[test]
fn master_cards_bypass_change_size_and_ask_for_files() {
    for kind in [3, 0] {
        let song = song(&device(kind, false));
        let view = ndms_effects::builtin_parameters(kind).unwrap();
        let view = view.iter().position(|p| p.name == "View").unwrap();
        let mut surface = Surface::new(&song, TrackId::MASTER);
        let edits = surface.click(&song, "Small device view");
        let device = song.device_id(TrackId::MASTER, DeviceKind::Audio, 0);
        let expected = Command::SetDeviceParameter {
            device: device.unwrap(),
            index: view,
            value: 1.,
        };
        assert_eq!(edits, [expected], "{kind}");
    }
    let mut song = song(&device(20, false));
    let id = song
        .device_id(TrackId::MASTER, DeviceKind::Audio, 0)
        .unwrap();
    let mut surface = Surface::new(&song, TrackId::MASTER);
    let edits = surface.click(&song, "Bypass Chamber");
    let expected = Command::SetDeviceBypass {
        device: id,
        bypassed: true,
    };
    assert_eq!(edits, [expected]);
    song.apply_manual(song.stamp(), &edits).unwrap();
    let master = &song.document().manifest()["master"]["devices"][0];
    assert_eq!(master["bypassed"], true);
    assert!(surface.editor.effect_request.is_none());
    assert!(surface.click(&song, "Load IR…").is_empty());
    let request = surface.editor.effect_request.take().unwrap();
    assert_eq!((request.track, request.device), (TrackId::MASTER, id));
    assert!(matches!(request.request, EffectRequest::LoadIr(None)));
}

#[test]
fn master_automation_points_are_saved_on_the_master_lane() {
    let mut song = song(&device(4, false));
    let mut surface = Surface::new(&song, TrackId::MASTER);
    assert!(surface.click(&song, "Automation").is_empty());
    let edits = surface.click(&song, "Set point");
    let [
        Command::SetAutomationPoint {
            target: AutomationTarget::MasterDevice { index: 0, param },
            point: Some(AutomationPoint { .. }),
            ..
        },
    ] = edits[..]
    else {
        panic!("{edits:?}")
    };
    song.apply_manual(song.stamp(), &edits).unwrap();
    let lane = &song.document().manifest()["master"]["automation"][0];
    assert_eq!(lane["paramIndex"], param);
    assert_eq!(lane["points"].as_array().unwrap().len(), 1);
}

#[test]
fn a_master_custom_effect_leaves_its_review_to_the_approval_window() {
    let song = song(&json!({"builtinKind":28,"bypassed":true}));
    let mut surface = Surface::new(&song, TrackId::MASTER);
    let (output, edits) = surface.frame(&song, vec![]);
    at(&output, "Bypass Custom Audio Effect");
    assert!(edits.is_empty() && surface.controls(&song).is_empty());
    assert!(surface.editor.poll_custom_action().is_none());
}
