// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use super::*;
use egui::accesskit::{Action, ActionRequest, NodeId};
use egui::{FullOutput, Vec2};

const SAMPLE: &str = "samples/synthetic-panel.wav";

struct ClipView {
    ctx: Context,
    session: ProjectSession,
    editor: Editor,
    assets: Assets,
    selection: Selection,
    size: Vec2,
    time: f64,
}

impl ClipView {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type": 1, "name": "Keys", "midiClips": [{
                "startBeat": 0, "lengthBeats": 4, "notes": [
                    {"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.8}
                ]
            }]},
            {"type": 0, "name": "Sample", "audioClips": [{
                "sample": SAMPLE, "startBeat": 0, "lengthFrames": 48000
            }]}
        ]);
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(Arc::new(crate::song::Waveform::from_audio(
                ndms_media::Audio {
                    sample_rate: 48_000,
                    frames: vec![[0.1, 0.2]; 48_000],
                },
            ))),
        );
        let selection = Selection {
            track: session.track_id(0).unwrap(),
            clip: Some(0),
        };
        Self {
            ctx,
            session,
            selection,
            assets,
            editor: Editor::default(),
            size: vec2(940.0, 580.0),
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        let song = Song::read(&self.session, &self.assets);
        let mut commands = Vec::new();
        self.time += 0.05;
        let output = self.ctx.run(
            RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &self.assets,
                        Some(self.selection),
                        0.5,
                    );
                });
            },
        );
        (output, commands)
    }

    fn idle(&mut self) -> FullOutput {
        let (output, commands) = self.frame(vec![]);
        assert!(commands.is_empty());
        output
    }

    fn click(&mut self, label: &str) -> Vec<Command> {
        let output = self.idle();
        let (target, _) = buttons(&output, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"));
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })])
        .1
    }
}

fn buttons<'a>(output: &'a FullOutput, name: &'a str) -> impl Iterator<Item = (NodeId, Rect)> + 'a {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(move |(id, node)| {
            if node.label() != Some(name) || !node.supports_action(Action::Click) {
                return None;
            }
            let bounds = node.bounds()?;
            Some((
                *id,
                Rect::from_min_max(
                    pos2(bounds.x0 as f32, bounds.y0 as f32),
                    pos2(bounds.x1 as f32, bounds.y1 as f32),
                ),
            ))
        })
}

fn painted(output: &FullOutput, name: &str) -> bool {
    output.shapes.iter().any(|shape| matches!(&shape.shape, Shape::Text(text)
        if text.galley.text() == name && shape.clip_rect.contains(text.visual_bounding_rect().center())))
}

#[test]
fn f0661_midi_panel_stacks_and_keeps_clip_edits_in_overflow_at_short_heights() {
    let mut view = ClipView::new();
    let wide = view.idle();
    for label in ["Clip", "Notes", "Scale", "Display", "Generate"] {
        assert!(buttons(&wide, label).next().is_some(), "missing {label}");
    }
    assert!(painted(&wide, "Select a note to edit its properties."));
    assert!(painted(&wide, "C major"));
    assert!(painted(&wide, "Label all notes"));

    view.size = vec2(390.0, 195.0);
    let compact = view.idle();
    let clip = buttons(&compact, "Clip")
        .map(|(_, rect)| rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    assert!(clip.left() < 30.0);
    assert!(
        view.frame(vec![
            Event::PointerMoved(clip.center()),
            click(clip.center(), true)
        ])
        .1
        .is_empty()
    );
    assert!(view.frame(vec![click(clip.center(), false)]).1.is_empty());
    let compact = view.idle();
    assert!(painted(&compact, "Loop source"));
    assert!(!painted(&compact, "Trim start (beat)"));
    assert!(!compact.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Text(text) if text.galley.text() == "C major" && text.pos.x < 155.0
    )));
    assert!(view.click("More…").is_empty());
    assert!(painted(&view.idle(), "Trim start (beat)"));
    assert!(painted(&view.idle(), "Duplicate linked"));

    let edits = view.click("Duplicate linked");
    assert!(matches!(
        edits.as_slice(),
        [Command::DuplicateClip { linked: true, .. }]
    ));
    view.session.apply(view.session.stamp(), &edits).unwrap();
    assert_eq!(
        array(&view.session.document().manifest()["tracks"][0]["midiClips"]).len(),
        2
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        array(&view.session.document().manifest()["tracks"][0]["midiClips"]).len(),
        1
    );
}

#[test]
fn f0661_audio_and_midi_share_the_panel_side_but_remember_separate_visibility() {
    let mut view = ClipView::new();
    assert!(view.click("Side panel").is_empty());
    assert!(buttons(&view.idle(), "Notes").next().is_none());

    view.selection.track = view.session.track_id(1).unwrap();
    let left = buttons(&view.idle(), "Playback").next().unwrap().1;
    assert!(left.left() < 30.0);
    assert!(view.click("Playback").is_empty());
    let edits = view.click("Reverse");
    assert!(matches!(
        edits.as_slice(),
        [Command::SetClipReversed { reversed: true, .. }]
    ));
    view.session.apply(view.session.stamp(), &edits).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][1]["audioClips"][0]["reversed"],
        true
    );
    view.session.undo(view.session.stamp()).unwrap();

    view.editor.clip_panel_side = ClipPanelSide::Right;
    let right = buttons(&view.idle(), "Playback").next().unwrap().1;
    assert!(right.right() > view.size.x - 30.0);
    let wave = buttons(&view.idle(), "Audio waveform split position")
        .next()
        .unwrap()
        .1;
    assert!(wave.right() < right.left());
    assert!(view.click("ADSR").is_empty());
    assert!(painted(&view.idle(), "Attack (beats)"));

    view.selection.track = view.session.track_id(0).unwrap();
    assert!(buttons(&view.idle(), "Notes").next().is_none());
    assert!(view.click("Side panel").is_empty());
    let notes = buttons(&view.idle(), "Notes").next().unwrap().1;
    assert!(notes.right() > view.size.x - 30.0);
    assert!(!view.session.can_undo());
}

fn typed_readout(view: &mut ClipView, label: &str, text: &str, key: Key) -> Vec<Command> {
    let at = buttons(&view.idle(), label)
        .next()
        .unwrap_or_else(|| panic!("missing field {label}"))
        .1
        .center();
    let alt = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        modifiers: Modifiers::ALT,
        pressed,
    };
    assert!(
        view.frame(vec![Event::PointerMoved(at), alt(true)])
            .1
            .is_empty()
    );
    assert!(view.frame(vec![alt(false)]).1.is_empty());
    view.idle();
    assert!(view.frame(vec![Event::Text(text.to_string())]).1.is_empty());
    view.frame(vec![press(key)]).1
}

#[test]
fn length_uses_bars_beats_sixteenths_and_refuses_overlap_without_changing_the_loop() {
    let mut view = ClipView::new();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(3);
    manifest["tracks"] = json!([{"type":1,"midiClips":[
        {"startBeat":1.,"lengthBeats":4.,"loop":{"begin":0.25,"end":2.,"offset":0.5},"notes":[]},
        {"startBeat":12.,"lengthBeats":4.,"notes":[]},
        {"startBeat":6.25,"lengthBeats":2.,"notes":[]}
    ]}]);
    view.session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    view.editor.clip_panel.midi.picked = Section::Clip;
    assert!(painted(&view.idle(), "1.1.0"));
    let before = view.session.document().manifest().clone();
    for input in [
        "1.3.0", "1.0.4", "0.0.0", "-1", "1.", "0.1.1.1", "2", "1:2:2", "1.1.0",
    ] {
        assert!(
            typed_readout(&mut view, "Clip length", input, Key::Enter).is_empty(),
            "{input}"
        );
    }
    assert!(typed_readout(&mut view, "Clip length", "1.2", Key::Escape).is_empty());
    assert!(!view.session.can_undo());
    let commands = typed_readout(&mut view, "Clip length", "1:2:1", Key::Enter);
    assert_eq!(commands.len(), 1);
    view.session.apply(view.session.stamp(), &commands).unwrap();
    assert!(painted(&view.idle(), "1.2.1"));
    let after = view.session.document().manifest().clone();
    let mut expected = before.clone();
    expected["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(5.25);
    assert_eq!(after, expected);
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &before);
    view.session.redo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &after);
}

#[test]
fn length_drag_is_one_edit_and_escape_or_lost_focus_does_not_resize() {
    let mut view = ClipView::new();
    view.editor.clip_panel.midi.picked = Section::Clip;
    let at = buttons(&view.idle(), "Clip length")
        .next()
        .unwrap()
        .1
        .center();
    let to = at - vec2(0., 12.);
    for cancel in [
        Some(press(Key::Escape)),
        Some(Event::WindowFocused(false)),
        None,
    ] {
        assert!(
            view.frame(vec![Event::PointerMoved(at), click(at, true)])
                .1
                .is_empty()
        );
        assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let mut events = vec![click(to, false)];
        if let Some(cancel) = cancel {
            events.push(cancel);
            assert!(view.frame(events).1.is_empty());
            view.frame(vec![Event::WindowFocused(true)]);
        } else {
            assert!(matches!(
                view.frame(events).1.as_slice(),
                [Command::ResizeMidiClip {
                    length_beats: 6.,
                    ..
                }]
            ));
        }
    }
}
