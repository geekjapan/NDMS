// SPDX-License-Identifier: AGPL-3.0-only

use crate::hosted::{HostedOfflineRenderer, diagnostics};
use crate::{Renderer, StreamingPolicy};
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
            (28, [0x8f, 62, 0], Some(0)),
            (28, [0xbf, 74, 64], None),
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
            (0, [0x96, 60, 127], Some(0)),
            (0, [0xa6, 60, 64], None),
            (8, [0x86, 60, 0], Some(0)),
            (16, [0x90, 61, 127], Some(0)),
            (16, [0xa0, 61, 127], None),
            (24, [0x80, 61, 0], Some(0)),
        ]
    );
}
