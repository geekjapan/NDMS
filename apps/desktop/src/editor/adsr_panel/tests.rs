// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::arrangement::{Arrangement, add_track::TrackMenu};
use crate::settings::Language;
use crate::song::Waveform;
use eframe::egui::accesskit::{ActionRequest, Node, NodeId};
use eframe::egui::{Event, FullOutput, PointerButton, RawInput, Shape};
use ndms_project::ProjectDocument;
use serde_json::json;
use std::sync::Arc;

const SAMPLE: &str = "samples/synthetic.wav";

/// One clip of four beats, two seconds long, in the clip editor and in a lane.
struct View {
    ctx: Context,
    session: ProjectSession,
    assets: Assets,
    editor: Editor,
    arrangement: Arrangement,
    output: FullOutput,
    time: f64,
    held: Modifiers,
}

impl View {
    fn new(adsr: serde_json::Value) -> Self {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{"type": 0, "audioClips": [
            {"sample": SAMPLE, "startBeat": 1, "lengthFrames": 96_000, "adsr": adsr}
        ]}]);
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(Arc::new(Waveform::from_audio(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.5, -0.5]; 96_000],
            }))),
        );
        let ctx = Context::default();
        crate::theme::install(&ctx);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut arrangement = Arrangement::default();
        arrangement.selection = Some(Selection {
            track: session.track_id(0).unwrap(),
            clip: Some(0),
        });
        arrangement.pixels_per_beat = 80.;
        let mut view = Self {
            ctx,
            session,
            assets,
            editor: Editor::default(),
            arrangement,
            output: FullOutput::default(),
            time: 0.,
            held: Modifiers::NONE,
        };
        view.frame(vec![]);
        let header = view.node("ADSR").0;
        view.request(header, Action::Click, None);
        view.frame(vec![]);
        view
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<Command> {
        let song = Song::read(&self.session, &self.assets);
        let selection = self.arrangement.selection;
        let mut commands = Vec::new();
        self.time += 1. / 60.;
        self.output = self.ctx.run(
            RawInput {
                time: Some(self.time),
                modifiers: self.held,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(920., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::bottom("clip-editor")
                    .exact_height(560.)
                    .show(ctx, |ui| {
                        commands =
                            self.editor
                                .show(ui, &self.session, &song, &self.assets, selection, 0.);
                    });
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands.extend(
                        self.arrangement
                            .show(
                                ui,
                                &self.session,
                                &song,
                                &self.assets,
                                (0., false),
                                TrackMenu {
                                    language: Language::English,
                                    recent: &[],
                                },
                                &crate::mixer::CueOutput::Disabled,
                            )
                            .commands,
                    );
                });
            },
        );
        commands
    }

    fn nodes(&self) -> &[(NodeId, Node)] {
        &self
            .output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
    }

    fn node(&self, name: &str) -> (NodeId, Node) {
        self.nodes()
            .iter()
            .find(|(_, node)| {
                node.label() == Some(name)
                    && (node.supports_action(Action::Click)
                        || node.supports_action(Action::SetValue)
                        || node.is_disabled())
            })
            .unwrap_or_else(|| panic!("missing {name}"))
            .clone()
    }

    fn request(
        &mut self,
        target: NodeId,
        action: Action,
        data: Option<ActionData>,
    ) -> Vec<Command> {
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action,
            data,
        })])
    }

    fn rect(&self, name: &str) -> Rect {
        let bounds = self.node(name).1.bounds().unwrap();
        Rect::from_min_max(
            pos2(bounds.x0 as f32, bounds.y0 as f32),
            pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    }

    /// Moves a bar or a cell and applies what it writes.
    fn set(&mut self, name: &str, position: f64) -> ClipAdsr {
        let target = self.node(name).0;
        let data = Some(ActionData::NumericValue(position));
        let commands = self.request(target, Action::SetValue, data);
        self.apply(&commands)
    }

    fn apply(&mut self, commands: &[Command]) -> ClipAdsr {
        let [Command::SetAudioClipAdsr { adsr, .. }] = *commands else {
            panic!("expected one envelope edit, got {commands:?}");
        };
        self.session.apply(self.session.stamp(), commands).unwrap();
        self.frame(vec![]);
        adsr
    }

    fn text(&self, name: &str) -> String {
        self.node(name).1.value().unwrap().to_owned()
    }

    /// A click of its own: egui counts clicks of any button that follow each other at once.
    fn press(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> Vec<Command> {
        self.time += 1.;
        self.held = modifiers;
        let commands = self.click(pos, button, modifiers);
        self.held = Modifiers::NONE;
        commands
    }

    fn click(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> Vec<Command> {
        let event = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        };
        let mut commands = self.frame(vec![Event::PointerMoved(pos), event(true)]);
        commands.extend(self.frame(vec![event(false)]));
        commands
    }

    fn double(&mut self, pos: Pos2) -> Vec<Command> {
        let mut commands = self.press(pos, PointerButton::Primary, Modifiers::NONE);
        commands.extend(self.click(pos, PointerButton::Primary, Modifiers::NONE));
        commands
    }

    /// Types into the box that is open now.
    fn enter(&mut self, text: &str) -> Vec<Command> {
        let mut commands = self.frame(vec![]);
        commands.extend(self.frame(vec![Event::Text(text.into())]));
        commands.extend(self.frame(vec![key(Key::Enter)]));
        commands
    }

    fn typing(&self) -> bool {
        self.nodes().iter().any(|(_, node)| {
            node.role() == egui::accesskit::Role::TextInput
                && matches!(
                    node.label(),
                    Some("Attack" | "Decay" | "Sustain" | "Release")
                )
        })
    }

    fn shows(&self, text: &str) -> bool {
        self.output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, Shape::Text(shape) if shape.galley.text() == text))
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn f0915_envelope_bars_use_notas_scale_and_units() {
    let mut view = View::new(json!({}));
    assert!(view.node("Attack curve").1.is_disabled());
    assert_eq!(view.text("Attack"), "0\u{2009}ms");
    assert_eq!(view.text("Sustain"), "0.0\u{2009}dB");
    assert_eq!(view.set("Attack", 0.5).attack, 1.);
    assert_eq!(view.text("Attack"), "500\u{2009}ms");
    assert!(!view.node("Attack curve").1.is_disabled());
    assert_eq!(view.set("Attack curve", 0.35).attack_curve, 0.35);
    assert_eq!(view.text("Attack curve"), "+35\u{2009}%");
    assert_eq!(view.set("Attack curve", -0.2).attack_curve, -0.2);
    assert_eq!(view.text("Attack curve"), "−20\u{2009}%");
    assert_eq!(view.set("Attack", 1.).attack, 4.);
    assert_eq!(view.text("Attack"), "2.00\u{2009}s");
    assert_eq!(view.set("Sustain", 0.5).sustain, 0.5);
    assert_eq!(view.text("Sustain"), "−6.0\u{2009}dB");
    assert_eq!(view.set("Sustain", 0.).sustain, 0.);
    assert_eq!(view.text("Sustain"), "−∞\u{2009}dB");
}

#[test]
fn f0915_a_bar_stops_where_its_neighbours_begin() {
    let mut view = View::new(json!({"attack": 1, "decay": 1, "sustain": 0.5}));
    assert_eq!(view.set("Release", 1.).release, 2.);
    let mut view = View::new(json!({"attack": 0.5, "release": 3}));
    assert_eq!(view.set("Decay", 0.9).decay, 0.5);
    let mut view = View::new(json!({"decay": 1, "release": 1, "sustain": 0.5}));
    assert_eq!(view.set("Attack", 1.).attack, 2.);
}

#[test]
fn f0915_double_click_and_the_menu_reset_and_type() {
    let mut view = View::new(json!({
        "attack": 1, "attackCurve": 0.5, "decay": 1, "decayCurve": 0.5,
        "sustain": 0.5, "release": 1
    }));
    // Away from the number a double-click resets the row.
    let commands = view.double(view.rect("Decay").right_center() - vec2(6., 0.));
    let adsr = view.apply(&commands);
    assert_eq!((adsr.decay, adsr.decay_curve, adsr.sustain), (0., 0., 0.5));
    let commands = view.double(view.rect("Sustain").right_center() - vec2(6., 0.));
    assert_eq!(view.apply(&commands).sustain, 1.);
    let commands = view.double(view.rect("Attack curve").center());
    let adsr = view.apply(&commands);
    assert_eq!((adsr.attack, adsr.attack_curve), (1., 0.));

    // On the number it types. A quarter of the clip fills half the bar.
    assert!(
        view.double(view.rect("Attack").left_center() + vec2(16., 0.))
            .is_empty()
    );
    view.frame(vec![]);
    assert!(view.typing());
    let commands = view.enter("250 ms");
    assert_eq!(view.apply(&commands).attack, 0.5);
    assert!(!view.typing());

    // Option-click types. A bare number keeps the unit on show, or takes the one that fits
    // (ValueText.cs:124-143).
    for (typed, attack) in [
        ("300", 0.6),
        ("0,4 s", 0.8),
        ("1.25", 0.0025),
        ("9 s", 3.),
        ("1.25", 2.5),
        ("300", 0.6),
    ] {
        view.press(
            view.rect("Attack").center(),
            PointerButton::Primary,
            Modifiers::ALT,
        );
        let commands = view.enter(typed);
        let adsr = view.apply(&commands);
        assert!((adsr.attack - attack).abs() < 1e-9, "{typed}: {adsr:?}");
    }

    view.press(
        view.rect("Release").center(),
        PointerButton::Secondary,
        Modifiers::NONE,
    );
    view.frame(vec![]);
    let reset = view.node("Reset to default").0;
    let commands = view.request(reset, Action::Click, None);
    assert_eq!(view.apply(&commands).release, 0.);
}

/// AudioClipEditorView.cs:960-964.
#[test]
fn f0915_the_editor_handles_stand_on_the_edges_of_the_played_part() {
    let view = View::new(json!({}));
    let wave = view
        .nodes()
        .iter()
        .find(|(_, node)| node.label() == Some("Audio waveform split position"))
        .and_then(|(_, node)| node.bounds())
        .unwrap();
    let mut squares: Vec<_> = view
        .output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.rect.size() == vec2(7., 7.) && rect.rect.top() > 340. => {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .collect();
    squares.sort_by(|a, b| a.x.total_cmp(&b.x));
    let top = wave.y0 as f32 + crate::editor::TIME_HEADER + 6.;
    let edges = [wave.x0, wave.x1].map(|x| pos2(x as f32, top));
    assert_eq!(squares.len(), 2);
    for (square, edge) in squares.into_iter().zip(edges) {
        assert!(square.distance(edge) < 0.01, "{square:?} {edge:?}");
    }
}

#[test]
fn f0915_a_held_bar_previews_and_writes_once() {
    let mut view = View::new(json!({}));
    let bar = view.rect("Attack");
    let button = |pos, pressed, modifiers| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    let start = bar.center();
    for (escape, modifiers, position) in [
        (true, Modifiers::NONE, 0.),
        (false, Modifiers::NONE, 0.5),
        (false, Modifiers::SHIFT, 0.05),
    ] {
        view.held = modifiers;
        view.frame(vec![
            Event::PointerMoved(start),
            button(start, true, modifiers),
        ]);
        let half = start + vec2(bar.width() / 4., -35.);
        view.frame(vec![Event::PointerMoved(half)]);
        assert!(view.shows(&view.text("Attack")) || !escape);
        if escape {
            assert!(view.frame(vec![key(Key::Escape)]).is_empty());
        }
        let commands = view.frame(vec![button(half, false, modifiers)]);
        view.held = Modifiers::NONE;
        if escape {
            assert!(commands.is_empty(), "{commands:?}");
            assert!(!view.session.can_undo());
            continue;
        }
        let adsr = view.apply(&commands);
        let expected = position * position * 4.;
        assert!(
            (adsr.attack - expected).abs() < 1e-3,
            "{modifiers:?}: {adsr:?}"
        );
        view.session.undo(view.session.stamp()).unwrap();
        view.frame(vec![]);
    }
}

#[test]
fn f0915_a_lane_handle_types_and_resets_from_its_own_menu() {
    let mut view = View::new(json!({"attack": 1, "attackCurve": 0.5, "sustain": 1}));
    let squares = |view: &View| {
        let mut squares: Vec<_> = view
            .output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect)
                    if rect.rect.size() == vec2(7., 7.) && rect.rect.bottom() < 340. =>
                {
                    Some(rect.rect.center())
                }
                _ => None,
            })
            .collect();
        squares.sort_by(|a, b| a.x.total_cmp(&b.x));
        squares
    };
    let attack = squares(&view)[0];
    view.press(attack, PointerButton::Secondary, Modifiers::NONE);
    view.frame(vec![]);
    assert!(view.shows("Type value…") && view.shows("Reset to default"));
    assert!(!view.shows("Duplicate linked"));
    let reset = view.node("Reset to default").0;
    let commands = view.request(reset, Action::Click, None);
    assert_eq!(view.apply(&commands), ClipAdsr::default());
    view.session.undo(view.session.stamp()).unwrap();
    view.frame(vec![]);

    assert!(
        view.press(attack, PointerButton::Primary, Modifiers::ALT)
            .is_empty()
    );
    view.frame(vec![]);
    assert!(view.typing());
    let commands = view.enter("250 ms");
    let adsr = view.apply(&commands);
    assert_eq!((adsr.attack, adsr.attack_curve), (0.5, 0.5));

    // Away from the handles the clip keeps its menu.
    let body = attack + vec2(120., 30.);
    view.press(body, PointerButton::Secondary, Modifiers::NONE);
    view.frame(vec![]);
    assert!(view.shows("Duplicate linked") && !view.shows("Type value…"));
}
