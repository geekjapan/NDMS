// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use super::*;
use egui::accesskit::{Action, ActionRequest, NodeId};
use egui::{FullOutput, Vec2};

mod envelopes;

const SAMPLE: &str = "samples/synthetic-panel.wav";

struct ClipView {
    ctx: Context,
    session: ProjectSession,
    editor: Editor,
    assets: Assets,
    selection: Selection,
    size: Vec2,
    time: f64,
    /// The Session scene on screen in place of the arrangement clip.
    scene: Option<usize>,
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
            scene: None,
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
                    if let Some(scene) = self.scene {
                        let track = self.selection.track;
                        let index = self.session.track_index(track).unwrap();
                        let tracks = &self.session.document().manifest()["tracks"];
                        let row = &tracks[index]["sessionSlots"][scene];
                        commands = self.editor.show_session_slot(
                            ui,
                            &self.session,
                            &song,
                            &self.assets,
                            (track, scene, &Clip::session_slot(row), row),
                            None,
                        );
                        return;
                    }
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

/// AudioClipEditorView.cs:144 and 624-633.
#[test]
fn f0904_the_clip_gain_slides_to_twice_the_level_and_reads_in_decibels() {
    let mut view = ClipView::new();
    view.selection.track = view.session.track_id(1).unwrap();
    let clip = view
        .session
        .clip_id(view.selection.track, ndms_session::ClipKind::Audio, 0)
        .unwrap();
    let louder = Command::SetClipGain { clip, gain: 4.0 };
    view.session.apply(view.session.stamp(), &[louder]).unwrap();
    view.click("Side panel");
    if !painted(&view.idle(), "Gain") {
        view.click("Playback");
    }
    let output = view.idle();
    assert!(painted(&output, "+12.0 dB"));
    let gain = |output: &FullOutput| {
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let slider = |(_, node): &&(NodeId, egui::accesskit::Node)| {
            node.role() == egui::accesskit::Role::Slider && node.max_numeric_value() == Some(2.0)
        };
        let (id, node) = tree.nodes.iter().find(slider).expect("a gain slider");
        (*id, node.bounds().unwrap())
    };
    let (target, _) = gain(&output);
    let (_, edits) = view.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target,
        action: Action::SetValue,
        data: Some(egui::accesskit::ActionData::NumericValue(0.5)),
    })]);
    assert_eq!(edits, [Command::SetClipGain { clip, gain: 0.5 }]);
    view.session.apply(view.session.stamp(), &edits).unwrap();

    // A drag is one edit, made on release.
    let output = view.idle();
    assert!(painted(&output, "−6.0 dB"));
    let (_, bounds) = gain(&output);
    let y = ((bounds.y0 + bounds.y1) / 2.0) as f32;
    let press = pos2((bounds.x0 * 0.5 + bounds.x1 * 0.5) as f32, y);
    let silent = pos2(bounds.x0 as f32 - 20.0, y);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let events = vec![Event::PointerMoved(press), button(press, true)];
    assert!(view.frame(events).1.is_empty());
    let (output, edits) = view.frame(vec![Event::PointerMoved(silent)]);
    assert!(edits.is_empty());
    assert!(painted(&output, "−∞ dB"));
    let (_, edits) = view.frame(vec![button(silent, false)]);
    assert_eq!(edits, [Command::SetClipGain { clip, gain: 0.0 }]);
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
    assert!(painted(&view.idle(), "Attack") && painted(&view.idle(), "Curve"));

    view.selection.track = view.session.track_id(0).unwrap();
    assert!(buttons(&view.idle(), "Notes").next().is_none());
    assert!(view.click("Side panel").is_empty());
    let notes = buttons(&view.idle(), "Notes").next().unwrap().1;
    assert!(notes.right() > view.size.x - 30.0);
    assert!(!view.session.can_undo());
}

fn begin_readout(view: &mut ClipView, label: &str, text: &str) {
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
}

fn typed_readout(view: &mut ClipView, label: &str, text: &str, key: Key) -> Vec<Command> {
    begin_readout(view, label, text);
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
fn start_moves_the_clip_by_bars_beats_sixteenths_and_refuses_another_clips_place() {
    let mut view = ClipView::new();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(3);
    manifest["tracks"] = json!([{"type":1,"midiClips":[
        {"startBeat":1.25,"lengthBeats":4.,"notes":[{"pitch":60,"start":0.5,"length":1}]},
        {"startBeat":12.,"lengthBeats":4.,"notes":[]}
    ]}]);
    view.session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    view.editor.clip_panel.midi.picked = Section::Clip;
    // BeatText.cs counts positions from 1, here in bars of three beats.
    assert!(painted(&view.idle(), "1.2.2"));
    let before = view.session.document().manifest().clone();
    // Beat 9 reaches the clip at 12, and 15 lies inside it (Timeline.MoveClipTo 96-105).
    for input in [
        "4.1.1", "6.1.1", "0.1.1", "1.4.1", "1.1.5", "1.1.1.1", "-1", "1.2.2",
    ] {
        assert!(
            typed_readout(&mut view, "Clip start", input, Key::Enter).is_empty(),
            "{input}"
        );
    }
    assert!(typed_readout(&mut view, "Clip start", "2", Key::Escape).is_empty());
    assert!(!view.session.can_undo());

    let commands = typed_readout(&mut view, "Clip start", "3:2:3", Key::Enter);
    view.session.apply(view.session.stamp(), &commands).unwrap();
    assert!(painted(&view.idle(), "3.2.3"));
    let after = view.session.document().manifest().clone();
    let mut expected = before.clone();
    expected["tracks"][0]["midiClips"][0]["startBeat"] = json!(7.5);
    assert_eq!(after["tracks"], expected["tracks"]);
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &before);
    assert!(!view.session.can_undo());

    // Six pixels are one beat, and a drag stops at the start of the song.
    for (distance, beat) in [(-12., 3.), (60., 0.)] {
        let at = buttons(&view.idle(), "Clip start")
            .next()
            .unwrap()
            .1
            .center();
        let to = at + vec2(0., distance);
        view.frame(vec![Event::PointerMoved(at), click(at, true)]);
        assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let commands = view.frame(vec![click(to, false)]).1;
        assert_eq!(commands.len(), 1);
        view.session.apply(view.session.stamp(), &commands).unwrap();
        assert_eq!(
            view.session.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"],
            json!(beat)
        );
        view.session.undo(view.session.stamp()).unwrap();
    }
}

#[test]
fn a_session_clip_takes_a_length_of_a_sixteenth_to_256_bars_and_has_no_start() {
    let mut view = ClipView::new();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"] = json!([{"type":1,"sessionSlots":[
        {"scene":0,"lengthBeats":6,"loop":true,"notes":[{"pitch":60,"start":4,"length":1}]}
    ]}]);
    view.session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    view.scene = Some(0);
    view.editor.clip_panel.midi.picked = Section::Clip;
    let shown = view.idle();
    assert!(painted(&shown, "1.2.0"));
    assert!(buttons(&shown, "Clip start").next().is_none());
    let before = view.session.document().manifest().clone();
    // SessionClipLength.cs 14-24.
    for input in ["0.0.0", "256.0.1", "1.4.0", "1.2.0"] {
        assert!(
            typed_readout(&mut view, "Clip length", input, Key::Enter).is_empty(),
            "{input}"
        );
    }
    for (input, beats) in [("0.0.1", 0.25), ("0.3.2", 3.5), ("256", 1024.)] {
        let commands = typed_readout(&mut view, "Clip length", input, Key::Enter);
        assert!(
            matches!(commands.as_slice(),
                [Command::SetSessionSlotLength { scene: 0, length_beats, .. }]
                    if *length_beats == beats),
            "{input} {commands:?}"
        );
        view.session.apply(view.session.stamp(), &commands).unwrap();
        // The notes past a shorter end stay in the clip.
        let mut expected = before.clone();
        expected["tracks"][0]["sessionSlots"][0]["lengthBeats"] = json!(beats);
        assert_eq!(
            view.session.document().manifest()["tracks"],
            expected["tracks"]
        );
        view.session.undo(view.session.stamp()).unwrap();
        assert_eq!(view.session.document().manifest(), &before);
    }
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

fn points_view() -> ClipView {
    let mut view = ClipView::new();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":SAMPLE,"startBeat":4.,"lengthFrames":48000,"reversed":true,
        "warpEnabled":1,"warpBeats":8.,"warpPlayStart":1.,"warpPlayEnd":5.,
        "loop":{"begin":0.5,"end":2.5,"offset":2.25,"duration":8.},
        "volumeEnvelope":[{"beat":0.75,"value":0.5},{"beat":1.75,"value":0.25},{"beat":4.5,"value":0.2,"extra":33}],
        "panEnvelope":[{"beat":1.,"value":-0.25},{"beat":2.,"value":0.75}],"extra":42
    }]}]);
    view.session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    assert!(buttons(&view.idle(), "Points").next().is_none());
    assert!(view.click("Envelope").is_empty());
    assert!(painted(&view.idle(), "Points"));
    select_all_points(&mut view);
    view
}

/// Picks Pan in the list of envelopes.
fn show_pan(view: &mut ClipView) {
    for label in ["Volume", "Pan"] {
        let at = view
            .idle()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        assert!(
            view.frame(vec![Event::PointerMoved(at), click(at, true)])
                .1
                .is_empty()
        );
        assert!(view.frame(vec![click(at, false)]).1.is_empty());
    }
}

fn select_all_points(view: &mut ClipView) {
    let target = view
        .editor
        .envelope_context(view.session.stamp())
        .unwrap()
        .target;
    view.editor
        .queue_envelope_command(target, EnvelopeCommand::SelectAll);
    view.idle();
    view.idle();
}

fn apply_points(
    view: &mut ClipView,
    commands: Vec<Command>,
) -> Vec<ndms_session::ClipEnvelopePoint> {
    let [Command::SetClipEnvelope { points, .. }] = commands.as_slice() else {
        panic!("{commands:?}")
    };
    view.session.apply(view.session.stamp(), &commands).unwrap();
    view.idle();
    points.clone()
}

#[test]
fn points_edit_position_decibels_bend_and_steps_on_the_selected_material_only() {
    let mut view = points_view();
    let before = view.session.document().manifest().clone();
    assert!(painted(&view.idle(), "2.1.1 – 2.2.1"));
    let commands = typed_readout(&mut view, "Position", "2.1.3", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].beat, p[1].beat, p[2].beat], [1.25, 2.25, 4.5]);
    let commands = typed_readout(&mut view, "Value (dB)", "+6", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert!((p[0].value - 0.99763115748).abs() < 1e-9);
    assert_eq!(p[0].value, 2. * p[1].value);
    let commands = typed_readout(&mut view, "Value (dB)", "-20 dB", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].value, p[1].value], [0.1, 0.1]);
    let commands = typed_readout(&mut view, "Curve (%)", "-35%", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].curve, p[1].curve], [-0.35, 0.]);
    let commands = view.click("Step");
    let p = apply_points(&mut view, commands);
    assert_eq!(p.len(), 4);
    assert_eq!(p[1].beat, 2.25 - 1. / 1024.);
    assert_eq!(p[1].value, p[0].value);
    assert_eq!(p[0].curve, 0.);
    let step = view.session.document().manifest().clone();
    let commands = view.click("Curve");
    let p = apply_points(&mut view, commands);
    assert_eq!(p.len(), 3);
    assert_eq!(p[0].curve, 0.4);
    let after = view.session.document().manifest().clone();
    let clip = &after["tracks"][0]["audioClips"][0];
    assert_eq!(
        clip["volumeEnvelope"][2],
        before["tracks"][0]["audioClips"][0]["volumeEnvelope"][2]
    );
    for key in [
        "loop",
        "warpPlayStart",
        "warpPlayEnd",
        "panEnvelope",
        "extra",
    ] {
        assert_eq!(clip[key], before["tracks"][0]["audioClips"][0][key]);
    }
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &step);
    view.session.redo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &after);
}

// ClipEditorView.cs:567 reads the ruler of the points at `Transport.Bpm`, the tempo that plays.
#[test]
fn points_show_their_time_at_the_playing_tempo() {
    let mut view = points_view();
    let mut manifest = view.session.document().manifest().clone();
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 60}, {"beat": 3, "value": 60}, {"beat": 4, "value": 240}]}]);
    view.session = ProjectSession::new(view.session.document().with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    view.idle();
    select_all_points(&mut view);
    view.editor.show_time = true;
    let output = view.idle();
    assert!(painted(&output, "0:04.000 – 0:05.000"));
}

#[test]
fn points_drag_previews_then_cancels_or_commits_and_time_entry_moves_the_group() {
    let mut view = points_view();
    view.editor.show_time = true;
    assert!(painted(&view.idle(), "0:02.000 – 0:02.500"));
    assert!(typed_readout(&mut view, "Position", "0:62", Key::Enter).is_empty());
    let commands = typed_readout(&mut view, "Position", "+0:00.25", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].beat, p[1].beat], [1.25, 2.25]);
    let stamp = view.session.stamp();
    let at = buttons(&view.idle(), "Value (dB)")
        .next()
        .unwrap()
        .1
        .center();
    let to = at - vec2(0., 35.);
    for cancel in [true, false] {
        view.frame(vec![Event::PointerMoved(at), click(at, true)]);
        assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let Some((_, _, Command::SetClipEnvelope { points, .. })) =
            view.editor.clip_envelope_preview(stamp)
        else {
            panic!("missing preview")
        };
        assert_eq!([points[0].value, points[1].value], [0.75, 0.5]);
        let mut events = vec![click(to, false)];
        if cancel {
            events.push(press(Key::Escape));
        }
        let commands = view.frame(events).1;
        assert!(view.editor.clip_envelope_preview(stamp).is_none());
        if cancel {
            assert!(commands.is_empty());
            assert_eq!(view.session.stamp(), stamp);
        } else {
            let p = apply_points(&mut view, commands);
            assert_eq!([p[0].value, p[1].value], [0.75, 0.5]);
        }
    }
}

#[test]
fn points_pan_and_position_stop_as_a_group_and_reject_invalid_readouts() {
    let mut view = points_view();
    show_pan(&mut view);
    select_all_points(&mut view);
    // NotaNum.cs 59-63.
    assert!(painted(&view.idle(), "25L – 75R"));
    for input in ["NaN", "inf", "0 – 50", "abc", "10 dB"] {
        assert!(typed_readout(&mut view, "Value (%)", input, Key::Enter).is_empty());
    }
    assert!(typed_readout(&mut view, "Value (%)", "-40", Key::Escape).is_empty());
    assert!(!view.session.can_undo());
    let commands = typed_readout(&mut view, "Value (%)", "+95%", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].value, p[1].value], [0., 1.]);
    let commands = typed_readout(&mut view, "Value (%)", "+−50", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].value, p[1].value], [-0.5, 0.5]);
    let commands = typed_readout(&mut view, "Position", "+1", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].beat, p[1].beat], [3., 4.]);
    let commands = typed_readout(&mut view, "Position", "+-2", Key::Enter);
    let p = apply_points(&mut view, commands);
    assert_eq!([p[0].beat, p[1].beat], [0., 1.]);
    assert!(typed_readout(&mut view, "Position", "+-1", Key::Enter).is_empty());
    assert!(typed_readout(&mut view, "Position", "0.2.1", Key::Enter).is_empty());
}

#[test]
fn shift_drag_changes_length_by_sixteenths_and_outside_click_discards_the_entry() {
    let mut view = ClipView::new();
    view.editor.clip_panel.midi.picked = Section::Clip;
    begin_readout(&mut view, "Clip length", "2");
    let outside = pos2(2., 2.);
    assert!(
        view.frame(vec![Event::PointerMoved(outside), click(outside, true)])
            .1
            .is_empty()
    );
    assert!(view.frame(vec![click(outside, false)]).1.is_empty());
    assert!(painted(&view.idle(), "1.0.0"));
    let at = buttons(&view.idle(), "Clip length")
        .next()
        .unwrap()
        .1
        .center();
    let to = at + vec2(0., 12.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::SHIFT,
    };
    assert!(
        view.frame(vec![Event::PointerMoved(at), button(at, true)])
            .1
            .is_empty()
    );
    assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    let (_, edits) = view.frame(vec![button(to, false)]);
    assert!(matches!(
        &edits[..],
        [Command::ResizeMidiClip {
            length_beats: 3.5,
            ..
        }]
    ));
    assert!(!view.session.can_undo());
}

#[test]
fn a_changed_revision_cancels_point_text_and_the_drag_preview_before_release() {
    let mut view = points_view();
    let clip = view
        .editor
        .envelope_context(view.session.stamp())
        .unwrap()
        .target
        .clip;
    let before =
        view.session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].clone();
    begin_readout(&mut view, "Value (dB)", "-20");
    view.session
        .apply(
            view.session.stamp(),
            &[Command::SetClipGain { clip, gain: 0.5 }],
        )
        .unwrap();
    assert!(view.frame(vec![press(Key::Enter)]).1.is_empty());
    let at = buttons(&view.idle(), "Value (dB)")
        .next()
        .unwrap()
        .1
        .center();
    let to = at - vec2(0., 35.);
    view.frame(vec![Event::PointerMoved(at), click(at, true)]);
    assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    assert!(
        view.editor
            .clip_envelope_preview(view.session.stamp())
            .is_some()
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert!(view.frame(vec![click(to, false)]).1.is_empty());
    assert!(
        view.editor
            .clip_envelope_preview(view.session.stamp())
            .is_none()
    );
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        before
    );
    assert!(!view.session.can_undo());
}

#[test]
fn short_midi_lengths_only_gate_playback_and_do_not_delete_notes_beyond_the_edge() {
    let mut view = ClipView::new();
    view.editor.clip_panel.midi.picked = Section::Clip;
    let events = |doc: &ProjectDocument| {
        use ndms_midi::{MidiEventKind, MidiTimeline};
        let clock = ndms_transport::TempoMap::constant(120.).unwrap();
        let timeline = MidiTimeline::prepare(doc, &clock, 48000).unwrap();
        let mut frames = Vec::new();
        timeline.arrangement_events(0, 96000, |event| {
            if matches!(
                event.kind,
                MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. }
            ) {
                frames.push(event.frame_offset);
            }
        });
        frames
    };
    let before = view.session.document().manifest().clone();
    assert_eq!(events(view.session.document()), [12000, 24000]);
    for (typed, expected) in [
        ("0.0.3", vec![12000, 18000]),
        ("0.0.1", vec![]),
        ("1", vec![12000, 24000]),
    ] {
        let commands = typed_readout(&mut view, "Clip length", typed, Key::Enter);
        assert_eq!(commands.len(), 1);
        view.session.apply(view.session.stamp(), &commands).unwrap();
        assert_eq!(events(view.session.document()), expected);
        assert_eq!(
            view.session.document().manifest()["tracks"][0]["midiClips"][0]["notes"],
            before["tracks"][0]["midiClips"][0]["notes"]
        );
    }
    view.session.undo(view.session.stamp()).unwrap();
    assert!(events(view.session.document()).is_empty());
    view.session.redo(view.session.stamp()).unwrap();
    assert_eq!(events(view.session.document()), [12000, 24000]);
}

#[test]
fn enabling_a_zero_start_loop_exposes_its_period_independently_of_clip_length() {
    let mut view = ClipView::new();
    view.editor.clip_panel.midi.picked = Section::Clip;
    let commands = view.click("Loop source");
    assert_eq!(commands.len(), 1);
    view.session.apply(view.session.stamp(), &commands).unwrap();
    assert!(painted(&view.idle(), "Loop length"));
    let before = view.session.document().manifest().clone();
    let commands = typed_readout(&mut view, "Loop length", "0.2.1", Key::Enter);
    assert_eq!(commands.len(), 1);
    view.session.apply(view.session.stamp(), &commands).unwrap();
    let after = view.session.document().manifest().clone();
    let clip = &after["tracks"][0]["midiClips"][0];
    assert_eq!(clip["loop"]["begin"], 0.);
    assert_eq!(clip["loop"]["end"], 2.25);
    assert_eq!(clip["lengthBeats"], 4);
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &before);
    view.session.redo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &after);
}

#[test]
fn shapes_heading_tracks_the_inserted_span_and_leaving_envelope_restores_playback() {
    let mut view = points_view();
    let before = view.session.document().manifest().clone();
    assert!(view.click("Sample").is_empty());
    assert!(view.click("Playback").is_empty());
    assert!(view.click("Envelope").is_empty());
    assert!(view.click("Shapes").is_empty());
    assert!(painted(&view.idle(), "Into clip"));
    select_all_points(&mut view);
    let selected = view.idle();
    let label = |name| {
        selected
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .unwrap()
    };
    let title = label("Shapes");
    let destination = label("Into selection");
    assert!(destination.left() > title.right() && title.y_range().contains(destination.center().y));
    assert_eq!(view.session.document().manifest(), &before);
    let commands = view.click("Insert shape");
    let points = apply_points(&mut view, commands);
    assert!(points.iter().any(|p| p.beat == 0.75 && p.value == 0.2));
    assert!(points.iter().any(|p| p.beat == 1.75 && p.value == 0.2));
    let after = view.session.document().manifest().clone();
    assert_eq!(
        after["tracks"][0]["audioClips"][0]["volumeEnvelope"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["extra"],
        33
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &before);
    view.session.redo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &after);

    let stored = serde_json::to_value(view.editor.clip_panel).unwrap();
    assert_eq!(stored["audio"]["picked"], "Playback");
    assert!(view.click("Sample").is_empty());
    view.size.y = 235.;
    let sample = view.idle();
    assert!(painted(&sample, "Reverse"));
    assert!(!painted(&sample, "Shapes"));
}

#[test]
fn short_shapes_panel_moves_optional_rows_to_more_and_keeps_their_values() {
    let mut view = points_view();
    assert!(view.click("Shapes").is_empty());
    let tall = view.idle();
    for name in ["Low / high", "Combine with envelope", "Insert shape"] {
        assert!(painted(&tall, name), "{name}");
    }
    view.size = vec2(520., 180.);
    let short = view.idle();
    for name in ["Repeats", "Insert shape", "More…"] {
        assert!(painted(&short, name), "{name}");
    }
    for name in ["Low / high", "Combine with envelope"] {
        assert!(!painted(&short, name), "{name}");
    }
    assert!(view.click("More…").is_empty());
    assert!(painted(&view.idle(), "Low / high"));
    assert!(view.click("Combine with envelope").is_empty());
    assert!(!view.session.can_undo());
    view.size = vec2(940., 580.);
    let tall = view.idle();
    assert!(painted(&tall, "Low / high"));
    assert!(
        tall.platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Combine with envelope")
                && n.toggled() == Some(egui::accesskit::Toggled::True))
    );
    let edits = view.click("Insert shape");
    let points = apply_points(&mut view, edits);
    assert!(
        points
            .iter()
            .any(|p| p.beat == 0.75 && (p.value - 0.1).abs() < 1e-6)
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert!(!view.session.can_undo());
}

#[test]
fn short_points_panel_keeps_values_visible_and_applies_the_line_from_more() {
    let mut view = points_view();
    view.size = vec2(470., 168.);
    let short = view.idle();
    for label in ["Position", "Value (dB)", "More…"] {
        assert!(painted(&short, label), "{label}");
    }
    assert!(!painted(&short, "Curve (%)"));
    assert!(view.click("More…").is_empty());
    let menu = view.idle();
    assert!(painted(&menu, "Curve (%)"));
    assert!(painted(&menu, "Step"));
    let edits = view.click("Step");
    let points = apply_points(&mut view, edits);
    assert_eq!(points[1].beat, 1.75 - 1. / 1024.);
    view.session.undo(view.session.stamp()).unwrap();
    assert!(!view.session.can_undo());
    view.session.redo(view.session.stamp()).unwrap();
    view.size = vec2(880., 460.);
    assert!(painted(&view.idle(), "Curve (%)"));
}

#[test]
fn envelope_panels_prioritize_the_primary_rows_at_intermediate_heights() {
    let mut view = points_view();
    assert!(view.click("Shapes").is_empty());
    view.size = vec2(800., 190.);
    let one_hidden = (180..=245).step_by(4).any(|height| {
        view.size.y = height as f32;
        let frame = view.idle();
        painted(&frame, "Combine with envelope")
            && !painted(&frame, "Low / high")
            && painted(&frame, "Insert shape")
            && painted(&frame, "More…")
    });
    assert!(one_hidden);
    view.size = vec2(510., 180.);
    assert!(view.click("Transform").is_empty());
    assert!(!painted(&view.idle(), "Scale in dB"));
    assert!(view.click("More…").is_empty());
    let edits = view.click("Reverse time");
    let points = apply_points(&mut view, edits);
    assert_eq!([points[0].value, points[1].value], [0.25, 0.5]);
    view.session.undo(view.session.stamp()).unwrap();
    assert!(view.click("Clean up").is_empty());
    let short = view.idle();
    assert!(painted(&short, "Apply clean up"));
    assert!(!painted(&short, "Leave selected points"));
    assert!(view.click("More…").is_empty());
    assert!(painted(&view.idle(), "Leave selected points"));
    assert!(!view.session.can_undo());
}

/// The spin buttons that read as a level, from left to right.
fn heights(output: &FullOutput) -> Vec<(String, Rect)> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let mut found: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == egui::accesskit::Role::SpinButton)
        .filter_map(|(_, node)| {
            let text = node.value()?.to_owned();
            let bounds = node.bounds()?;
            let level = text.contains("dB") || text.ends_with(['L', 'R', 'C']);
            level.then(|| {
                let min = pos2(bounds.x0 as f32, bounds.y0 as f32);
                (
                    text,
                    Rect::from_min_max(min, pos2(bounds.x1 as f32, bounds.y1 as f32)),
                )
            })
        })
        .collect();
    found.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
    found
}

/// EnvelopeShapesSection.cs 45-46 and 109-110.
#[test]
fn shape_heights_read_and_take_the_unit_of_the_envelope() {
    let mut view = points_view();
    view.size = vec2(940., 720.);
    assert!(view.click("Shapes").is_empty());
    let texts = |view: &mut ClipView| -> Vec<String> {
        heights(&view.idle())
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    };
    let type_height = |view: &mut ClipView, index: usize, text: &str| {
        let at = heights(&view.idle())[index].1.center();
        assert!(
            view.frame(vec![Event::PointerMoved(at), click(at, true)])
                .1
                .is_empty()
        );
        assert!(view.frame(vec![click(at, false)]).1.is_empty());
        view.idle();
        assert!(view.frame(vec![Event::Text(text.into())]).1.is_empty());
        assert!(view.frame(vec![press(Key::Enter)]).1.is_empty());
        view.idle();
    };
    assert_eq!(texts(&mut view), ["−14.0 dB", "−0.9 dB"]);
    type_height(&mut view, 0, "-20 dB");
    type_height(&mut view, 1, "−6");
    assert_eq!(texts(&mut view), ["−20.0 dB", "−6.0 dB"]);
    // Low stays at or below High, and High ends at the top of the range.
    type_height(&mut view, 0, "0");
    assert_eq!(texts(&mut view), ["−6.0 dB", "−6.0 dB"]);
    type_height(&mut view, 0, "-∞");
    type_height(&mut view, 1, "12");
    assert_eq!(texts(&mut view), ["−∞ dB", "0.0 dB"]);
    type_height(&mut view, 0, "-20");
    type_height(&mut view, 1, "loud");
    assert_eq!(texts(&mut view), ["−20.0 dB", "0.0 dB"]);
    let edits = view.click("Insert shape");
    let points = apply_points(&mut view, edits);
    let levels = points.iter().map(|p| p.value);
    let inside = |v: &f64| (0.1 - 1e-9..=1. + 1e-9).contains(v);
    assert!(
        levels
            .clone()
            .filter(inside)
            .any(|v| (v - 0.1).abs() < 1e-6)
    );
    assert!(levels.clone().any(|v| (v - 1.).abs() < 1e-6));
    view.session.undo(view.session.stamp()).unwrap();
    assert!(!view.session.can_undo());
}

/// The same heights on Pan, whose range is −1 to 1.
#[test]
fn shape_heights_on_pan_read_as_the_mixer_writes_them() {
    let mut view = points_view();
    view.size = vec2(940., 720.);
    show_pan(&mut view);
    assert!(view.click("Shapes").is_empty());
    let shown = |view: &mut ClipView| {
        let shown = heights(&view.idle());
        [shown[0].0.clone(), shown[1].0.clone()]
    };
    assert_eq!(shown(&mut view), ["60L", "80R"]);
    for (index, text) in [(0, "30L"), (1, "C")] {
        let at = heights(&view.idle())[index].1.center();
        view.frame(vec![Event::PointerMoved(at), click(at, true)]);
        view.frame(vec![click(at, false)]);
        view.idle();
        view.frame(vec![Event::Text(text.into())]);
        view.frame(vec![press(Key::Enter)]);
    }
    assert_eq!(shown(&mut view), ["30L", "C"]);
}

#[test]
fn f0961_points_read_and_write_song_time_on_a_retained_clip() {
    let mut view = ClipView::new();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":SAMPLE,"startBeat":4.,"lengthFrames":48000,"reversed":true,
        "retainedTiming":{"originalStartBeat":8,"flatBpm":240,"startSeconds":2.,"endSeconds":3.},
        "volumeEnvelope":[{"beat":1.,"value":0.5},{"beat":2.,"value":0.25}]
    }]}]);
    view.session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = view.session.document().manifest().clone();
    view.selection.track = view.session.track_id(0).unwrap();
    assert!(view.click("Envelope").is_empty());
    view.idle();
    select_all_points(&mut view);
    assert!(painted(&view.idle(), "2.1.3 – 2.2.1"));
    view.editor.show_time = true;
    assert!(painted(&view.idle(), "0:02.250 – 0:02.500"));
    let commands = typed_readout(&mut view, "Position", "0:02.500", Key::Enter);
    let points = apply_points(&mut view, commands);
    assert_eq!([points[0].beat, points[1].beat], [2., 3.]);
    let commands = typed_readout(&mut view, "Position", "+0:00.125", Key::Enter);
    let points = apply_points(&mut view, commands);
    assert_eq!([points[0].beat, points[1].beat], [2.5, 3.5]);
    let after = view.session.document().manifest().clone();
    for _ in 0..2 {
        view.session.undo(view.session.stamp()).unwrap();
    }
    assert_eq!(view.session.document().manifest(), &before);
    for _ in 0..2 {
        view.session.redo(view.session.stamp()).unwrap();
    }
    assert_eq!(view.session.document().manifest(), &after);
}
