// SPDX-License-Identifier: AGPL-3.0-only

use crate::hosted::{HostedOfflineRenderer, diagnostics};
use crate::{Renderer, StreamingPolicy};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_plugins::BLOCK_FRAMES;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const SPB: f64 = 24_000.0;

type Wire = Vec<(usize, [u8; 3], Option<i32>)>;

fn document(notes: Value) -> ProjectDocument {
    let empty = ProjectDocument::new();
    let mut manifest = empty.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1,"instrument":{"kind":0},
        "midiClips":[{"lengthBeats":1,"notes":notes}]
    }]);
    empty.with_manifest(manifest).unwrap()
}

fn render(doc: &ProjectDocument) -> (Renderer, diagnostics::TraceSink) {
    let (host, sink) = diagnostics::instrument(RATE).unwrap();
    let renderer = Renderer::prepare_hosted(
        doc,
        RATE,
        host,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .unwrap();
    (renderer, sink)
}

fn wire(sink: &diagnostics::TraceSink) -> Wire {
    sink.blocks()
        .unwrap()
        .into_iter()
        .enumerate()
        .flat_map(|(block, events)| {
            events.into_iter().map(move |event| {
                (
                    block * BLOCK_FRAMES + event.frame_offset as usize,
                    event.data,
                    event.note_id,
                )
            })
        })
        .collect()
}

fn offline(renderer: Renderer) -> HostedOfflineRenderer {
    HostedOfflineRenderer {
        renderer,
        rack_faults: None,
        failed: false,
    }
}

#[test]
fn bend_route_reaches_live_and_offline_hosts_at_the_same_sample() {
    let doc = document(json!([{
        "pitch":60, "start":9.0/SPB, "length":70.0/SPB, "releaseVelocity":0.25,
        "mpe":{"bendRoute":[0,65],"bend":[0,1],"pressure":[0,0.5],"slide":[0,0.75]}
    }]));
    let expected = vec![
        (9, [0x90, 60, 127], Some(0)),
        (9, [0xe0, 127, 95], None),
        (9, [0xd0, 64, 0], None),
        (9, [0xb0, 74, 95], None),
        (79, [0x80, 60, 32], Some(0)),
        (79, [0xe0, 0, 64], None),
        (79, [0xd0, 0, 0], None),
        (79, [0xb0, 74, 64], None),
    ];
    for block in [17, 64, 128] {
        let (mut live, sink) = render(&doc);
        for frames in [[0.0; 2]; 128].chunks_mut(block) {
            live.process(frames);
        }
        assert_eq!(wire(&sink), expected);
        let (renderer, sink) = render(&doc);
        offline(renderer).render(128, block).unwrap();
        assert_eq!(wire(&sink), expected);
    }
}

#[test]
fn mapped_bend_uses_its_range_and_does_not_fight_slide_on_cc74() {
    let doc = document(json!([
        {"pitch":61,"start":0,"length":12.0/SPB,
         "mpe":{"bendRoute":[0,4 | (12 << 5) | (12 << 12)],"bend":[0,-6],"slide":[0,1]}},
        {"pitch":62,"start":16.0/SPB,"length":12.0/SPB,
         "mpe":{"bendRoute":[0,16 | (48 << 5) | (75 << 12)],"bend":[0,60],"slide":[0,0]}}
    ]));
    let (mut renderer, sink) = render(&doc);
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        wire(&sink),
        [
            (0, [0x93, 61, 127], Some(0)),
            (0, [0xb3, 11, 32], None),
            (0, [0xb3, 74, 127], None),
            (12, [0x83, 61, 0], Some(0)),
            (12, [0xb3, 11, 64], None),
            (12, [0xb3, 74, 64], None),
            (16, [0x9f, 62, 127], Some(0)),
            (16, [0xbf, 74, 127], None),
            // Nota truncates 27.999999999999996 (RenderMidiAndSynth.cpp 126-153).
            (27, [0x8f, 62, 0], Some(0)),
            (27, [0xbf, 74, 64], None),
        ]
    );
}

#[test]
fn member_voices_keep_their_keys_when_the_same_pitch_overlaps() {
    let doc = document(json!([
        {"pitch":60,"start":0,"length":48.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,24]}},
        {"pitch":60,"start":4.0/SPB,"length":16.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,-48]}},
        {"pitch":67,"start":20.0/SPB,"length":8.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,48]}}
    ]));
    let (mut renderer, sink) = render(&doc);
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        wire(&sink),
        [
            (0, [0x91, 60, 127], Some(0)),
            (0, [0xe1, 127, 95], None),
            (4, [0x92, 60, 127], Some(1)),
            (4, [0xe2, 0, 0], None),
            (20, [0x82, 60, 0], Some(1)),
            (20, [0xe2, 0, 64], None),
            (20, [0x92, 67, 127], Some(1)),
            (20, [0xe2, 127, 127], None),
            (28, [0x82, 67, 0], Some(1)),
            (28, [0xe2, 0, 64], None),
            (48, [0x81, 60, 0], Some(0)),
            (48, [0xe1, 0, 64], None),
        ]
    );
}

#[test]
fn ordinary_pressure_stays_polyphonic_without_a_routed_bend() {
    let doc = document(json!([
        {"pitch":60,"start":0,"length":8.0/SPB,"channel":7,
         "mpe":{"pressure":[0,0.5],"slide":[0,1]}},
        {"pitch":61,"start":16.0/SPB,"length":8.0/SPB,
         "mpe":{"bendRoute":[0,1536],"pressure":[0,1],"slide":[0,1]}}
    ]));
    let (mut renderer, sink) = render(&doc);
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        wire(&sink),
        [
            // A note without a bend route plays on channel 1 (MidiClip.h:67).
            (0, [0x90, 60, 127], Some(0)),
            (0, [0xa0, 60, 64], None),
            (8, [0x80, 60, 0], Some(0)),
            (16, [0x90, 61, 127], Some(0)),
            (16, [0xa0, 61, 127], None),
            (24, [0x80, 61, 0], Some(0)),
        ]
    );
}

fn with_pedal(doc: ProjectDocument, up: usize) -> ProjectDocument {
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["events"] = json!([
        {"beat":0,"controller":64,"value":127},
        {"beat":up as f64/SPB,"controller":64,"value":0}
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn sustain_mirrors_the_master_to_a_fixed_channel_before_key_up() {
    let doc = with_pedal(
        document(json!([{
            "pitch":60, "start":4.0/SPB, "length":4.0/SPB,
            "mpe":{"bendRoute":[0,67],"bend":[0,2]}
        }])),
        12,
    );
    let (mut renderer, sink) = render(&doc);
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        wire(&sink),
        [
            (0, [0xb0, 64, 127], None),
            (4, [0x92, 60, 127], Some(0)),
            (4, [0xe2, 127, 127], None),
            (8, [0xb2, 64, 127], None),
            (8, [0x82, 60, 0], Some(0)),
            (12, [0xb0, 64, 0], None),
            (12, [0xb2, 64, 0], None),
            (12, [0xe2, 0, 64], None),
        ]
    );
}

#[test]
fn sustain_reserves_members_until_the_master_pedal_is_up() {
    let doc = with_pedal(
        document(json!([
            {"pitch":60,"start":4.0/SPB,"length":4.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,24]}},
            {"pitch":61,"start":12.0/SPB,"length":4.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,-48]}},
            {"pitch":62,"start":20.0/SPB,"length":4.0/SPB,"mpe":{"bendRoute":[0,1536],"bend":[0,48]}}
        ])),
        20,
    );
    let (mut renderer, sink) = render(&doc);
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        wire(&sink),
        [
            (0, [0xb0, 64, 127], None),
            (4, [0x91, 60, 127], Some(0)),
            (4, [0xe1, 127, 95], None),
            (8, [0x81, 60, 0], Some(0)),
            (12, [0x92, 61, 127], Some(0)),
            (12, [0xe2, 0, 0], None),
            (16, [0x82, 61, 0], Some(0)),
            (20, [0xb0, 64, 0], None),
            (20, [0xe1, 0, 64], None),
            (20, [0xe2, 0, 64], None),
            (20, [0x91, 62, 127], Some(0)),
            (20, [0xe1, 127, 127], None),
            (24, [0x81, 62, 0], Some(0)),
            (24, [0xe1, 0, 64], None),
        ]
    );
}

#[test]
fn full_member_zone_plays_the_sixteenth_key_on_the_master_without_stealing() {
    let notes = (0..16)
        .map(|i| {
            json!({
                "pitch":48+i,"start":i as f64/SPB,"length":32.0/SPB,
                "mpe":{"bendRoute":[0,1536],"bend":[0,24]}
            })
        })
        .collect();
    let (mut renderer, sink) = render(&document(notes));
    renderer.process(&mut [[0.0; 2]; 64]);
    let events = wire(&sink);
    assert_eq!(events.len(), 62);
    for index in 0..16 {
        let channel = (index as u8 + 1) % 16;
        let pitch = index as u8 + 48;
        assert!(events.contains(&(index, [0x90 | channel, pitch, 127], Some(index as i32))));
        // The fourth note ends on 34.99999999999999, which Nota truncates to 34
        // (RenderMidiAndSynth.cpp 126-153).
        let off = if index == 3 { 34 } else { index + 32 };
        assert!(events.contains(&(off, [0x80 | channel, pitch, 0], Some(index as i32))));
        if channel != 0 {
            assert!(events.contains(&(index, [0xe0 | channel, 127, 95], None)));
            assert!(events.contains(&(off, [0xe0 | channel, 0, 64], None)));
        }
    }
}

#[test]
fn reserved_and_switch_controllers_are_never_used_for_bends() {
    for cc in [6, 38, 64, 65, 66, 67, 68, 69, 96, 97, 98, 99, 100, 101] {
        let route = 65 | ((cc + 1) << 12);
        let doc = document(json!([{"pitch":60,"length":8.0/SPB,
            "mpe":{"bendRoute":[0,route],"bend":[0,2],"pressure":[0,1]}}]));
        let (mut renderer, sink) = render(&doc);
        renderer.process(&mut [[0.0; 2]; 64]);
        assert_eq!(
            wire(&sink),
            [
                (0, [0x90, 60, 127], Some(0)),
                (0, [0xd0, 127, 0], None),
                (8, [0x80, 60, 0], Some(0)),
                (8, [0xd0, 0, 0], None)
            ]
        );
    }
}

#[test]
fn saturated_packet_defers_the_member_release_and_resets_in_order() {
    let doc = document(json!([{"pitch":60,"length":80.0/SPB,
        "mpe":{"bendRoute":[0,1536],"bend":[0,24],"pressure":[0,1],"slide":[0,0]}}]));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["events"] = json!(vec![
        json!({"beat":70.0/SPB,"controller":1,"value":42}); ndms_plugins::wire::MAX_MIDI_EVENTS
    ]);
    let (mut renderer, sink) = render(&doc.with_manifest(manifest).unwrap());
    renderer.process(&mut [[0.0; 2]; 192]);
    let events = wire(&sink);
    assert_eq!(events.len(), ndms_plugins::wire::MAX_MIDI_EVENTS + 8);
    assert_eq!(
        events[events.len() - 4..],
        [
            (128, [0x81, 60, 0], Some(0)),
            (128, [0xe1, 0, 64], None),
            (128, [0xd1, 0, 0], None),
            (128, [0xb1, 74, 64], None),
        ]
    );
}

fn rack_delivery(nested: bool) {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    const PLUGIN: &str = "vst3:42424242424242424242424242424242";
    let leaf = Child {
        plugin_id: PLUGIN.into(),
        ..Child::default()
    };
    let instrument = if nested {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument: leaf,
            trigger: 60,
            tune: 7,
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
    let mut rack = RackState::empty(RackKind::Instrument);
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
    let doc = document(json!([{"pitch":60,"start":5.0/SPB,"length":96.0/SPB,
        "mpe":{"bendRoute":[0,1536],"bend":[0,24],"pressure":[0,1],"slide":[0,0]}}]));
    let (doc, state) = doc.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({"kind":3,"state":state});
    let doc = doc.with_manifest(manifest).unwrap();
    let pitch = if nested { 67 } else { 60 };
    // Nota truncates the end at 100.99999999999999 (RenderMidiAndSynth.cpp 126-153).
    let expected = [
        (5, [0x91, pitch, 127], Some(0)),
        (5, [0xe1, 127, 95], None),
        (5, [0xd1, 127, 0], None),
        (5, [0xb1, 74, 0], None),
        (100, [0x81, pitch, 0], Some(0)),
        (100, [0xe1, 0, 64], None),
        (100, [0xd1, 0, 0], None),
        (100, [0xb1, 74, 64], None),
    ];
    let run = |doc: &ProjectDocument, block: usize| {
        let (host, sink) = diagnostics::rack_instrument(RATE, PLUGIN, nested.then_some(0)).unwrap();
        let mut renderer = Renderer::prepare_hosted(
            doc,
            RATE,
            host,
            &Default::default(),
            StreamingPolicy::Memory,
            [],
        )
        .unwrap();
        let pcm = if block == 0 {
            let mut pcm = vec![[0.0; 2]; 512];
            for frames in pcm.chunks_mut(37) {
                renderer.process(frames);
            }
            pcm
        } else {
            offline(renderer).render(512, block).unwrap().frames
        };
        (wire(&sink), pcm)
    };
    let (events, pcm) = run(&doc, 0);
    assert_eq!(events, expected);
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 1e-6));
    let mut plain = doc.manifest().clone();
    plain["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]
        .as_object_mut()
        .unwrap()
        .remove("bendRoute");
    let plain = doc.with_manifest(plain).unwrap();
    assert_eq!(run(&plain, 0).1, pcm);
    for block in [17, 128] {
        let (events, pcm) = run(&doc, block);
        assert_eq!(events, expected);
        assert_eq!(run(&plain, block).1, pcm);
    }
}

#[test]
fn instrument_rack_sends_expression_after_midi_effects_without_changing_builtin_audio() {
    rack_delivery(false);
}

#[test]
fn nested_drum_pad_sends_expression_for_its_tuned_key_without_changing_builtin_audio() {
    rack_delivery(true);
}

#[test]
fn loop_wrap_releases_the_old_member_before_reusing_it() {
    let doc = document(json!([{"pitch":60,"start":0,"length":96.0/SPB,
        "mpe":{"bendRoute":[0,1536],"bend":[0,24]}}]));
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":64.0/SPB});
    let (mut renderer, sink) = render(&doc.with_manifest(manifest).unwrap());
    for frames in [[0.0; 2]; 192].chunks_mut(17) {
        renderer.process(frames);
    }
    assert_eq!(
        wire(&sink),
        [
            (0, [0x91, 60, 127], Some(0)),
            (0, [0xe1, 127, 95], None),
            (64, [0x81, 60, 0], Some(0)),
            (64, [0xe1, 0, 64], None),
            (64, [0x91, 60, 127], Some(0)),
            (64, [0xe1, 127, 95], None),
            (128, [0x81, 60, 0], Some(0)),
            (128, [0xe1, 0, 64], None),
            (128, [0x91, 60, 127], Some(0)),
            (128, [0xe1, 127, 95], None),
        ]
    );
}

#[test]
fn seek_chases_the_interpolated_bend_and_the_other_dimensions() {
    let doc = document(json!([{"pitch":60,"start":0,"length":80.0/SPB,
        "mpe":{"bendRoute":[0,65],"bend":[0,0,64.0/SPB,2],"pressure":[0,1],"slide":[0,0]}}]));
    let (renderer, sink) = render(&doc);
    let mut renderer = offline(renderer);
    renderer.render(11, 11).unwrap();
    renderer.seek(32).unwrap();
    renderer.render(64, 7).unwrap();
    assert_eq!(
        wire(&sink),
        [
            (0, [0xb0, 123, 0], None),
            (0, [0xb0, 64, 0], None),
            (0, [0x90, 60, 127], Some(0)),
            (0, [0xe0, 127, 95], None),
            (0, [0xd0, 127, 0], None),
            (0, [0xb0, 74, 0], None),
            // Each call of 7 frames reads the curve where it begins (RenderLiveMidi.cpp:83-111).
            (7, [0xe0, 127, 102], None),
            (14, [0xe0, 127, 109], None),
            (21, [0xe0, 127, 116], None),
            (28, [0xe0, 127, 123], None),
            (35, [0xe0, 127, 127], None),
            (42, [0xe0, 127, 127], None),
            (48, [0x80, 60, 0], Some(0)),
            (48, [0xe0, 0, 64], None),
            (48, [0xd0, 0, 0], None),
            (48, [0xb0, 74, 64], None),
        ]
    );
}

#[test]
fn session_slot_uses_the_same_host_route_on_each_iteration() {
    let doc = document(json!([]));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["sessionSlots"] = json!([{
        "scene":0,"lengthBeats":64.0/SPB,"notes":[{"pitch":60,"start":5.0/SPB,"length":16.0/SPB,
        "mpe":{"bendRoute":[0,1536],"bend":[0,24]}}]
    }]);
    let (mut renderer, sink) = render(&doc.with_manifest(manifest).unwrap());
    renderer.queue_slot_immediate(0, 0).unwrap();
    renderer.process(&mut [[0.0; 2]; 128]);
    let messages: Wire = wire(&sink)
        .into_iter()
        .filter(|(_, d, _)| d[0] & 0xf0 != 0xb0)
        .collect();
    assert_eq!(
        messages,
        [
            (5, [0x91, 60, 127], Some(0)),
            (5, [0xe1, 127, 95], None),
            (21, [0x81, 60, 0], Some(0)),
            (21, [0xe1, 0, 64], None),
            (69, [0x91, 60, 127], Some(0)),
            (69, [0xe1, 127, 95], None),
            (85, [0x81, 60, 0], Some(0)),
            (85, [0xe1, 0, 64], None),
        ]
    );
}

#[test]
fn midi_from_track_keeps_the_source_note_route() {
    let original = document(json!([{
        "pitch":60,"start":0,"length":32.0/SPB,
        "mpe":{"bendRoute":[0,1536],"bend":[0,12],"pressure":[0,0.5],"slide":[0,1]}
    }]));
    let mut manifest = original.manifest().clone();
    let source = manifest["tracks"][0].clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":0},"midiFromTracks":[1]},source]);
    let from_track = original.clone().with_manifest(manifest).unwrap();
    let received = |doc| {
        let (mut live, sink) = render(doc);
        live.process(&mut [[0.0; 2]; 64]);
        wire(&sink)
    };
    let direct = received(&original);
    assert_eq!(direct.len(), 8);
    assert_eq!(received(&from_track), direct);
}

#[test]
fn edit_a_held_bend_destination_and_undo_without_retriggering() {
    let score = |code| {
        document(json!([{
            "pitch":60,"start":0,"length":180.0/SPB,
            "mpe":{"bendRoute":[0,code],"bend":[0,1]}
        }]))
    };
    let (mut live, sink) = render(&score(65));
    let mut preview =
        crate::MidiPreview::prepare(&score(1 | (4 << 5) | (12 << 12)), f64::from(RATE)).unwrap();
    live.process(&mut [[0.0; 2]; 64]);
    for _ in 0..2 {
        assert!(live.swap_midi_preview(&mut preview));
        live.process(&mut [[0.0; 2]; 64]);
    }
    assert_eq!(
        wire(&sink),
        [
            (0, [0x90, 60, 127], Some(0)),
            (0, [0xe0, 127, 95], None),
            (64, [0xe0, 0, 64], None),
            (64, [0xb0, 11, 79], None),
            (128, [0xb0, 11, 64], None),
            (128, [0xe0, 127, 95], None),
            (180, [0x80, 60, 0], Some(0)),
            (180, [0xe0, 0, 64], None),
        ]
    );
}

#[test]
fn moving_a_held_bend_off_cc74_restores_slide_and_keeps_the_note_after_reindexing() {
    let note = |route| {
        json!({
            "pitch":60,"length":180.0/SPB,
            "mpe":{"bendRoute":[0,route],"bend":[0,12],"slide":[0,0.25]}
        })
    };
    let cc74 = 1536 | (75 << 12);
    let (mut live, sink) = render(&document(json!([note(cc74)])));
    live.process(&mut [[0.0; 2]; 64]);
    for route in [1536, 24 << 5] {
        let doc = document(json!([{"pitch":50,"length":1,"muted":true},note(route)]));
        let mut preview = crate::MidiPreview::prepare(&doc, f64::from(RATE)).unwrap();
        assert!(live.swap_midi_preview(&mut preview));
        live.process(&mut [[0.0; 2]; 64]);
    }
    assert_eq!(
        wire(&sink),
        [
            (0, [0x91, 60, 127], Some(0)),
            (0, [0xb1, 74, 79], None),
            (64, [0xb1, 74, 64], None),
            (64, [0xe1, 127, 79], None),
            (64, [0xb1, 74, 32], None),
            (128, [0xe1, 127, 95], None),
            (180, [0x81, 60, 0], Some(0)),
            (180, [0xe1, 0, 64], None),
            (180, [0xb1, 74, 64], None),
        ]
    );
}

#[test]
fn hosted_midi_quantizes_curves_at_the_event_offset_and_forwards_wire_values() {
    let mut block = super::MidiBlock::new();
    for (offset, (kind, data)) in [
        (MidiEventKind::controller(128, 0.5), [0xe2, 127, 95]),
        (MidiEventKind::PitchBend { value: 12288 }, [0xe2, 0, 96]),
        (MidiEventKind::controller(129, 0.75), [0xd2, 95, 0]),
        (MidiEventKind::controller(64, 0.5), [0xb2, 64, 64]),
        (MidiEventKind::controller(64, 0.25), [0xb2, 64, 32]),
    ]
    .into_iter()
    .enumerate()
    {
        let event = MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 2,
            kind,
        };
        assert!(block.push(&event, offset, None));
        let message = block.messages()[offset];
        assert_eq!(
            (message.frame_offset as usize, message.data),
            (offset, data)
        );
    }
}
