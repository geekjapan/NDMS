// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use eframe::egui::{
    self, CentralPanel, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    accesskit::{Action as Act, Node, Role},
    epaint::{ClippedShape, Primitive},
};
use ndms_project::ProjectDocument;
use ndms_session::{AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use crate::{
    Action, Desktop, Workspace,
    control_automation::{Request, take},
    devices_editor::{
        DeviceEditor, device_name, effect_panel::tests::key, parameters::capture_cv_control,
        registered_slug, tests as editor,
    },
    theme,
};

mod patch;
mod wheel;

const SAMPLER: i32 = 1;
const PHYSICAL: i32 = 2;
const AURORA: i32 = 5;
const VOLT: i32 = 6;
const BASS: i32 = 7;
const GRAIN: i32 = 10;

fn button(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

struct Rig {
    ctx: Context,
    app: Desktop,
    panel: DeviceEditor,
    kind: i32,
    width: f32,
    hovered: Option<usize>,
    paint: Vec<ClippedShape>,
}

impl Rig {
    fn new(kind: i32, width: f32) -> Self {
        let mut document = ProjectDocument::new();
        let mut instrument = json!({"kind": kind});
        if kind == SAMPLER {
            let audio = ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.3; 2]; 24_000],
            };
            let sample = ndms_project::PreparedAudio::stage(audio.into(), 1).unwrap();
            instrument["sampler"] = json!({"sample": sample.path(), "rootNote": 60});
            document = document.with_prepared_audio_asset(sample).unwrap();
        }
        let mut manifest = document.manifest().clone();
        manifest["formatVersion"] = json!(39);
        manifest["tracks"] = json!([{"type": 1, "name": "Part", "instrument": instrument}]);
        Self::open(document.with_manifest(manifest).unwrap(), kind, width)
    }

    fn open(document: ProjectDocument, kind: i32, width: f32) -> Self {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        ctx.options_mut(|options| options.input_options.max_double_click_delay = 0.);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let mut rig = Self {
            ctx,
            app,
            panel: DeviceEditor::default(),
            kind,
            width,
            hovered: None,
            paint: vec![],
        };
        rig.click(&device_name(
            registered_slug(DeviceKind::Instrument, kind).unwrap(),
        ));
        if kind == SAMPLER {
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !texts(&mut rig).iter().any(|text| text == "Trim silence") {
                assert!(std::time::Instant::now() < limit, "the sample did not load");
                std::thread::yield_now();
            }
        }
        rig
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn device(&self) -> (TrackId, DeviceId) {
        let track = self.session().track_id(0).unwrap();
        let device = self.session().device_id(track, DeviceKind::Instrument, 0);
        (track, device.unwrap())
    }

    fn index(&self, id: &str) -> usize {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == self.kind)
            .unwrap();
        let position = registration.parameters.iter().position(|p| p.id == id);
        position.unwrap_or_else(|| panic!("no parameter {id}"))
    }

    fn values(&self) -> Vec<f32> {
        let document = self.session().document();
        ndms_instruments::read_parameter_values(
            document,
            &document.manifest()["tracks"][0]["instrument"],
        )
        .unwrap()
    }

    fn value(&self, id: &str) -> f32 {
        self.values()[self.index(id)]
    }

    fn set(&mut self, id: &str, value: f64) {
        let (_, device) = self.device();
        let index = self.index(id);
        self.edit(vec![Command::SetDeviceParameter {
            device,
            index,
            value,
        }]);
    }

    fn edit(&mut self, commands: Vec<Command>) {
        if !commands.is_empty() {
            let stamp = self.session().stamp();
            self.app
                .dispatch(Action::PanelCommands(stamp, commands), &self.ctx);
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<Node>, Vec<Command>) {
        self.frame_then(events, |_, _| {})
    }

    /// `after` runs inside the frame, where the app hands momentary controls to the engine.
    fn frame_then(
        &mut self,
        events: Vec<Event>,
        mut after: impl FnMut(&Context, &ProjectSession),
    ) -> (Vec<Node>, Vec<Command>) {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0);
        self.panel.refresh(session, track);
        let mut commands = Vec::new();
        let mut hovered = None;
        let (panel, width, kind) = (&mut self.panel, self.width, self.kind);
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 2400.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                commands.clear();
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    hovered = capture_cv_control(ui, |ui| {
                        panel.show(ui, session, track, &mut commands);
                    });
                    assert!(
                        ui.min_rect().right() <= right + 1.0,
                        "kind {kind}: {} exceeds {right} at width {width}",
                        ui.min_rect().right()
                    );
                });
                after(ctx, session);
            },
        );
        self.hovered = hovered.map(|(index, _)| index);
        self.paint = output.shapes;
        let tree = output.platform_output.accesskit_update.unwrap();
        (
            tree.nodes.into_iter().map(|(_, node)| node).collect(),
            commands,
        )
    }

    fn node(&mut self, label: &str) -> Node {
        let (nodes, edits) = self.frame(vec![]);
        assert!(edits.is_empty());
        // A caption may repeat a tab's name, so prefer the control.
        nodes
            .iter()
            .filter(|node| {
                node.bounds().is_some()
                    && node.label().or(node.value()).map(str::trim_end) == Some(label)
            })
            .max_by_key(|node| !matches!(node.role(), Role::Label | Role::TextRun))
            .unwrap_or_else(|| {
                let labels: Vec<_> = nodes.iter().filter_map(|node| node.label()).collect();
                panic!("missing {label:?} in {labels:?}")
            })
            .clone()
    }

    fn at(&mut self, label: &str) -> Pos2 {
        center(&self.node(label))
    }

    /// The parameters whose menu opens somewhere on the page.
    fn offered(&mut self) -> BTreeSet<usize> {
        let (nodes, _) = self.frame(vec![]);
        let controls = nodes.iter().filter(|node| {
            node.bounds().is_some()
                && (node.supports_action(Act::Click)
                    || matches!(node.role(), Role::SpinButton | Role::Slider))
        });
        controls
            .filter_map(|node| {
                self.frame(vec![Event::PointerMoved(center(node))]);
                self.hovered
            })
            .collect()
    }

    fn press(&mut self, at: Pos2, button: PointerButton) -> Vec<Command> {
        let event = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(at), event(true), event(false)])
            .1
    }

    fn click(&mut self, label: &str) {
        let at = self.at(label);
        let commands = self.press(at, PointerButton::Primary);
        self.edit(commands);
    }

    fn enter(&mut self, label: &str, text: &str) {
        let at = self.at(label);
        assert!(self.press(at, PointerButton::Primary).is_empty());
        self.frame(vec![]);
        assert!(self.ctx.wants_keyboard_input(), "{label} takes no typing");
        self.frame(vec![Event::Text(text.into())]);
        let commands = self.frame(key(Key::Enter, Modifiers::NONE)).1;
        assert_eq!(commands.len(), 1, "{label} <- {text}: {commands:?}");
        self.edit(commands);
    }

    fn shown(&mut self, label: &str) -> String {
        let node = self.node(label);
        node.value().unwrap_or_default().to_owned()
    }

    /// Play each frame at its beat with automation recording on.
    fn record(&mut self, frames: impl IntoIterator<Item = (f64, Vec<Event>)>) {
        if !self.app.tempo_recording.write_armed() {
            self.app
                .dispatch(Action::ToggleTempoRecording, &self.ctx.clone());
        }
        self.app.playback.playing = true;
        for (beat, events) in frames {
            self.app.playback.beat = beat;
            self.app.publish_graph_recording(&self.ctx);
            let commands = self.frame(events).1;
            self.app.record_parameter_drags(&self.ctx);
            self.edit(commands);
            self.app.finish_parameter_pointer(&self.ctx);
        }
        self.app.playback.playing = false;
    }

    /// The beats and values that the instrument's lane for `id` holds, in playing order.
    fn points(&self, id: &str) -> Vec<(f64, f64)> {
        let manifest = self.session().document().manifest();
        let lanes = manifest["tracks"][0]["automation"].as_array();
        let name = ndms_instruments::named_automation_parameter(self.kind, self.index(id));
        let lane = lanes
            .into_iter()
            .flatten()
            .find(|lane| lane["pluginParamId"] == name.unwrap());
        lane.unwrap_or_else(|| panic!("no lane for {id}: {lanes:?}"))["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| {
                let number = |key: &str| point[key].as_f64().unwrap();
                (number("beat"), number("value"))
            })
            .collect()
    }

    fn lane(&self, id: &str) -> Vec<f64> {
        self.points(id).into_iter().map(|point| point.1).collect()
    }

    fn undo(&mut self) {
        let session = &mut self.app.workspace.as_mut().unwrap().session;
        session.undo(session.stamp()).unwrap();
    }

    fn values_after_reopening(&self) -> Vec<f32> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().canonicalize().unwrap().join("Card.nota");
        ndms_storage::save_as(self.session().document(), &path).unwrap();
        Self::open(ProjectDocument::open(&path).unwrap(), self.kind, self.width).values()
    }
}

fn center(node: &Node) -> Pos2 {
    let bounds = node.bounds().unwrap();
    egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.) as f32,
        ((bounds.y0 + bounds.y1) / 2.) as f32,
    )
}

/// Every page of the card, as the labels to click from the page before it.
fn pages(kind: i32) -> &'static [&'static [&'static str]] {
    match kind {
        SAMPLER => &[&[], &["Pitch"], &["Env"], &["Filter"], &["Mod"]],
        PHYSICAL => &[&[], &["Resonator"], &["Resonator 2"]],
        AURORA => &[
            // Its Global page is open from the start: AuroraInstrumentCard.cs:139.
            &[],
            &["Filter"],
            &["Env"],
            &["LFO"],
            &["Mod", "1–3"],
            &["4–6"],
            &["7–8"],
            &["FX"],
        ],
        VOLT => &[
            &[],
            &["Filter"],
            &["Filter 2", "Voice"],
            &["Env"],
            &["LFO"],
            &["Mod"],
            &["Macro"],
        ],
        GRAIN => &[&[], &["Pitch"], &["Variation"], &["Filter"], &["Amp"]],
        _ => &[&[], &["Mod"]],
    }
}

#[test]
fn every_sound_control_offers_automation_and_cv_on_its_card() {
    for kind in [SAMPLER, PHYSICAL, AURORA, VOLT, BASS, GRAIN] {
        // The stack, and a row that holds the L card, 700 wide, with all that follows it.
        for width in [260.0, 1040.0] {
            let mut rig = Rig::new(kind, width);
            let mut offered = BTreeSet::new();
            for clicks in pages(kind) {
                for label in *clicks {
                    rig.click(label);
                }
                offered.extend(rig.offered());
                if matches!(kind, AURORA | VOLT) && clicks.contains(&"Mod") {
                    // The routing matrix scrolls sideways in a narrow dock.
                    let first = ndms_instruments::parameter_name(kind, rig.index("mtx0_0"));
                    let at = rig.at(first.unwrap());
                    for _ in 0..4 {
                        let mut events = vec![Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(-90., 0.),
                            modifiers: Modifiers::NONE,
                        }];
                        rig.frame(vec![Event::PointerMoved(at)]);
                        for _ in 0..30 {
                            rig.frame(std::mem::take(&mut events));
                        }
                        offered.extend(rig.offered());
                    }
                }
            }
            let missing: Vec<_> = (0..rig.values().len())
                // The size buttons in the card's title set the Volt's "view".
                .filter(|&index| kind != VOLT || index != rig.index("view"))
                // Nota's waveform has no menu for its markers: SamplerViews.cs:250.
                .filter(|index| kind != SAMPLER || ![4, 5, 8, 9].contains(index))
                .filter(|index| !offered.contains(index))
                .map(|index| ndms_instruments::parameter_name(kind, index).unwrap())
                .collect();
            assert!(missing.is_empty(), "kind {kind} at {width}: {missing:?}");
        }
    }
}

#[test]
fn choices_switches_and_routes_open_their_automation_lane() {
    for (kind, page, controls) in [
        (
            SAMPLER,
            "Filter",
            &[
                ("Filter LP", "filtertype"),
                ("Filter Notch", "filternotch"),
                ("Filter 24 dB", "filterslope"),
                ("Voice Mono", "voicemode"),
            ][..],
        ),
        (
            PHYSICAL,
            "Exciter",
            &[
                ("HP", "noisetype"),
                ("Mono", "mono"),
                ("Exp", "noiseenvexp"),
            ][..],
        ),
        (
            AURORA,
            "Mod",
            &[("Env 1 → Pitch", "mtx0_0"), ("Random → Pan", "mtx7_6")],
        ),
        (
            VOLT,
            "Macro",
            &[
                ("Macro 1", "mac0val"),
                ("Macro 8 target", "mac7dest"),
                ("Legato", "legato"),
            ],
        ),
        (
            GRAIN,
            "Filter",
            &[("HP", "filtype"), ("Freeze", "scanmode")],
        ),
        (
            BASS,
            "Signal",
            &[
                ("Notch", "filtype"),
                ("24 dB", "filslope"),
                ("Legato", "legato"),
            ],
        ),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        rig.click(page);
        for &(label, id) in controls {
            let at = rig.at(label);
            take(&rig.ctx);
            assert!(rig.press(at, PointerButton::Secondary).is_empty());
            rig.click("Show automation");
            let ((track, device), index) = (rig.device(), rig.index(id));
            assert!(
                matches!(
                    take(&rig.ctx),
                    Some((_, Request::Show(Some(shown), AutomationTarget::Device { device: d, param })))
                        if shown == track && d == device && param == index
                ),
                "{label}"
            );
        }
    }
}

/// ValueEntry.cs 105-113 and 332-361: the menu types over the whole value.
#[test]
fn f2014_instrument_value_menus_offer_typing() {
    const FLUX: i32 = 11;
    for (kind, label, id, typed, stored) in [
        (AURORA, "Osc1 Detune", "osc1detune", "-10 c", 0.4),
        (FLUX, "space", "space", "25%", 0.25),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        rig.set(id, 0.75);
        let at = rig.at(label);
        assert!(rig.press(at, PointerButton::Secondary).is_empty());
        rig.click("Type value…");
        rig.frame(vec![]);
        assert!(rig.ctx.wants_keyboard_input(), "{label} takes no typing");
        rig.frame(vec![Event::Text(typed.into())]);
        let commands = rig.frame(key(Key::Enter, Modifiers::NONE)).1;
        assert_eq!(commands.len(), 1, "{label}: {commands:?}");
        rig.edit(commands);
        assert!((rig.value(id) - stored).abs() < 1e-6, "{label}");
        rig.undo();
        assert_eq!(rig.value(id), 0.75, "{label}");
    }
    // A switch has nothing to type.
    let mut rig = Rig::new(PHYSICAL, 720.0);
    rig.click("Exciter");
    let at = rig.at("Mono");
    rig.press(at, PointerButton::Secondary);
    let (nodes, _) = rig.frame(vec![]);
    let offers = |text| nodes.iter().any(|node| node.label() == Some(text));
    assert!(offers("Show automation") && !offers("Type value…"));
}

#[test]
fn cards_show_and_accept_the_engines_own_units() {
    // Label, parameter, stored value, what Nota prints for it, typed text and the value it stores.
    type Case = (
        &'static str,
        &'static str,
        f64,
        &'static str,
        &'static str,
        f64,
    );
    let cases: [(i32, &[&str], &[Case]); 24] = [
        // SamplerModel.cs:37-69 and SamplerInstrumentCard.cs.
        (
            SAMPLER,
            &[],
            &[
                ("Out Volume", "volume", 0.5, "−6.0 dB", "-12", 0.251_189),
                ("Voice Glide", "glide", 0., "0 ms", "2 s", 1.),
                ("Out Level", "output", 0.5, "50%", "100", 1.),
                ("Sample Gain", "gain", 0.75, "+12.0 dB", "-6", 0.375),
                ("Vel → Start", "velstart", 0.75, "+50%", "-100%", 0.),
            ],
        ),
        (
            SAMPLER,
            &["Pitch"],
            &[
                (
                    "Pitch Transpose",
                    "transpose",
                    0.75,
                    "+12 st",
                    "-7",
                    0.354_167,
                ),
                ("Pitch Detune", "detune", 0.25, "−25 c", "10 c", 0.6),
                ("Bend Range", "bendrange", 0.5, "12 st", "24", 1.),
            ],
        ),
        (
            SAMPLER,
            &["Env"],
            &[
                ("Env Attack", "attack", 1., "4.00 s", "0.5 ms", 0.),
                ("Env Sustain", "sustain", 0., "−∞ dB", "0 dB", 1.),
                ("Env Decay Curve", "dcurve", 0.25, "−50%", "+100%", 1.),
            ],
        ),
        (
            SAMPLER,
            &["Filter", "Filter LP", "Env → Cutoff"],
            &[
                ("Filter Cutoff", "cutoff", 1., "20 kHz", "20 Hz", 0.),
                ("Filter Drive", "filterdrive", 0.5, "12.0 dB", "24", 1.),
                ("Filter Env Amount", "envamount", 0.75, "+3.0 oct", "-6", 0.),
                ("MPE Slide", "mpeslide", 0.75, "+2.0 oct", "-4", 0.),
            ],
        ),
        (
            SAMPLER,
            &["Mod"],
            &[
                ("LFO Rate", "lforate", 1., "30 Hz", "0.05 Hz", 0.),
                ("LFO Pitch", "lfopitch", 0.75, "+12.0 st", "-6", 0.375),
                ("Pitch Env Amount", "penvamt", 0.75, "+24.0 st", "-48", 0.),
            ],
        ),
        (
            AURORA,
            &[],
            &[
                ("Osc1 Octave", "osc1oct", 2. / 3., "+1", "-2", 1. / 6.),
                ("Osc1 Detune", "osc1detune", 0.75, "+25 c", "-10 c", 0.4),
                ("Sub Octave", "suboct", 0.25, "−2", "0", 0.75),
                ("Unison", "unison", 0.5, "4", "7", 1.),
                ("Unison Detune", "unidetune", 0.5, "25 c", "40", 0.8),
                ("Osc1 Position", "position", 0.4, "7/16", "16/16", 1.),
            ],
        ),
        (
            AURORA,
            &["Filter"],
            &[
                ("Cutoff", "cutoff", 0.5, "600 Hz", "1.8 kHz", 0.661_505),
                ("Filter 2 Freq", "fil2freq", 1., "18 kHz", "20 Hz", 0.),
                ("Filter 1 Env", "fil1env", 0.75, "+50%", "-20%", 0.4),
            ],
        ),
        (
            AURORA,
            &["Env"],
            &[
                ("Attack", "attack", 1., "2.00 s", "1 ms", 0.),
                ("Env2 Decay", "env2decay", 0.5, "77 ms", "3 s", 1.),
                ("Release", "release", 0., "2 ms", "4 s", 1.),
            ],
        ),
        (
            AURORA,
            &["LFO"],
            &[
                ("LFO1 Rate", "lfo1rate", 0.5, "1.0 Hz", "20 Hz", 1.),
                ("LFO2 Rate", "lfo2rate", 0., "0.05 Hz", "1 Hz", 0.5),
            ],
        ),
        (
            VOLT,
            &[],
            &[
                ("Osc1 Octave", "osc1octave", 2. / 3., "+1", "-3", 0.),
                ("Osc2 Semi", "osc2semi", 0.25, "−6", "12", 1.),
                ("Osc2 Detune", "osc2detune", 0.55, "+5 c", "-10 c", 0.4),
                ("Osc1 Shape", "osc1shape", 0., "off", "25%", 0.25),
                ("Osc1 Pulse Width", "osc1pw", 0.5, "50%", "95%", 1.),
                ("Osc1 Phase", "osc1phase", 0., "free", "90°", 0.25),
                ("Osc2 Phase", "osc2phase", 0.5, "180°", "free", 0.),
                ("Glide", "glide", 0., "off", "600 ms", 1.),
                ("Out Pan", "outpan", 0.25, "L50", "R30", 0.65),
            ],
        ),
        (
            VOLT,
            &["Filter", "Filter 2", "Voice"],
            &[
                ("Filter 2 Freq", "fil2freq", 1., "18 kHz", "20 Hz", 0.),
                ("Filter 2 Reso", "fil2reso", 0.15, "0.15", "0.5", 0.5),
                ("Filter 2 Env", "fil2env", 0.25, "−50%", "+100%", 1.),
                ("Amp1 Pan", "amp1pan", 0.5, "C", "L100", 0.),
            ],
        ),
        (
            VOLT,
            &["Env"],
            &[
                ("Attack", "attack", 1., "2.00 s", "1 ms", 0.),
                ("Filter Release", "frelease", 1., "5.00 s", "2 ms", 0.),
            ],
        ),
        (
            VOLT,
            &["LFO"],
            &[
                ("LFO1 Rate", "lfo1rate", 0.5, "1.0 Hz", "20 Hz", 1.),
                ("LFO1 Fade", "lfo1fade", 0., "off", "5 s", 1.),
                ("Vibrato", "vibamt", 0.5, "25 c", "50 c", 1.),
            ],
        ),
        (
            VOLT,
            &["Macro"],
            &[
                ("Macro 1", "mac0val", 0.5, "50%", "100", 1.),
                ("Macro 1 Amount", "mac0amt", 0.75, "+50%", "-100%", 0.),
            ],
        ),
        // GrainInstrumentCard.cs:42-61.
        (
            GRAIN,
            &[],
            &[
                ("Grain Size", "grainsize", 0.5, "40 ms", "400 ms", 1.),
                ("Density", "density", 0.5, "4.5×", "8", 1.),
                ("Position", "position", 0.25, "25%", "50", 0.5),
                ("Pan", "pan", 0.25, "L50", "R30", 0.65),
            ],
        ),
        (
            GRAIN,
            &["Pitch"],
            &[
                ("Coarse", "coarse", 0.75, "+12.0 st", "-6", 0.375),
                ("Fine", "fine", 0.25, "−50 ct", "100 ct", 1.),
            ],
        ),
        (
            GRAIN,
            &["Variation"],
            &[
                ("Pitch Rand", "pitchrand", 0.5, "±6.0 st", "±3 st", 0.25),
                ("Pos Rand", "posrand", 0.1, "10%", "20%", 0.2),
            ],
        ),
        (
            GRAIN,
            &["Filter"],
            &[("Filter Freq", "filfreq", 0., "60 Hz", "18 kHz", 1.)],
        ),
        (
            GRAIN,
            &["Amp"],
            &[
                ("Attack", "attack", 0., "1 ms", "3 s", 1.),
                ("Release", "release", 1., "6.00 s", "3 ms", 0.),
            ],
        ),
        (
            BASS,
            &[],
            &[
                ("Pulse Width", "oscpw", 0.5, "50%", "95%", 1.),
                ("Osc Octave", "oscoctave", 0.25, "−1 oct", "2 oct", 1.),
                ("Osc Semi", "oscsemi", 0.5, "0 st", "-7", 0.208_333),
                ("Filter Freq", "filfreq", 0., "30 Hz", "18 kHz", 1.),
                ("Filter Env", "filenv", 0.25, "−50%", "+100%", 1.),
                ("Glide", "glide", 0., "off", "600 ms", 1.),
                ("Unison", "unison", 0., "off", "40%", 0.4),
                ("Out Pan", "outpan", 0.25, "L50", "R30", 0.65),
            ],
        ),
        (
            BASS,
            &["Mod"],
            &[
                ("LFO Rate", "lforate", 1., "30 Hz", "0.05 Hz", 0.),
                ("LFO →Pitch", "lfopitch", 0.75, "+6.0 st", "-3", 0.375),
                ("Filter Decay", "fdecay", 1., "4.00 s", "2 ms", 0.),
                ("Release", "release", 1., "5.00 s", "2 ms", 0.),
            ],
        ),
        (
            PHYSICAL,
            &[],
            &[
                ("Mallet Stiffness", "malletstiff", 0.45, "45%", "10", 0.1),
                ("Noise Env", "noiseenv", 0.75, "+50%", "-100%", 0.),
                ("Noise Freq", "noisefreq", 1., "12 kHz", "60 Hz", 0.),
                ("Noise Attack", "noisea", 1., "2.00 s", "1 ms", 0.),
                ("Tune", "tune", 0.75, "+12 st", "-24 st", 0.),
                ("Fine", "fine", 0.25, "−50 c", "100 c", 1.),
                ("Note Off", "noteoff", 0.3, "30%", "70%", 0.7),
                ("Pan", "pan", 1., "R100", "C", 0.5),
            ],
        ),
        (
            PHYSICAL,
            &["Resonator"],
            &[
                ("Res1 Decay", "r1decay", 0., "40 ms", "18 s", 1.),
                ("Res1 Ratio", "r1ratio", 0.5, "1.00", "1.25", 0.75),
                ("Res1 Tune", "r1tune", 0.6, "+4.8 st", "-12 st", 0.25),
                ("Res Mix", "resmix", 0.75, "50 / 100", "100 / 40", 0.2),
            ],
        ),
        (
            PHYSICAL,
            &["Resonator", "Resonator 2"],
            &[("Res2 Tune", "r2tune", 0.5, "0 st", "24", 1.)],
        ),
    ];
    for (kind, clicks, cases) in cases {
        let mut rig = Rig::new(kind, 720.0);
        for label in clicks {
            rig.click(label);
        }
        for &(label, id, stored, shown, typed, expected) in cases {
            rig.set(id, stored);
            assert_eq!(rig.shown(label), shown, "{label}");
            let before = rig.values();
            rig.enter(label, typed);
            let mut after = before.clone();
            after[rig.index(id)] = expected as f32;
            assert!(
                (rig.value(id) - expected as f32).abs() < 1e-5,
                "{label} <- {typed}: {}",
                rig.value(id)
            );
            after[rig.index(id)] = rig.value(id);
            assert_eq!(rig.values(), after, "{label} changed another parameter");
            rig.undo();
            assert_eq!(rig.values(), before, "{label}");
        }
    }
}

#[test]
fn bass_and_physical_buttons_write_the_corners_nota_writes() {
    for (kind, cases) in [
        (
            BASS,
            &[
                ("Osc square", "oscshape", 1.),
                ("Osc saw", "oscshape", 2. / 3.),
                ("Osc triangle", "oscshape", 1. / 3.),
                ("Osc sine", "oscshape", 0.),
                ("Sub triangle", "subwave", 1.),
                ("Sub square", "subwave", 0.5),
                ("Sub octave −2", "suboctave", 1.),
                ("BP", "filtype", 2. / 3.),
                ("12 dB", "filslope", 0.),
                ("Poly", "mono", 0.),
                ("Legato", "legato", 1.),
                ("±12", "bendrange", 1.),
            ][..],
        ),
        (
            PHYSICAL,
            &[
                ("BP", "noisetype", 0.5),
                ("Exp", "noiseenvexp", 1.),
                ("Mono", "mono", 1.),
            ],
        ),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        for &(label, id, expected) in cases {
            rig.click(label);
            assert!(
                (f64::from(rig.value(id)) - expected).abs() < 1e-6,
                "{label}"
            );
        }
        let edited = rig.values();
        assert_eq!(rig.values_after_reopening(), edited);
    }
}

#[test]
fn chips_and_fields_write_automation_while_the_song_records() {
    for (kind, clicks, chip, chip_id, field, field_id) in [
        (
            PHYSICAL,
            &[][..],
            "HP",
            "noisetype",
            "Noise Freq",
            "noisefreq",
        ),
        (AURORA, &["Mod"], "Mono", "mono", "LFO 1 → Cutoff", "mtx2_3"),
        (BASS, &[], "Osc square", "oscshape", "Pulse Width", "oscpw"),
        (VOLT, &["Mod"], "Mono", "mono", "LFO 2 → Pan", "mtx3_5"),
    ] {
        let mut rig = Rig::new(kind, 720.0);
        for label in clicks {
            rig.click(label);
        }
        let before = rig.session().document().manifest().clone();
        rig.app
            .dispatch(Action::ToggleTempoRecording, &rig.ctx.clone());
        rig.app.playback.playing = true;
        rig.app.playback.beat = 1.0;
        rig.app.publish_graph_recording(&rig.ctx);
        rig.click(chip);
        rig.app.finish_parameter_pointer(&rig.ctx);
        let start = rig.at(field);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for (beat, events) in [
            (2.0, vec![Event::PointerMoved(start), button(start, true)]),
            (2.25, vec![Event::PointerMoved(start - egui::vec2(0., 30.))]),
            (2.5, vec![Event::PointerMoved(start - egui::vec2(0., 60.))]),
            (2.75, vec![button(start - egui::vec2(0., 60.), false)]),
        ] {
            rig.app.playback.beat = beat;
            rig.app.publish_graph_recording(&rig.ctx);
            let commands = rig.frame(events).1;
            rig.app.record_parameter_drags(&rig.ctx);
            rig.edit(commands);
            rig.app.finish_parameter_pointer(&rig.ctx);
        }
        let manifest = rig.session().document().manifest().clone();
        let lanes = manifest["tracks"][0]["automation"].as_array().unwrap();
        for id in [chip_id, field_id] {
            let lane = lanes.iter().find(|lane| lane["pluginParamId"] == id);
            let lane = lane.unwrap_or_else(|| panic!("{id} was not recorded: {lanes:?}"));
            assert!(!lane["points"].as_array().unwrap().is_empty(), "{id}");
        }
        rig.undo();
        rig.undo();
        assert_eq!(rig.session().document().manifest(), &before);
    }
}

#[test]
fn aurora_pitch_wheel_bends_while_held_and_springs_back() {
    use crate::devices_editor::volt::wheel::VoltBendPreview;
    use ndms_realtime::GraphStamp;

    for (stored, resting) in [(0.5, "±2 st"), (0.625, "+0.5 st")] {
        let mut rig = Rig::new(AURORA, 720.0);
        rig.set("bend", stored);
        let stamp = rig.session().stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let renderer = ndms_engine::Renderer::prepare(rig.session().document(), 44_100).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
        control.play();
        let mut preview = VoltBendPreview::default();
        assert_eq!(rig.shown("Pitch bend"), resting);
        let wheel = rig.node("Pitch bend").bounds().unwrap();
        let near_top = egui::pos2(
            ((wheel.x0 + wheel.x1) / 2.) as f32,
            (wheel.y0 + (wheel.y1 - wheel.y0) * 0.3) as f32,
        );
        let before = rig.session().document().manifest().clone();
        let mut frame = |rig: &mut Rig, pressed| {
            let events = vec![
                Event::PointerMoved(near_top),
                Event::PointerButton {
                    pos: near_top,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            let (nodes, edits) = rig.frame_then(events, |ctx, session| {
                preview.update(ctx, Some(&mut control), Some(session), true);
            });
            assert!(edits.is_empty(), "the wheel changed the patch: {edits:?}");
            audio.process(&mut [[0.0; 2]; 128]);
            let node = nodes.iter().find(|node| node.label() == Some("Pitch bend"));
            (
                node.unwrap().value().unwrap().to_owned(),
                control.delivered_controller(0, 128).unwrap(),
            )
        };
        let (text, added) = frame(&mut rig, true);
        // Aurora adds MIDI bend to its stored bend, and the wheel reads the sum.
        let heard = 2.0 * (f64::from(added) + (stored - 0.5) * 2.0);
        let shown: f64 = text.strip_suffix(" st").unwrap().parse().unwrap();
        assert!(shown > 0.5 && shown < 1.9, "{text}");
        assert!((shown - heard).abs() < 0.051, "{text} sounds as {heard}");
        assert_eq!(frame(&mut rig, false), (resting.to_owned(), 0.0));
        assert_eq!(rig.session().document().manifest(), &before);
    }
}

#[test]
fn the_cards_paint_no_stock_colour_on_a_light_palette() {
    let stock = [
        ("WELL", theme::WELL),
        ("LINE", theme::LINE),
        ("GRID", theme::GRID),
        ("INK", theme::INK),
        ("MUTED", theme::MUTED),
        ("SUBTLE", theme::SUBTLE),
        ("SELECTED", theme::SELECTED),
        ("AMBER", theme::AMBER),
    ];
    let mut found = BTreeSet::new();
    for kind in [SAMPLER, PHYSICAL, AURORA, VOLT, BASS, GRAIN] {
        let mut rig = Rig::new(kind, 900.0);
        theme::apply_appearance(
            &rig.ctx,
            false,
            theme::Appearance {
                color_mode: theme::ColorMode::Light,
                ..Default::default()
            },
        );
        for clicks in pages(kind) {
            for label in *clicks {
                rig.click(label);
            }
            rig.frame(vec![]);
            let shapes = std::mem::take(&mut rig.paint);
            for clipped in rig.ctx.tessellate(shapes, 1.0) {
                let Primitive::Mesh(mesh) = clipped.primitive else {
                    continue;
                };
                for (name, color) in stock {
                    if mesh.vertices.iter().any(|vertex| vertex.color == color) {
                        found.insert((kind, *clicks, name));
                    }
                }
            }
        }
    }
    assert_eq!(found, BTreeSet::new());
}

#[test]
fn aurora_matrix_values_line_up_with_their_sources() {
    let mut rig = Rig::new(AURORA, 900.0);
    rig.click("Mod");
    let nodes = rig.frame(vec![]).0;
    let bounds = |name: &str| {
        let named = |node: &&Node| node.label().or(node.value()) == Some(name);
        nodes.iter().find(named).unwrap().bounds().unwrap()
    };
    let mut above = f64::MIN;
    for (source, label) in ["Env 1", "Env 2", "LFO 1", "LFO 2"].into_iter().enumerate() {
        let value = rig.index(&format!("mtx{source}_0"));
        let value = ndms_instruments::parameter_name(AURORA, value).unwrap();
        let (label, value) = (bounds(label), bounds(value));
        let apart = (label.y0 + label.y1 - value.y0 - value.y1) / 2.0;
        assert!(apart.abs() < 2.0, "row {source} is {apart} points off");
        assert!(value.y0 >= above, "row {source} covers the row above");
        above = value.y1;
    }
}

#[test]
fn aurora_draws_only_sounding_waves_in_ink() {
    // Whether each plot on the page holds an ink line, from top left to bottom right.
    // AuroraTableView.cs:35-46
    fn inked(rig: &mut Rig) -> Vec<bool> {
        rig.frame(vec![]);
        let shapes: Vec<_> = rig.paint.iter().map(|clipped| &clipped.shape).collect();
        let plots = shapes.iter().filter_map(|shape| match shape {
            egui::Shape::Rect(rect) if rect.fill == theme::WELL => Some(rect.rect),
            _ => None,
        });
        plots
            .filter(|plot| plot.height() > 50.0)
            .map(|plot| {
                shapes.iter().any(|shape| match shape {
                    egui::Shape::Path(path) => {
                        path.stroke.color == egui::epaint::ColorMode::Solid(theme::role("VizInk"))
                            && plot
                                .expand(path.stroke.width)
                                .contains_rect(shape.visual_bounding_rect())
                    }
                    _ => false,
                })
            })
            .collect()
    }
    let mut rig = Rig::new(AURORA, 900.0);
    assert_eq!(inked(&mut rig), [true, false]);
    rig.set("osc2on", 1.0);
    assert_eq!(inked(&mut rig), [true, true]);
    rig.click("LFO");
    assert_eq!(inked(&mut rig), [true, true]);
}

/// The texts on the page, in painting order.
fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_texts(shape, out);
            }
        }
        _ => {}
    }
}

fn texts(rig: &mut Rig) -> Vec<String> {
    rig.frame(vec![]);
    let mut out = Vec::new();
    for clipped in &rig.paint {
        collect_texts(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn volt_names_what_each_page_and_modulator_does() {
    let mut rig = Rig::new(VOLT, 720.0);
    let has = |rig: &mut Rig, expected: &[&str]| {
        let page = texts(rig);
        for text in expected {
            assert!(
                page.iter().any(|on| on == text),
                "missing {text} in {page:?}"
            );
        }
    };
    // Hint, MIX SUM and the wheels: VoltInstrumentCard.cs:341-353, 436-445 and 971-981.
    has(
        &mut rig,
        &["saw · saw · pink", "0.0 dB", "±2 st", "0%", "Mix sum"],
    );
    for id in ["osc1level", "osc2level"] {
        rig.set(id, 0.);
    }
    rig.set("osc2wave", 1.);
    rig.set("noisecolor", 0.);
    has(&mut rig, &["saw · sine · dark", "silent"]);
    rig.click("Filter");
    has(&mut rig, &["LP 12 dB/oct"]);
    rig.click("Filter 2");
    rig.click("24 dB");
    rig.click("Notch");
    has(&mut rig, &["Notch 24 dB/oct"]);
    assert_eq!((rig.value("fil2slope"), rig.value("fil1slope")), (1., 0.));
    rig.click("Env");
    has(&mut rig, &["amp · filter", "→ Level", "→ Cutoff"]);

    // LfoDest: the strongest route, unless the wired filter is stronger still.
    rig.click("LFO");
    let landing = |rig: &mut Rig| {
        let page = texts(rig);
        let named = page
            .iter()
            .filter(|text| *text == "unrouted" || text.starts_with("→ "));
        named.cloned().collect::<Vec<_>>()
    };
    has(&mut rig, &["free · free · vibrato off"]);
    assert_eq!(landing(&mut rig), ["unrouted", "unrouted", "→ Pitch"]);
    rig.set("mtx2_3", 0.4);
    rig.set("fil2lfo", 0.8);
    rig.set("mtx3_5", 0.6);
    rig.set("lfo1sync", 3. / 7.);
    rig.set("vibamt", 0.2);
    assert_eq!(landing(&mut rig), ["→ Reso", "→ Filter 2", "→ Pitch"]);
    has(&mut rig, &["1/4 · free · vibrato on"]);
    assert_eq!(rig.shown("LFO1 Rate"), "1/4");

    rig.click("Mod");
    has(&mut rig, &["2 routes"]);
    let before = rig.values();
    rig.click("Clear all");
    has(&mut rig, &["0 routes"]);
    assert_eq!((rig.value("mtx2_3"), rig.value("mtx3_5")), (0.5, 0.5));
    // The wired amounts are not routes of the matrix.
    assert_eq!(rig.value("fil2lfo"), 0.8);
    rig.undo();
    assert_eq!(rig.values(), before);

    rig.click("Macro");
    has(&mut rig, &["8 slots, 0 assigned", "Macro 1", "unassigned"]);
    rig.set("mac0amt", 0.7);
    rig.set("mac0dest", 4. / 11.);
    has(
        &mut rig,
        &["8 slots, 1 assigned", "Macro 1 · bright", "→ Cutoff"],
    );
}

#[test]
fn a_double_click_returns_a_volt_control_to_its_default() {
    let mut rig = Rig::new(VOLT, 720.0);
    rig.ctx
        .options_mut(|options| options.input_options.max_double_click_delay = 0.02);
    rig.click("Mod");
    for (label, id, default) in [
        ("LFO 1 → Cutoff", "mtx2_2", 0.5),
        ("Volume", "volume", 0.8),
        ("Glide", "glide", 0.),
    ] {
        rig.set(id, 0.9);
        let at = rig.at(label);
        rig.press(at, PointerButton::Primary);
        let commands = rig.press(at, PointerButton::Primary);
        rig.edit(commands);
        assert!((rig.value(id) - default).abs() < 1e-6, "{label}");
        rig.frame(vec![Event::PointerGone]);
        rig.undo();
        assert_eq!(rig.value(id), 0.9, "{label} is one step");
    }
}

#[test]
fn the_wheels_follow_a_controller_and_the_patch() {
    use ndms_engine::LiveMidiEvent;
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_realtime::GraphStamp;

    for kind in [VOLT, AURORA, SAMPLER] {
        let mut rig = Rig::new(kind, 720.0);
        rig.set("bend", 0.75);
        let stamp = rig.session().stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let mut renderer =
            ndms_engine::Renderer::prepare(rig.session().document(), 44_100).unwrap();
        rig.panel.device_meters =
            crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
        assert_eq!(rig.shown("Mod Wheel"), "0%");
        assert_eq!(rig.shown("Pitch bend"), "+1.0 st");
        // Pitch bend from a keyboard is an expression of the voices: VoltSynth.h:189-201.
        let events = [
            MidiEventKind::PitchBend { value: 16_383 },
            MidiEventKind::ControlChange {
                controller: 1,
                value: 127,
            },
        ]
        .map(|kind| {
            LiveMidiEvent::new(MidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            })
        });
        renderer.queue_live_midi(&events).unwrap();
        renderer.process_live_preview(&mut [[0.0; 2]; 128], None);
        assert_eq!(rig.shown("Mod Wheel"), "100%", "kind {kind}");
        assert_eq!(rig.shown("Pitch bend"), "+1.0 st", "kind {kind}");
        assert_eq!(rig.session().stamp(), stamp);
    }
}

#[test]
fn a_held_pitch_wheel_writes_its_lane_and_springs_back_in_it() {
    // PerformWheel.cs writes `bend` as it turns, and its default when it is let go.
    for kind in [VOLT, AURORA, BASS, SAMPLER] {
        let mut rig = Rig::new(kind, 720.0);
        let before = rig.session().document().manifest().clone();
        rig.app
            .dispatch(Action::ToggleTempoRecording, &rig.ctx.clone());
        rig.app.playback.playing = true;
        rig.app.publish_graph_recording(&rig.ctx);
        let wheel = rig.at("Pitch bend");
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let up = wheel - egui::vec2(0., 14.);
        for (beat, events) in [
            (1.0, vec![Event::PointerMoved(wheel), button(wheel, true)]),
            (1.5, vec![Event::PointerMoved(up)]),
            (2.0, vec![Event::PointerMoved(up)]),
            (2.5, vec![button(up, false)]),
        ] {
            rig.app.playback.beat = beat;
            rig.app.publish_graph_recording(&rig.ctx);
            let commands = rig.frame(events).1;
            assert!(commands.is_empty(), "the wheel does not change the patch");
            rig.app.record_parameter_drags(&rig.ctx);
            rig.app.finish_parameter_pointer(&rig.ctx);
        }
        let manifest = rig.session().document().manifest().clone();
        let lanes = manifest["tracks"][0]["automation"].as_array().unwrap();
        let lane = lanes
            .iter()
            .find(|lane| lane["pluginParamId"] == "bend")
            .unwrap_or_else(|| panic!("kind {kind} recorded {lanes:?}"));
        let points: Vec<[f64; 2]> = lane["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| ["beat", "value"].map(|key| point[key].as_f64().unwrap()))
            .collect();
        assert!(points.iter().any(|point| point[1] > 0.55), "{points:?}");
        assert_eq!(points.last().unwrap()[1], 0.5, "{points:?}");
        rig.undo();
        assert_eq!(rig.session().document().manifest(), &before);
    }
}

#[test]
fn bass_and_aurora_say_what_their_pages_hold() {
    let has = |rig: &mut Rig, expected: &[&str]| {
        let page = texts(rig);
        for text in expected {
            assert!(
                page.iter().any(|on| on == text),
                "missing {text} in {page:?}"
            );
        }
    };
    // BassInstrumentCard.cs:551-560 and :427-430.
    let mut rig = Rig::new(BASS, 720.0);
    for (id, value) in [
        ("oscshape", 1.),
        ("subwave", 0.),
        ("suboctave", 1.),
        ("filtype", 0.),
        ("filslope", 1.),
        ("lfowave", 1.),
    ] {
        rig.set(id, value);
    }
    has(&mut rig, &["pulse · sine −2 · LP 24"]);
    rig.click("Mod");
    has(&mut rig, &["amp · flt · lfo s&h", "→ Level", "→ Cutoff"]);
    let heads = ["Amplitude envelope", "Filter envelope"].map(|title| rig.at(title));
    assert_eq!(heads[0].y, heads[1].y, "the envelopes stand side by side");

    // AuroraInstrumentCard.cs:645-660, 1277-1296 and AuroraModulation.cs.
    let mut rig = Rig::new(AURORA, 900.0);
    let page = texts(&mut rig);
    assert_eq!(
        page.iter()
            .filter(|text| text.ends_with("· no modulation"))
            .count(),
        2
    );
    assert!(
        page.iter().any(|text| text.ends_with("· sub sin")),
        "{page:?}"
    );
    rig.set("mtx3_2", 0.2);
    rig.set("mtx1_2", 0.6);
    let page = texts(&mut rig);
    assert_eq!(
        page.iter()
            .filter(|text| text.ends_with("· lfo 2 → pos"))
            .count(),
        2
    );
    rig.click("Env");
    for id in ["fil1env", "fil2env"] {
        rig.set(id, 0.5);
    }
    has(&mut rig, &["amp · free", "→ Amp", "→ Position"]);
    rig.set("mtx1_2", 0.5);
    has(&mut rig, &["unrouted"]);
    rig.set("fil2env", 0.6);
    has(&mut rig, &["→ Cutoff"]);
    rig.click("LFO");
    has(&mut rig, &["unrouted", "→ Position"]);
    rig.set("fil1lfo", 0.8);
    has(&mut rig, &["→ Filter 1", "→ Position"]);
    rig.click("Mod");
    has(&mut rig, &["1 route"]);
    rig.click("Clear all");
    has(&mut rig, &["0 routes"]);
    rig.click("FX");
    for (id, value) in [
        ("fxdriveon", 1.),
        ("fxdrive", 0.5),
        ("fxchoruson", 0.),
        ("fxchorus", 0.5),
        ("fxreverbon", 1.),
        ("fxreverb", 0.),
    ] {
        rig.set(id, value);
    }
    has(&mut rig, &["drive → — → —"]);
}

#[test]
fn scrolling_over_an_aurora_menu_picks_the_next_entry() {
    let mut rig = Rig::new(AURORA, 900.0);
    let turn = |rig: &mut Rig, at, unit, y| {
        rig.frame(vec![Event::PointerMoved(at)]);
        let commands = rig
            .frame(vec![Event::MouseWheel {
                unit,
                delta: egui::vec2(0., y),
                modifiers: Modifiers::NONE,
            }])
            .1;
        rig.edit(commands);
    };
    use egui::MouseWheelUnit::{Line, Point};
    let table = rig.index("table");
    let at = {
        let nodes = rig.frame(vec![]).0;
        let boxes: Vec<_> = nodes
            .iter()
            .filter(|node| node.role() == Role::ComboBox)
            .map(center)
            .collect();
        let over = |rig: &mut Rig, at: &Pos2| {
            rig.frame(vec![Event::PointerMoved(*at)]);
            rig.hovered == Some(table)
        };
        *boxes.iter().find(|at| over(&mut rig, at)).unwrap()
    };
    let stored = rig.value("table");
    assert_eq!(stored, 0.);
    turn(&mut rig, at, Line, -1.);
    assert!((rig.value("table") - 1. / 3.).abs() < 1e-6);
    turn(&mut rig, at, Point, -20.);
    assert!(
        (rig.value("table") - 1. / 3.).abs() < 1e-6,
        "not a notch yet"
    );
    turn(&mut rig, at, Point, -30.);
    assert!((rig.value("table") - 2. / 3.).abs() < 1e-6);
    turn(&mut rig, at, Line, 1.);
    turn(&mut rig, at, Line, 1.);
    turn(&mut rig, at, Line, 1.);
    assert_eq!(rig.value("table"), 0., "it stops at the first entry");
}

#[test]
fn physical_says_what_strikes_and_what_rings() {
    // PhysicalInstrumentCard.cs:442-457.
    let mut rig = Rig::new(PHYSICAL, 720.0);
    for (id, value) in [
        ("malletvol", 0.8),
        ("noisevol", 0.3),
        ("r1type", 0.),
        ("r2type", 1.),
        ("r2on", 0.),
        ("structure", 1.),
        ("r2decay", 0.),
    ] {
        rig.set(id, value);
    }
    let first = ndms_instruments::units::physical::BANK_TYPES[0].to_lowercase();
    let last = ndms_instruments::units::physical::BANK_TYPES
        .last()
        .unwrap()
        .to_lowercase();
    let has = |rig: &mut Rig, expected: String| {
        let page = texts(rig);
        assert!(page.contains(&expected), "missing {expected} in {page:?}");
    };
    has(&mut rig, format!("mallet 80% → noise 30% → {first}"));
    rig.set("malletvol", 0.);
    rig.set("noisevol", 0.);
    has(&mut rig, format!("no exciter → {first}"));
    rig.click("Resonator");
    rig.click("Resonator 2");
    let decay = rig.shown("Res2 Decay");
    has(&mut rig, format!("res 1 only · {last} · decay {decay}"));
    rig.set("r2on", 1.);
    has(&mut rig, format!("1+2 · {last} · decay {decay}"));
    rig.set("structure", 0.);
    has(&mut rig, format!("1→2 · {last} · decay {decay}"));
}

#[test]
fn a_press_beside_an_envelope_moves_its_nearest_breakpoint() {
    // VoltEnv.cs:260-283 takes the nearest one wherever the press lands.
    let mut rig = Rig::new(PHYSICAL, 720.0);
    for (id, value) in [
        ("noisea", 0.6),
        ("noised", 0.6),
        ("noises", 0.5),
        ("noiser", 0.6),
    ] {
        rig.set(id, value);
    }
    rig.frame(vec![]);
    let graph = rig.paint.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Rect(rect) if (rect.rect.height() - 100.).abs() < 0.1 => Some(rect.rect),
        _ => None,
    });
    let before = rig.values();
    let from = graph.unwrap().min + egui::vec2(48., 40.);
    let event = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let to = from - egui::vec2(14., 0.);
    rig.frame(vec![Event::PointerMoved(from), event(from, true)]);
    rig.frame(vec![Event::PointerMoved(to)]);
    let commands = rig.frame(vec![event(to, false)]).1;
    rig.edit(commands);
    let attack = rig.index("noisea");
    let moved: Vec<_> = before
        .iter()
        .zip(rig.values())
        .enumerate()
        .filter(|(_, (before, after))| **before != *after)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(moved, [attack]);
    assert!(rig.value("noisea") < before[attack]);
    rig.undo();
    assert_eq!(rig.values(), before);
}

#[test]
fn grain_names_its_page_and_takes_its_root_from_the_sample() {
    let document = |sampler: serde_json::Value| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Part",
                    "instrument": {"kind": GRAIN, "sampler": sampler}}]
            }))
            .unwrap()
    };
    let root = |rig: &Rig| {
        rig.session().document().manifest()["tracks"][0]["instrument"]["sampler"]["rootNote"]
            .as_i64()
            .unwrap_or(60)
    };
    let has = |rig: &mut Rig, expected: &str| {
        let page = texts(rig);
        assert!(
            page.iter().any(|on| on == expected),
            "missing {expected} in {page:?}"
        );
    };
    for (sample, named) in [("Str_Eb3 soft.wav", 51), ("Pad.wav", 60)] {
        let sampler = json!({"sample": sample, "rootNote": 72});
        let mut rig = Rig::open(document(sampler), GRAIN, 720.0);
        // Hint: GrainInstrumentCard.cs:417-424.
        for (id, value) in [
            ("scanmode", 0.5),
            ("grainshape", 1. / 3.),
            ("grainsize", 0.5),
            ("density", 0.),
            ("filtype", 1.),
            ("filfreq", 0.),
        ] {
            rig.set(id, value);
        }
        has(&mut rig, "freeze · gauss · 40 ms · 1.0×");
        rig.click("Filter");
        has(&mut rig, "freeze · BP · 60 Hz");
        rig.click("Pitch");
        assert_eq!(root(&rig), 72);
        // The stepper and the wheel move it a semitone, and a double-click reads the name:
        // GrainInstrumentCard.cs:285-318.
        rig.click("−");
        assert_eq!(root(&rig), 71);
        rig.click("+");
        rig.click("+");
        assert_eq!(root(&rig), 73);
        rig.undo();
        assert_eq!(root(&rig), 72);
        let key = rig.at(&crate::editor::note_name(72));
        rig.frame(vec![Event::PointerMoved(key)]);
        let commands = rig
            .frame(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0., 1.),
                modifiers: Modifiers::NONE,
            }])
            .1;
        rig.edit(commands);
        assert_eq!(root(&rig), 73);
        rig.ctx
            .options_mut(|options| options.input_options.max_double_click_delay = 0.02);
        let key = rig.at(&crate::editor::note_name(73));
        assert!(rig.press(key, PointerButton::Primary).is_empty());
        let commands = rig.press(key, PointerButton::Primary);
        rig.edit(commands);
        assert_eq!(root(&rig), named, "{sample}");
    }
}

#[test]
fn a_control_stands_where_its_lane_is_until_a_hand_takes_it() {
    // FollowInstrument in DeviceChainView.cs:340-346.
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["formatVersion"] = json!(39);
    manifest["tracks"] = json!([{
        "type": 1, "name": "Part", "instrument": {"kind": VOLT},
        "automation": [{
            "target": 3, "deviceIndex": -1, "pluginParamId": "osc2semi",
            "points": [{"beat": 0, "value": 0.0}, {"beat": 4, "value": 1.0}]
        }]
    }]);
    let mut rig = Rig::open(document.with_manifest(manifest).unwrap(), VOLT, 720.0);
    let at = |rig: &mut Rig, beat| {
        rig.panel.playhead = beat;
        rig.shown("Osc2 Semi")
    };
    assert_eq!(
        [0., 2., 4.].map(|beat| at(&mut rig, beat)),
        ["−12", "0", "+12"]
    );

    // Nothing moves under a pointer that is down on the card.
    let rest = rig.at("Mix sum");
    let button = |pressed| Event::PointerButton {
        pos: rest,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    rig.frame(vec![Event::PointerMoved(rest), button(true)]);
    assert_eq!(at(&mut rig, 0.), "+12");
    rig.frame(vec![button(false)]);
    assert_eq!(at(&mut rig, 0.), "−12");

    rig.enter("Osc2 Semi", "3");
    assert_eq!([0., 4.].map(|beat| at(&mut rig, beat)), ["+3", "+3"]);
}

/// The hover texts of SamplerInstrumentCard.cs, SamplerSlicePanel.cs,
/// PhysicalInstrumentCard.cs, BassInstrumentCard.cs and GrainInstrumentCard.cs.
#[test]
fn a_control_tells_on_hover_what_it_does() {
    for (kind, filter, caption, tip) in [
        (
            SAMPLER,
            false,
            "Playback",
            "Repitch changes speed with pitch",
        ),
        (
            SAMPLER,
            false,
            "Trim silence",
            "where the sound begins and fades out",
        ),
        (SAMPLER, false, "Random start", "Randomize playback start"),
        (SAMPLER, false, "Choke", "a new note cuts the ringing ones"),
        (SAMPLER, false, "Sustain pedal", "(CC64) is down"),
        (
            SAMPLER,
            true,
            "Drive",
            "Pre-filter saturation drive (0–24 dB)",
        ),
        (SAMPLER, true, "Env → Cutoff", "the depth is Env"),
        (
            PHYSICAL,
            false,
            "Note off",
            "How hard a released key damps the body",
        ),
        (BASS, false, "Legato", "without a new attack"),
        (GRAIN, false, "Freeze", "Freeze holds Position"),
    ] {
        // Wide enough for the 760 px Sampler card in the horizontal device row.
        let mut rig = Rig::new(kind, 1040.0);
        rig.ctx.style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        if filter {
            rig.click("Filter");
        }
        let told = |rig: &mut Rig| texts(rig).iter().any(|text| text.contains(tip));
        assert!(!told(&mut rig), "{caption}");
        let at = rig.paint.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text == caption => {
                Some(text.pos + text.galley.size() / 2.)
            }
            _ => None,
        });
        let at = at.unwrap_or_else(|| panic!("missing {caption}"));
        // egui suppresses tooltips for 0.1 s after the clicks that opened the card and tab.
        for _ in 0..10 {
            rig.frame(vec![]);
        }
        rig.frame(vec![Event::PointerMoved(at)]);
        assert!(told(&mut rig), "{caption}");
    }
}
