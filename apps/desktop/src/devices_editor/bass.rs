// SPDX-License-Identifier: AGPL-3.0-only
// The Signal, Mod and Global controls follow BassInstrumentCard.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::Ui;
use ndms_session::Command;

use super::{
    Card, Chain, envelope,
    fields::{
        BIPOLAR, Fields, PERCENT, Unit, Wave, dimmed,
        parts::{mix, step},
        row, tabs_with,
    },
    filter_graph,
    parameters::Parameter,
    volt::{Live, wheel},
};
use crate::theme;

pub(super) const KIND: i32 = 7;

const WHEELS: f32 = 134.0;
const RAIL: f32 = 170.0;
const THIRD: f64 = 1.0 / 3.0;
// The oscillator morphs through these corners; its buttons jump to them.
const OSC_WAVES: [(f64, Wave); 4] = [
    (0.0, Wave::Sine),
    (THIRD, Wave::Triangle),
    (2.0 * THIRD, Wave::Saw),
    (1.0, Wave::Square),
];
const SUB_WAVES: [(f64, Wave); 3] = [
    (0.0, Wave::Sine),
    (0.5, Wave::Square),
    (1.0, Wave::Triangle),
];

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
) {
    let Some(mut fields) = Fields::new(card, chain, params, commands) else {
        return;
    };
    // The voice scope follows incoming MIDI, so the wheels move with the controller.
    let [pitch, amount] = match live.scope.get(4..6) {
        Some(&[pitch, amount]) => {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
            [pitch, amount].map(f64::from)
        }
        _ => [fields.value("bend"), fields.value("modwheel")],
    };
    let generation = chain.session.stamp().generation;
    ui.push_id(("bass", card.id, generation), |ui| {
        let width = ui.available_width().min(700.0);
        let wheels = |ui: &mut Ui, fields: &mut Fields<'_>| {
            let pitch = wheel::Pitch::Stored(pitch);
            fields.wheels(
                ui,
                live.pitch_wheel,
                pitch,
                amount,
                "Mod wheel · LFO to cutoff",
            );
        };
        if width >= 600.0 {
            let gap = ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(WHEELS);
                    wheels(ui, &mut fields);
                });
                ui.vertical(|ui| {
                    ui.set_width(width - WHEELS - RAIL - 2.0 * gap);
                    sound(ui, &mut fields, &live);
                });
                ui.vertical(|ui| {
                    ui.set_width(RAIL);
                    global(ui, &mut fields);
                });
            });
        } else {
            wheels(ui, &mut fields);
            sound(ui, &mut fields, &live);
            ui.separator();
            global(ui, &mut fields);
        }
    });
}

fn sound(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>) {
    let tab = tabs_with(ui, &["Signal", "Mod"], |ui, tab| {
        ui.label(theme::secondary(summary(fields, tab)));
    });
    if tab == 0 {
        signal(ui, fields, live.spectrum);
    } else {
        modulation(ui, fields, live.scope);
    }
}

/// What the open tab holds, in a few words.
fn summary(fields: &Fields<'_>, tab: usize) -> String {
    let named = |id: &str, names: &[&'static str]| names[step(fields.value(id), names.len())];
    if tab == 1 {
        let wave = named("lfowave", &["sin", "tri", "saw", "sqr", "s&h"]);
        return format!("amp · flt · lfo {wave}");
    }
    format!(
        "{} · {} {} · {} {}",
        named("oscshape", &["sine", "tri", "saw", "pulse"]),
        named("subwave", &["sine", "square", "tri"]),
        named("suboctave", &["−1", "−2"]),
        named("filtype", &["LP", "HP", "BP", "Notch"]),
        named("filslope", &["12", "24"]),
    )
}

fn signal(ui: &mut Ui, fields: &mut Fields<'_>, spectrum: Option<(f64, &[f32])>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Osc", 12.0));
        let shape = (fields.value("oscshape") * 3.0).round() as usize;
        fields.waves(ui, "oscshape", "Osc", &OSC_WAVES, shape);
    });
    row(ui, |ui| {
        fields.number(ui, "oscshape", "Shape", PERCENT);
        fields.number(ui, "oscpw", "PW", Unit::Range(5.0, 95.0, "%", 0));
        fields.number(ui, "oscoctave", "Octave", Unit::Range(-2.0, 2.0, "oct", 0));
        fields.number(ui, "oscsemi", "Semi", Unit::Range(-12.0, 12.0, "st", 0));
        fields.number(ui, "osclevel", "Level", PERCENT);
    });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Sub", 12.0));
        let shape = (fields.value("subwave") * 2.0).round() as usize;
        fields.waves(ui, "subwave", "Sub", &SUB_WAVES, shape);
        ui.label(theme::secondary("Oct"));
        fields.chips(ui, "suboctave", "Sub octave", &["−1", "−2"]);
    });
    row(ui, |ui| {
        fields.number(ui, "sublevel", "Level", PERCENT);
        mix(ui, &["osclevel", "sublevel"].map(|id| fields.value(id)));
    });
    ui.separator();
    filter_graph::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        spectrum,
    );
    ui.horizontal_wrapped(|ui| {
        fields.chips(ui, "filtype", "", &["LP", "HP", "BP", "Notch"]);
        fields.chips(ui, "filslope", "", &["12 dB", "24 dB"]);
    });
    row(ui, |ui| {
        fields.number(ui, "filfreq", "Cutoff", Unit::Hertz(30.0, 18_000.0));
        fields.number(ui, "filreso", "Reso", PERCENT);
        fields.number(ui, "fildrive", "Drive", PERCENT);
        fields.number(ui, "filenv", "Env", BIPOLAR);
        fields.number(ui, "filkey", "Key", PERCENT);
    });
}

fn modulation(ui: &mut Ui, fields: &mut Fields<'_>, scope: &[f32]) {
    envelope::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        scope,
    );
    for (title, prefix) in [("Amp", ""), ("Filter", "f")] {
        row(ui, |ui| {
            ui.label(theme::strong(title, 12.0));
            for (id, caption, unit) in [
                ("attack", "A", Unit::Seconds(0.001, 2.0)),
                ("decay", "D", Unit::Seconds(0.002, 4.0)),
                ("sustain", "S", PERCENT),
                ("release", "R", Unit::Seconds(0.002, 5.0)),
                ("dcurve", "D curve", BIPOLAR),
                ("rcurve", "R curve", BIPOLAR),
            ] {
                fields.number(ui, &format!("{prefix}{id}"), caption, unit);
            }
        });
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("LFO", 12.0));
        fields.chips(ui, "lfowave", "LFO", &["Sin", "Tri", "Saw", "Sqr", "S&H"]);
        ui.label(theme::secondary(if fields.value("modwheel") > 0.001 {
            "→ cutoff · pitch · wheel"
        } else {
            "→ cutoff · pitch"
        }));
    });
    row(ui, |ui| {
        fields.number(ui, "lforate", "Rate", Unit::Hertz(0.05, 30.0));
        fields.number(ui, "fillfo", "→ Filter", BIPOLAR);
        fields.number(ui, "lfopitch", "→ Pitch", Unit::Range(-12.0, 12.0, "st", 1));
        fields.number(ui, "velamp", "Vel → Amp", PERCENT);
        fields.number(ui, "velfilter", "Vel → Fil", PERCENT);
    });
}

fn global(ui: &mut Ui, fields: &mut Fields<'_>) {
    let poly = !fields.on("mono");
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Global", 12.0));
        fields.chips(ui, "mono", "", &["Poly", "Mono"]);
    });
    row(ui, |ui| {
        // Poly starts every note on its own pitch, so glide and legato wait for Mono.
        dimmed(ui, poly, |ui| {
            fields.number(ui, "glide", "Glide", Unit::Glide(0.005, 0.6));
        });
        fields.number(ui, "unison", "Unison", Unit::Amount);
        fields.number(ui, "drive", "Drive", PERCENT);
    });
    row(ui, |ui| {
        fields.number(ui, "bendrange", "Bend", Unit::Steps(1.0, 12.0, "st"));
        dimmed(ui, poly, |ui| fields.toggle(ui, "legato", "Legato"));
    });
    row(ui, |ui| {
        fields.number(ui, "volume", "Volume", PERCENT);
        fields.number(ui, "outpan", "Pan", Unit::Pan);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_editor::{DeviceEditor, tests::text_position};
    use eframe::egui;
    use eframe::egui::{Event, Pos2, RawInput};
    use ndms_engine::{LiveMidiEvent, Renderer};
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use serde_json::json;

    #[test]
    fn saved_bass_card_shows_live_wheels_and_edits_range_and_modulation() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "tracks": [{"type":1,"instrument":{"kind":7}}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let stamp = session.stamp();
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let device_meters = crate::playback::DeviceMeters::observe(
            &mut renderer,
            ndms_realtime::GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        )
        .unwrap();
        let mut editor = DeviceEditor {
            device_meters,
            ..Default::default()
        };
        let ctx = crate::devices_editor::tests::test_context();
        let mut frame = |session: &ProjectSession, events| {
            let track = session.track_id(0);
            editor.refresh(session, track);
            let mut commands = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(248.0, 1140.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    commands.clear();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let right = ui.max_rect().right();
                        editor.show(ui, session, track, &mut commands);
                        assert!(ui.min_rect().right() <= right + 1.0);
                    });
                },
            );
            (output.shapes, commands)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]
        };
        let (closed, _) = frame(&session, vec![]);
        frame(&session, click(text_position(&closed, "Bass")));
        let (idle, _) = frame(&session, vec![]);
        text_position(&idle, "±2 st");
        text_position(&idle, "0%");
        let events = [
            MidiEventKind::PitchBend { value: 12288 },
            MidiEventKind::ControlChange {
                controller: 1,
                value: 64,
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
        let (live, edits) = frame(&session, vec![]);
        assert!(edits.is_empty());
        text_position(&live, "+1.0 st");
        text_position(&live, "50%");
        let (_, edits) = frame(&session, click(text_position(&live, "±12")));
        assert!(matches!(
            edits.as_slice(),
            [Command::SetDeviceParameter {
                index: 35,
                value: 1.0,
                ..
            }]
        ));
        session.apply_manual(stamp, &edits).unwrap();
        let (updated, _) = frame(&session, vec![]);
        text_position(&updated, "±12 st");
        let start = text_position(&updated, "0%");
        let end = start + egui::vec2(24.0, -12.0);
        frame(
            &session,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&session, vec![Event::PointerMoved(end)]);
        let (_, edits) = frame(&session, vec![button(end, false)]);
        assert!(
            matches!(edits.as_slice(), [Command::SetDeviceParameter {index:36, value, ..}] if *value > 0.0 && *value <= 1.0)
        );
    }
}
