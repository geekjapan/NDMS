// SPDX-License-Identifier: AGPL-3.0-only
// What the card shows of a patch and of the playing synth (TwinInstrumentCard.cs, TwinViews.cs).

use super::*;
use eframe::egui::accesskit::Node;

fn texts(shapes: &[ClippedShape]) -> Vec<String> {
    fn collect(shape: &Shape, found: &mut Vec<String>) {
        match shape {
            Shape::Text(text) => found.push(text.galley.text().to_owned()),
            Shape::Vec(group) => group.iter().for_each(|shape| collect(shape, found)),
            _ => {}
        }
    }
    let mut found = vec![];
    shapes
        .iter()
        .for_each(|shape| collect(&shape.shape, &mut found));
    found
}

/// The whole device: the card, and the envelope and filter graphs under it.
struct Device {
    session: ProjectSession,
    ctx: Context,
    scope: Vec<f32>,
    time: f64,
}

impl Device {
    fn new() -> Self {
        let ctx = editor_tests::test_context();
        ctx.enable_accesskit();
        Self {
            session: project(),
            ctx,
            scope: vec![],
            time: 0.,
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> (Vec<Node>, Vec<ClippedShape>, Vec<Command>) {
        self.time += 0.3;
        let live = Live {
            scope: &self.scope,
            ..Live::default()
        };
        let (output, commands) = full_frame(
            &self.ctx,
            &self.session,
            620.,
            self.time,
            events,
            live,
            |ui, card, chain, params, commands| {
                super::super::super::envelope::show(ui, card, chain, params, commands, &[]);
                super::super::super::filter_graph::show(ui, card, chain, params, commands, None);
            },
        );
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let nodes = nodes.into_iter().map(|(_, node)| node).collect();
        (nodes, output.shapes, commands)
    }

    fn at(&mut self, text: &str) -> Pos2 {
        editor_tests::text_position(&self.draw(vec![]).1, text)
    }

    fn press(&mut self, text: &str) -> Vec<Command> {
        let at = self.at(text);
        self.draw(click(at)).2
    }

    fn set(&mut self, values: &[(&str, f64)]) {
        let track = self.session.track_id(0).unwrap();
        let device = self.session.device_id(track, DeviceKind::Instrument, 0);
        let commands: Vec<_> = values
            .iter()
            .map(|(id, value)| Command::SetDeviceParameter {
                device: device.unwrap(),
                index: ndms_instruments::twin_authoring::twin_parameter_index(id).unwrap(),
                value: *value,
            })
            .collect();
        self.session.apply(self.session.stamp(), &commands).unwrap();
    }

    fn labels(&mut self) -> Vec<String> {
        let label = |node: &Node| node.label().or(node.value()).map(str::to_owned);
        self.draw(vec![]).0.iter().filter_map(label).collect()
    }

    fn shows(&mut self, text: &str) -> bool {
        self.labels().iter().any(|label| label.contains(text))
    }
}

#[test]
fn a_field_tells_both_sides_and_what_sounds_between_them() {
    let mut device = Device::new();
    device.set(&[
        ("lo.a.ldcut", 0.5),
        ("lo.b.ldcut", 0.8),
        ("lo.morph", 0.5),
        ("lo.a.o1pw", 0.5),
        ("lo.b.o1pw", 0.5),
    ]);
    device.press("Filter");
    let at = device.at("632 Hz");
    // The other side and the sounding value sit at 80 % and 65 % of the field.
    let marks = |shapes: &[ClippedShape]| {
        shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke } if stroke.width == 2. => {
                    Some((points[0].x, stroke.color))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let shapes = device.draw(vec![]).1;
    let marks = marks(&shapes);
    assert_eq!(marks.len(), 2, "{marks:?}");
    assert_eq!(marks[0].1, theme::color(theme::MUTED));
    assert_eq!(marks[1].1, theme::color(theme::AMBER));
    assert!(marks[1].0 < marks[0].0);
    device.draw(vec![Event::PointerMoved(at)]);
    for _ in 0..4 {
        device.draw(vec![]);
    }
    // 20 · 1000^0.65 is 1.8 kHz.
    let texts = texts(&device.draw(vec![]).1);
    assert!(
        texts
            .iter()
            .any(|text| text == "A 632 Hz · B 5.0 kHz · now 1.8 kHz"),
        "{texts:?}"
    );
}

#[test]
fn the_strip_follows_the_edited_part_and_its_own_voices() {
    let mut device = Device::new();
    assert!(device.shows("Morph as it sounds, not playing"));
    device.set(&[("mode", 0.5), ("voices", 1.), ("share", 0.)]);
    // Lower at 25 % on voices 0 and 1, Upper at 75 % on the next ten.
    device.scope = vec![-1.; 32];
    device.scope[6] = 0.25;
    device.scope[7] = 0.75;
    device.scope[8] = 0.25;
    device.scope[10] = 0.7;
    device.scope[11] = 0.8;
    assert!(device.shows("Morph as it sounds, 25%, voices 1"));
    device.press("Upper");
    assert!(device.shows("Morph as it sounds, 75%, voices 2"));
    device.set(&[("mode", 0.)]);
    assert!(device.shows("Morph as it sounds, 25%, voices 3"));
}

#[test]
fn the_graphs_turn_to_the_side_the_card_edits() {
    let mut device = Device::new();
    device.set(&[("mode", 0.5)]);
    let targets = |device: &mut Device| {
        device
            .labels()
            .into_iter()
            .filter(|label| ["Lower A", "Lower B", "Upper A", "Upper B"].contains(&&**label))
            .collect::<Vec<_>>()
    };
    let before = targets(&mut device);
    device.press("Upper");
    device.press("B");
    let shapes = device.draw(vec![]).1;
    // The envelope's own menu names the target.
    let texts = texts(&shapes);
    assert_eq!(texts.iter().filter(|text| *text == "Upper B").count(), 2);
    assert_eq!(targets(&mut device).len(), before.len());
}

#[test]
fn a_sideways_drag_on_the_cycle_sets_its_wave_once() {
    let mut device = Device::new();
    device.press("Osc");
    let rect = device
        .draw(vec![])
        .0
        .iter()
        .find(|node| node.label() == Some("Oscillator 1 wave"))
        .and_then(Node::bounds)
        .unwrap();
    let at = |x: f64| {
        egui::pos2(
            (rect.x0 + (rect.x1 - rect.x0) * x) as f32,
            (rect.y0 + rect.y1) as f32 / 2.,
        )
    };
    let down = vec![Event::PointerMoved(at(0.2)), pointer(at(0.2), true)];
    assert!(device.draw(down).2.is_empty());
    assert!(device.draw(vec![Event::PointerMoved(at(0.6))]).2.is_empty());
    let released = vec![Event::PointerMoved(at(0.75)), pointer(at(0.75), false)];
    let commands = device.draw(released).2;
    let wave = ndms_instruments::twin_authoring::twin_parameter_index("lo.a.o1wave").unwrap();
    let [Command::SetDeviceParameter { index, value, .. }] = commands[..] else {
        panic!("{commands:?}");
    };
    assert_eq!(index, wave);
    assert!((value - 0.75).abs() < 0.01);
}

#[test]
fn hints_name_what_is_missing_before_a_control_does_anything() {
    let mut device = Device::new();
    device.press("Seq");
    assert!(device.shows("Turn the sequencer on"));
    device.set(&[("seq.on", 1.)]);
    assert!(device.shows("The pattern is empty"));
    device.set(&[("seq.kind", 1.)]);
    assert!(device.shows("Hold a chord"));
    device.press("Voice");
    assert!(device.shows("Detune works in Unison"));
    device.set(&[("lo.voicemode", 1.)]);
    assert!(!device.shows("Detune works in Unison"));
    device.press("FX");
    assert!(device.shows("Off bypasses all three"));
    let ink = |device: &mut Device, text: &str| {
        let shapes = device.draw(vec![]).1;
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(shape) if shape.galley.text() == text => {
                    let color = shape.galley.job.sections[0].format.color;
                    let color = if color == egui::Color32::PLACEHOLDER {
                        shape.fallback_color
                    } else {
                        color
                    };
                    Some(color.a())
                }
                _ => None,
            })
            .unwrap()
    };
    device.set(&[("lo.a.dlyon", 0.), ("lo.a.revon", 1.)]);
    assert!(ink(&mut device, "Feedback") < ink(&mut device, "Damping"));
}

#[test]
fn a_route_off_the_grid_takes_a_row_without_routes() {
    let mut rows = vec![1, 2, 6, 7, 13, 10];
    // Row 6 was picked by hand and stays; 10, 13 and 7 have no route.
    fit_axis(
        &mut rows,
        [1, 2, 20].into_iter(),
        DEFAULT_SOURCES,
        6,
        TWIN_ROUTE_SOURCES.len(),
        Some(10),
    );
    assert_eq!(rows, [1, 2, 6, 7, 20, 10]);
    bring(&mut rows, 21, [1, 2, 20].into_iter(), Some(10));
    assert_eq!(rows, [1, 2, 6, 21, 20, 10]);
    assert_eq!(axis_section(TWIN_ROUTE_DESTINATIONS, 28), "Ladder");
    assert_eq!(axis_section(TWIN_ROUTE_DESTINATIONS, 1), "");
    assert_eq!(axis_section(TWIN_ROUTE_SOURCES, 19), "Macro");
}

#[test]
fn the_lfo_graph_shows_where_the_playing_voice_is() {
    let mut device = Device::new();
    let mut manifest = device.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0., "lengthBeats": 64., "active": true,
        "notes": [{"pitch": 60, "start": 0., "length": 60., "velocity": 0.8}]
    }]);
    device.session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    // 0.02 · 2000^v = 1 Hz, started by the key.
    let hertz = 50_f64.ln() / 2000_f64.ln();
    device.set(&[("lo.a.lfo1rate", hertz), ("lo.a.lfo1retrig", 1.)]);
    device.press("LFO");
    let mut renderer = ndms_engine::Renderer::prepare(device.session.document(), 48000).unwrap();
    let reader = renderer.observe_instruments().unwrap().unwrap();
    let mut phase = |blocks: usize| {
        for _ in 0..blocks {
            renderer.process(&mut [[0.; 2]; 480]);
        }
        device.time += 0.3;
        let live = Live {
            lfos: lfos(|part, lfo| reader.lfo_playback(0, part, lfo)),
            ..Live::default()
        };
        let ignore = |_: &mut Ui, _: Card<'_>, _: Chain<'_>, _: &[Parameter], _: &mut Vec<_>| {};
        let (ctx, session) = (&device.ctx, &device.session);
        let (output, _) = full_frame(ctx, session, 620., device.time, vec![], live, ignore);
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        nodes.iter().find_map(|(_, node)| {
            let at = node.label()?.strip_prefix("LFO 1, at ")?;
            at.strip_suffix('%')?.parse::<f64>().ok()
        })
    };
    assert_eq!(phase(0), None);
    // A tenth of a second a step: a tenth of the cycle.
    let steps: Vec<_> = (0..4).map(|_| phase(10).unwrap()).collect();
    for pair in steps.windows(2) {
        assert!((pair[1] - pair[0] - 10.).abs() <= 1., "{steps:?}");
    }
}
