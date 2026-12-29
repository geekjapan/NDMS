// SPDX-License-Identifier: AGPL-3.0-only
// Factory kits dropped in the Devices panel (F1600, F1613, F1631).

use super::*;
use crate::devices_editor::{
    factory_kits::{BrowserKit, Jobs, KitDrop, pump_until_changed},
    tests::frame_with_events_at_height,
};
use ndms_instruments::factory_kits::factory_kits;

struct Panel {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
    jobs: Jobs,
}

impl Panel {
    fn new(track: serde_json::Value) -> Self {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [track]}))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        Self {
            ctx: test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
            jobs: Jobs::default(),
        }
    }

    fn rack(&mut self) -> DeviceId {
        let rack = self
            .session
            .device_id(self.track, DeviceKind::Instrument, 0)
            .unwrap();
        self.editor.selected = Some(rack);
        rack
    }

    /// Release the Kompakt kit on the text and load whatever the drop asked for.
    fn drop_on(&mut self, text: &str, rhythm: bool) -> Result<bool, String> {
        let at = |panel: &mut Self, events| {
            load(&mut panel.editor, &panel.session, panel.track);
            let (output, commands) = frame_with_events_at_height(
                &panel.ctx,
                &mut panel.editor,
                &panel.session,
                panel.track,
                events,
                1200.0,
            );
            assert!(commands.is_empty());
            output.shapes
        };
        let to = text_position(&at(self, vec![]), text);
        let from = egui::pos2(20., 100.);
        at(
            self,
            vec![egui::Event::PointerMoved(from), pointer_button(from, true)],
        );
        let kit = factory_kits()
            .iter()
            .find(|kit| kit.id == "kompakt")
            .unwrap();
        egui::DragAndDrop::set_payload(
            &self.ctx,
            BrowserKit::new(self.session.stamp(), kit, rhythm),
        );
        at(
            self,
            vec![egui::Event::PointerMoved(to), pointer_button(to, false)],
        );
        assert!(!egui::DragAndDrop::has_any_payload(&self.ctx), "{text}");
        let before = self.session.stamp();
        if !self.jobs.pump(&self.ctx, &mut self.session)? && self.jobs.is_pending() {
            pump_until_changed(&mut self.jobs, &self.ctx, &mut self.session);
        }
        Ok(self.session.stamp() != before)
    }

    fn tracks(&self) -> usize {
        self.session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len()
    }
}

fn instrument_rack() -> Panel {
    let mut panel = Panel::new(json!({"type":1,"name":"Keys","instrument":{"kind":3}}));
    let rack = panel.rack();
    let change = |edit| Command::EditRack { rack, edit };
    apply(
        &mut panel.session,
        &[
            change(RackEdit::AddChain {
                instrument_kind: Some(6),
            }),
            change(RackEdit::AddChain {
                instrument_kind: Some(4),
            }),
            change(RackEdit::SetChainName {
                chain: 0,
                name: "Layer".into(),
            }),
            change(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
            }),
        ],
    );
    panel
}

#[test]
fn f1600_f1613_a_kit_on_a_chain_becomes_its_drum_rack() {
    let mut panel = instrument_rack();
    let rack = panel.rack();
    let before = panel.session.rack_state(rack).unwrap();
    let revision = panel.session.stamp().revision;
    assert!(panel.drop_on("Layer", false).unwrap());
    assert_eq!(panel.session.stamp().revision, revision + 1);
    assert_eq!(panel.tracks(), 1);
    let after = panel.session.rack_state(rack).unwrap();
    assert_eq!(after.chains[1], before.chains[1]);
    assert_eq!(after.chains[0].name, "Layer");
    assert_eq!(after.chains[0].effects, before.chains[0].effects);
    let pads = &after.chains[0].instrument.payload.rack().unwrap().chains;
    assert_eq!(
        pads.iter().map(|pad| pad.trigger).collect::<Vec<_>>(),
        (36..52).collect::<Vec<_>>()
    );
    assert!(pads.iter().all(|pad| pad.sampler.is_some()));
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rack_state(rack).unwrap(), before);

    // "Add chain" puts it on a chain of its own, after the others.
    assert!(panel.drop_on("Add chain", false).unwrap());
    let after = panel.session.rack_state(rack).unwrap();
    assert_eq!(after.chains[..2], before.chains[..]);
    assert_eq!(after.chains[2].instrument.kind, 4);
    assert_eq!(panel.tracks(), 1);

    // A Rhythm kit is not a rack chain.
    let stamp = panel.session.stamp();
    assert!(panel.drop_on("Layer", true).is_err());
    assert_eq!(panel.session.stamp(), stamp);
}

#[test]
fn f1631_a_kit_on_the_panel_fills_the_drum_rack_or_rhythm_shown() {
    for (kind, rhythm) in [(4, false), (4, true), (12, false), (12, true)] {
        let mut panel = Panel::new(json!({"type":1,"name":"Beat","instrument":{"kind":kind}}));
        panel.rack();
        let before = panel.session.document().manifest().clone();
        assert!(panel.drop_on("Beat", rhythm).unwrap());
        assert_eq!(panel.tracks(), 1);
        if kind == 4 {
            let rack = panel.rack();
            assert_eq!(panel.session.rack_state(rack).unwrap().chains.len(), 16);
        } else {
            let voices = panel.session.rhythm_state(panel.track).unwrap();
            assert_eq!(voices.sample_sources, [true; 8]);
        }
        panel.session.undo(panel.session.stamp()).unwrap();
        assert_eq!(panel.session.document().manifest(), &before);
    }

    // Any other track gets a new one beside it, with an empty clip.
    let mut panel = Panel::new(json!({"type":0,"name":"Voice"}));
    assert!(panel.drop_on("Voice", false).unwrap());
    let tracks = &panel.session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["instrument"]["kind"], 4);
    assert_eq!(tracks[1]["midiClips"][0]["lengthBeats"], 4.);
}

#[test]
fn f1631_a_kit_on_a_drum_pad_changes_nothing() {
    let mut panel = Panel::new(json!({"type":1,"name":"Beat","instrument":{"kind":4}}));
    let rack = panel.rack();
    apply(
        &mut panel.session,
        &[
            Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: Some(6),
                },
            },
            Command::EditRack {
                rack,
                edit: RackEdit::SetChainTrigger { chain: 0, note: 36 },
            },
        ],
    );
    assert!(!panel.drop_on("Pad 36", false).unwrap());
}

#[test]
fn f1631_a_kit_on_a_session_column_adds_a_chain_to_its_instrument_rack() {
    let mut panel = instrument_rack();
    let rack = panel.rack();
    let kit = factory_kits()
        .iter()
        .find(|kit| kit.id == "kompakt")
        .unwrap();
    for (column, chains, tracks) in [(true, 3, 1), (false, 2, 2)] {
        let ctx = panel.ctx.clone();
        let pointer = egui::pos2(50., 50.);
        egui::DragAndDrop::set_payload(&ctx, BrowserKit::new(panel.session.stamp(), kit, false));
        let mut drop = None;
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(pointer),
                pointer_button(pointer, pressed),
            ];
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200., 200.),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drop =
                        KitDrop::take(ui, ui.max_rect(), panel.session.stamp(), Some(panel.track));
                });
            });
        }
        let drop = drop.unwrap();
        let drop = if column { drop.on_column() } else { drop };
        drop.enqueue(&ctx, &panel.session);
        pump_until_changed(&mut panel.jobs, &ctx, &mut panel.session);
        assert_eq!(panel.session.rack_state(rack).unwrap().chains.len(), chains);
        assert_eq!(panel.tracks(), tracks);
        panel.session.undo(panel.session.stamp()).unwrap();
    }
}
