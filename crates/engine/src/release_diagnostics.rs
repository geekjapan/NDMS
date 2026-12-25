// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! Production note delivery checks against device-free terminal sinks.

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
            "events":[{"beat":20.0/SPB,"channel":16,"controller":1,"value":64}]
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
        velocity: 127,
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
        Delivery::Render(44),
    ] = records.as_slice()
    else {
        return false;
    };
    if [a, live, b, c, cc]
        .iter()
        .any(|event| event.frame_offset != 0)
        || [a.channel, live.channel, b.channel, c.channel, cc.channel] != [0, 0, 0, 0, 15]
        || !matches!(a.kind, MidiEventKind::NoteOn { pitch: 60, .. })
        || !matches!(live.kind, MidiEventKind::NoteOn { pitch: 67, .. })
        || !matches!(b.kind, MidiEventKind::NoteOff { pitch: 60, .. })
        || !matches!(c.kind, MidiEventKind::NoteOn { pitch: 62, .. })
        || cc.kind
            != (MidiEventKind::ControlChange {
                controller: 1,
                value: 64,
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
}
