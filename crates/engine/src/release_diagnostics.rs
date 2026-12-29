// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! Production note delivery checks against device-free terminal sinks.

mod articulation;

use ndms_instruments::diagnostics::{self, Delivery};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::{LiveMidiEvent, Renderer, StreamingPolicy, TrackSource, hosted, rack::TrackInstrument};

const RATE: u32 = 48_000;
const SPB: f64 = 24_000.0;

fn input(track: Value) -> Option<ProjectDocument> {
    let empty = ProjectDocument::new();
    let mut project = empty.manifest().clone();
    project["tracks"] = json!([track]);
    empty.with_manifest(project).ok()
}

fn timed_document() -> Option<ProjectDocument> {
    input(json!({
        "type":1,"instrument":{"kind":0}, "midiClips":[{
            "lengthBeats":1.0,
            "notes":[{"start":0.0,"length":10.0/SPB,"pitch":60,"velocity":1.0},
                     {"start":10.0/SPB,"length":54.0/SPB,"pitch":62,"velocity":1.0}],
            "events":[
                {"beat":20.0/SPB,"channel":16,"controller":1,"value":64},
                {"beat":63.0/SPB,"channel":16,"controller":7,"value":99}
            ]
        }]
    }))
}

fn event(frame_offset: u32, channel: u8, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel,
        kind,
    }
}

fn note_on(note_id: u64, pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOn {
        note_id,
        pitch,
        velocity: 1.0,
    }
}

fn note_off(note_id: u64, pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOff {
        note_id,
        pitch,
        velocity: 0,
    }
}

fn live_note() -> [LiveMidiEvent; 1] {
    [LiveMidiEvent::new(event(0, 0, note_on(u64::MAX, 67)))]
}

/// Checks both instrument drivers using the same arrangement and block-local live input.
pub fn timed_events() -> bool {
    let Some(document) = timed_document() else {
        return false;
    };
    check_hosted_timing(&document)
        && check_segmented_timing(&document)
        && hosted::diagnostics::trailing_release(&[
            event(0, 0, note_on(1, 60)),
            event(64, 0, note_off(1, 60)),
        ])
}

fn check_hosted_timing(document: &ProjectDocument) -> bool {
    let Ok((hosted, trace)) = hosted::diagnostics::instrument(RATE) else {
        return false;
    };
    let Ok(mut renderer) = Renderer::prepare_hosted(
        document,
        RATE,
        hosted,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    ) else {
        return false;
    };
    if renderer.queue_live_midi(&live_note()).is_err() {
        return false;
    }
    let mut block = [[0.0; 2]; 64];
    renderer.process(&mut block);
    let expected = [
        (0, [0x90, 60, 127]),
        (0, [0x90, 67, 127]),
        (10, [0x80, 60, 0]),
        (10, [0x90, 62, 127]),
        (20, [0xbf, 1, 64]),
        (63, [0xbf, 7, 99]),
    ];
    let Some(blocks) = trace.blocks() else {
        return false;
    };
    if !matches!(blocks.as_slice(), [first] if first.iter().all(|event| event.is_valid())
        && first.iter().map(|event| (event.frame_offset, event.data)).eq(expected))
    {
        return false;
    }
    renderer.process(&mut block);
    trace.blocks().is_some_and(|blocks| {
        matches!(blocks.as_slice(), [_, second] if second.len() == 1
            && second[0].frame_offset == 0 && second[0].data == [0x80, 62, 0])
    })
}

fn check_segmented_timing(document: &ProjectDocument) -> bool {
    let Some((mut renderer, trace)) = segmented_renderer(document) else {
        return false;
    };
    if renderer.queue_live_midi(&live_note()).is_err() {
        return false;
    }
    renderer.process(&mut [[0.0; 2]; 64]);
    let Some(records) = trace.results() else {
        return false;
    };
    let [
        Delivery::Event(a),
        Delivery::Event(live),
        Delivery::Render(10),
        Delivery::Event(b),
        Delivery::Event(c),
        Delivery::Render(10),
        Delivery::Event(cc),
        Delivery::Render(43),
        Delivery::Event(last),
        Delivery::Render(1),
    ] = records.as_slice()
    else {
        return false;
    };
    if [a, live, b, c, cc, last]
        .iter()
        .any(|event| event.frame_offset != 0)
        || [
            a.channel,
            live.channel,
            b.channel,
            c.channel,
            cc.channel,
            last.channel,
        ] != [0, 0, 0, 0, 15, 15]
        || !matches!(a.kind, MidiEventKind::NoteOn { pitch: 60, .. })
        || !matches!(live.kind, MidiEventKind::NoteOn { pitch: 67, .. })
        || !matches!(b.kind, MidiEventKind::NoteOff { pitch: 60, .. })
        || !matches!(c.kind, MidiEventKind::NoteOn { pitch: 62, .. })
        || cc.kind
            != (MidiEventKind::ControlChange {
                controller: 1,
                value: 64,
            })
        || last.kind
            != (MidiEventKind::ControlChange {
                controller: 7,
                value: 99,
            })
    {
        return false;
    }
    renderer.process(&mut [[0.0; 2]; 1]);
    trace.results().is_some_and(|all| {
        matches!(all.get(records.len()..), Some([Delivery::Event(off), Delivery::Render(1)])
            if off.frame_offset == 0 && off.channel == 0 && matches!(off.kind, MidiEventKind::NoteOff { pitch: 62, .. }))
    })
}

fn segmented_renderer(document: &ProjectDocument) -> Option<(Renderer, diagnostics::Trace)> {
    let mut renderer = Renderer::prepare(document, RATE).ok()?;
    let (leaf, trace) = diagnostics::instrument();
    let TrackSource::Instrument(instrument) = renderer.tracks.first_mut()? else {
        return None;
    };
    instrument.instrument = TrackInstrument::Leaf(leaf);
    Some((renderer, trace))
}

/// Verify articulation action order, shared-key releases and beat-wrap release delivery.
pub fn articulation_delivery() -> bool {
    let Some(document) = input(json!({
        "type":1,"instrument":{"kind":0},
        "articulationMap":{
            "format":"nota-articulation-map","version":1,"articulations":[
                {"id":1,"actions":[
                    {"kind":"keyswitch","channel":2,"data1":24,"data2":1},
                    {"kind":"controlChange","channel":5,"data1":58,"data2":81},
                    {"kind":"programChange","channel":1,"data1":12}
                ]},
                {"id":2,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","channel":2,"data1":30,"data2":127}
                ]}
            ]
        },
        "midiClips":[{"lengthBeats":1.0,"notes":[
            {"start":0.0,"length":9.0/SPB,"pitch":60,"velocity":1.0,"articulation":1},
            {"start":12.0/SPB,"length":78.0/SPB,"pitch":61,"velocity":1.0,"articulation":2}
        ]},{"lengthBeats":1.0,"notes":[
            {"start":20.0/SPB,"length":15.0/SPB,"pitch":62,"velocity":1.0,"articulation":2}
        ]}]
    })) else {
        return false;
    };
    let Some(blocks) = articulation_blocks(&document) else {
        return false;
    };
    let Some((mut built_in, trace)) = segmented_renderer(&document) else {
        return false;
    };
    built_in.process(&mut [[0.0; 2]; 64]);
    let Some(events) = trace.results() else {
        return false;
    };
    if events.iter().any(|event| {
        matches!(
            event,
            Delivery::Event(MidiEvent {
                kind: MidiEventKind::NoteOn { pitch: 24 | 30, .. }
                    | MidiEventKind::NoteOff { pitch: 24 | 30, .. },
                ..
            })
        )
    }) || !events.iter().any(|event| {
        matches!(
            event,
            Delivery::Event(MidiEvent {
                kind: MidiEventKind::NoteOn { pitch: 60, .. },
                ..
            })
        )
    }) {
        return false;
    }
    let [first, second] = blocks.as_slice() else {
        return false;
    };
    let prefix = [
        [0x91, 24, 1],
        [0xb4, 58, 81],
        [0xc0, 12, 0],
        [0x90, 60, 127],
    ];
    if !first.iter().take(4).map(|event| event.data).eq(prefix)
        || !first
            .iter()
            .filter(|event| event.data[1] == 30)
            .map(|event| (event.frame_offset, event.data))
            .eq([(12, [0x91, 30, 127]), (20, [0x91, 30, 127])])
        || !second
            .iter()
            .filter(|event| event.data[1] == 30)
            .map(|event| (event.frame_offset, event.data))
            .eq([(26, [0x81, 30, 0])])
    {
        return false;
    }
    let mut manifest = document.manifest().clone();
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(0.0);
    manifest["transport"]["loopEnd"] = json!(64.0 / SPB);
    let Ok(looped) = document.with_manifest(manifest) else {
        return false;
    };
    let Some(looped) = articulation_blocks(&looped) else {
        return false;
    };
    let Some(second) = looped.get(1) else {
        return false;
    };
    let release = second
        .iter()
        .position(|event| event.frame_offset == 0 && event.data == [0x81, 30, 0]);
    let press = second
        .iter()
        .position(|event| event.frame_offset == 0 && event.data == [0x91, 24, 1]);
    matches!((release, press), (Some(release), Some(press)) if release < press)
}

fn articulation_blocks(document: &ProjectDocument) -> Option<Vec<Vec<ndms_plugins::MidiEvent>>> {
    let (hosted, trace) = hosted::diagnostics::instrument(RATE).ok()?;
    let mut renderer = Renderer::prepare_hosted(
        document,
        RATE,
        hosted,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .ok()?;
    for _ in 0..2 {
        renderer.process(&mut [[0.0; 2]; 64]);
    }
    trace.blocks()
}

#[cfg(test)]
mod tests {
    #[test]
    fn tracks_deliver_the_same_timed_events_with_two_rendering_strategies() {
        assert!(super::timed_events());
    }

    #[test]
    fn hosted_keyswitches_keep_wire_order_and_release_at_overlap_and_seam_boundaries() {
        assert!(super::articulation_delivery());
    }

    #[test]
    fn hosted_pedals_keep_channels_while_builtin_pedals_release_on_the_last_channel() {
        use super::*;

        let document = input(json!({"type":1,"instrument":{"kind":0}})).unwrap();
        for controller in [64, 66] {
            let (mut builtin, builtin_trace) = segmented_renderer(&document).unwrap();
            let (host, host_trace) = hosted::diagnostics::instrument(RATE).unwrap();
            let mut hosted = Renderer::prepare_hosted(
                &document,
                RATE,
                host,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap();
            for (channel, value) in [(0, 127), (1, 127), (0, 0), (1, 0)] {
                let pedal = LiveMidiEvent::new(event(
                    0,
                    channel,
                    MidiEventKind::ControlChange { controller, value },
                ));
                for renderer in [&mut builtin, &mut hosted] {
                    renderer.queue_live_midi(&[pedal]).unwrap();
                    renderer.process(&mut [[0.0; 2]; 64]);
                }
            }
            let hosted = host_trace.blocks().unwrap();
            assert!(hosted.iter().flatten().map(|event| event.data).eq([
                [0xb0, controller, 127],
                [0xb1, controller, 127],
                [0xb0, controller, 0],
                [0xb1, controller, 0],
            ]));
            let builtin = builtin_trace.results().unwrap();
            assert!(
                builtin
                    .iter()
                    .filter_map(|event| match event {
                        Delivery::Event(event) => {
                            Some((event.channel, event.kind.with_wire_controller()))
                        }
                        Delivery::Render(_) => None,
                    })
                    .eq([
                        (
                            0,
                            MidiEventKind::ControlChange {
                                controller,
                                value: 127
                            }
                        ),
                        (
                            1,
                            MidiEventKind::ControlChange {
                                controller,
                                value: 0
                            }
                        ),
                    ])
            );
        }
    }

    #[test]
    fn hosted_chain_and_nested_pad_deliver_keyswitches_and_pedals_after_rack_midi_effects() {
        for nested in [false, true] {
            assert_rack_delivery(nested);
        }
    }

    fn assert_rack_delivery(nested: bool) {
        use super::*;
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

        const PLUGIN: &str = "vst3:42424242424242424242424242424242";
        let mut rack = RackState::empty(RackKind::Instrument);
        let leaf = Child {
            plugin_id: PLUGIN.into(),
            ..Child::default()
        };
        let instrument = if nested {
            let mut drum = RackState::empty(RackKind::Drum);
            drum.chains.push(Chain {
                instrument: leaf,
                trigger: 60,
                ..Chain::default()
            });
            Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            }
        } else {
            leaf
        };
        rack.chains.push(Chain {
            instrument,
            midi: vec![Child {
                kind: 4,
                ..Child::default()
            }],
            ..Chain::default()
        });
        rack.chains.push(Chain {
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            ..Chain::default()
        });
        let (empty, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let render = |mapped: bool| {
            let mut manifest = empty.manifest().clone();
            manifest["tracks"] = json!([{
                "type":1,"instrument":{"kind":3,"state":state},
                "articulationMap":{
                    "format":"nota-articulation-map","version":1,
                    "articulations":[{"id":1,"actions":[
                        {"kind":"keyswitch","channel":2,"data1":24,"data2":100}
                    ]}]
                },
                "midiClips":[{"lengthBeats":1.0,"notes":[
                    {"start":100.0/SPB,"length":200.0/SPB,"pitch":60,"velocity":1.0,
                     "articulation":i32::from(mapped)}
                ]}]
            }]);
            let document = empty.with_manifest(manifest).unwrap();
            let (inserts, trace) =
                hosted::diagnostics::rack_instrument(RATE, PLUGIN, nested.then_some(0)).unwrap();
            let mut renderer = Renderer::prepare_hosted(
                &document,
                RATE,
                inserts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap();
            let pcm = renderer.render(1152, 64).unwrap().frames;
            for controller in [64, 66] {
                for (channel, value) in [(0, 127), (1, 127), (0, 0), (1, 0)] {
                    renderer
                        .queue_live_midi(&[LiveMidiEvent::new(event(
                            0,
                            channel,
                            MidiEventKind::ControlChange { controller, value },
                        ))])
                        .unwrap();
                    renderer.process(&mut [[0.0; 2]; 64]);
                }
            }
            (pcm, trace.blocks().unwrap())
        };
        let (ordinary_audio, _) = render(false);
        let (articulated_audio, wire) = render(true);
        assert_eq!(articulated_audio, ordinary_audio);
        assert!(ordinary_audio.iter().any(|sample| sample[0].abs() > 1e-6));
        assert!(matches!(wire[1].as_slice(), [key, note]
            if key.frame_offset == 36 && key.data == [0x91, 24, 100]
            && note.frame_offset == 36 && note.data[0] == 0x90 && note.data[1] == 60));
        assert!(matches!(wire[16].as_slice(), [release]
            if release.frame_offset == 36 && release.data == [0x81, 24, 0]));
        for (block, controller) in [(18, 64), (22, 66)] {
            assert!(
                wire[block..block + 4]
                    .iter()
                    .flatten()
                    .map(|event| event.data)
                    .eq([
                        [0xb0, controller, 127],
                        [0xb1, controller, 127],
                        [0xb0, controller, 0],
                        [0xb1, controller, 0],
                    ])
            );
        }
    }
}

#[cfg(test)]
#[test]
fn default_and_addressed_channel_one_hold_one_physical_pedal_until_both_release() {
    let document = input(json!({"type":1,"instrument":{"kind":0}})).unwrap();
    for controller in [64, 66] {
        let (mut builtin, instruments) = segmented_renderer(&document).unwrap();
        let (host, wire) = hosted::diagnostics::instrument(RATE).unwrap();
        let mut hosted = Renderer::prepare_hosted(
            &document,
            RATE,
            host,
            &Default::default(),
            StreamingPolicy::Memory,
            [],
        )
        .unwrap();
        for (addressed, value) in [(false, 127), (true, 127), (false, 0), (true, 0)] {
            let event = event(0, 0, MidiEventKind::ControlChange { controller, value });
            let event = if addressed {
                LiveMidiEvent::addressed_controller(event)
            } else {
                LiveMidiEvent::new(event)
            };
            for renderer in [&mut builtin, &mut hosted] {
                renderer.queue_live_midi(&[event]).unwrap();
                renderer.process(&mut [[0.0; 2]; 64]);
            }
        }
        let wire = wire.blocks().unwrap();
        assert_eq!(wire.len(), 4);
        assert!(wire[2].is_empty());
        assert_eq!(wire[3][0].data, [0xb0, controller, 0]);
        let delivered = instruments.results().unwrap();
        assert!(
            delivered
                .iter()
                .filter_map(|item| match item {
                    Delivery::Event(event) => Some(event.kind.with_wire_controller()),
                    Delivery::Render(_) => None,
                })
                .eq([
                    MidiEventKind::ControlChange {
                        controller,
                        value: 127
                    },
                    MidiEventKind::ControlChange {
                        controller,
                        value: 0
                    },
                ])
        );
    }
}

/// Runs the pinned articulation behavior checks and returns the first failing case.
pub fn articulation_cases() -> i32 {
    articulation::run().err().unwrap_or_default()
}
