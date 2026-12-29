// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::{SyncSender, sync_channel};

use ndms_engine::{ExternalMidiEvent, ExternalMidiOutput, LiveMidiEvent, MidiEventKind, Renderer};
use ndms_midi::ArticulationAction;
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const SEAM: usize = 9_000;

fn renderer(start: f64, arp: bool, switches: bool) -> Renderer {
    let mut other = json!({
        "type":1,"instrument":{"kind":19},
        "midiClips":[{"lengthBeats":1,"notes":[
            {"pitch":61,"start":0.,"length":0.05,"articulation":1},
            {"pitch":62,"start":0.35,"length":0.25,"articulation":2}
        ]}]
    });
    if switches {
        other["articulationMap"] = json!({
            "format":"nota-articulation-map","version":1,
            "articulations":[
                {"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":1}]},
                {"id":2,"trigger":"momentary","actions":[{"kind":"keyswitch","channel":2,"data1":30,"data2":127}]}
            ]
        });
    }
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120,"loopOn":true,"loopStart":start,"loopEnd":0.375},
        "tracks":[
            {"type":1,"instrument":{"kind":0},"midiEffects":if arp {json!([{"kind":0}])} else {json!([])}},
            other
        ]
    })).unwrap();
    Renderer::prepare(&doc, RATE).unwrap()
}

fn live(start: f64, arp: bool, switches: bool, release: usize, block: usize) -> Vec<[f32; 2]> {
    let mut renderer = renderer(start, arp, switches);
    let mut frames = vec![[0.; 2]; 22_000];
    let (held, released) = frames.split_at_mut(release);
    for (on, part) in [(true, held), (false, released)] {
        let chord = [(1, 60), (2, 67)].map(|(note_id, pitch)| {
            LiveMidiEvent::new(ExternalMidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind: if on {
                    MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity: 0.8,
                    }
                } else {
                    MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity: 0,
                    }
                },
            })
        });
        renderer.queue_live_midi(&chord).unwrap();
        for span in part.chunks_mut(block) {
            renderer.process(span);
        }
    }
    frames
}

#[test]
fn an_arrangement_keyswitch_preserves_other_tracks_live_input_release_and_arp_phase() {
    for (arp, release) in [(false, 12_000), (false, 8_800), (true, 12_000)] {
        for start in [0., 0.125] {
            let reference = live(start, arp, false, release, 512);
            assert!(
                reference[SEAM + 10..SEAM + 120]
                    .iter()
                    .any(|f| f[0].abs() > 0.001)
            );
            for block in [127, 512] {
                let actual = live(start, arp, true, release, block);
                let difference = actual
                    .iter()
                    .flatten()
                    .zip(reference.iter().flatten())
                    .map(|(a, b)| (a - b).abs())
                    .fold(0., f32::max);
                assert!(
                    difference < 1e-6,
                    "arp={arp}, release={release}, start={start}, block={block}, maximum PCM error {difference}"
                );
            }
        }
    }
}

struct Output(SyncSender<(u8, MidiEventKind)>);

impl ExternalMidiOutput for Output {
    fn submit(&mut self, events: &[ExternalMidiEvent], _: f64) {
        for event in events {
            self.0.try_send((event.channel, event.kind)).unwrap();
        }
    }

    fn flush(&mut self) {
        self.0.try_send((0, MidiEventKind::AllNotesOff)).unwrap();
    }
}

#[test]
fn wrap_releases_only_crossing_clip_notes_and_switches_before_chasing_the_latch() {
    use MidiEventKind::{AllNotesOff, ArticulationAction as Action, NoteOff};

    for (start, span) in [(0., SEAM), (0.125, SEAM - 3000)] {
        let mut renderer = renderer(start, false, true);
        let (send, events) = sync_channel(128);
        assert!(renderer.connect_external_midi(1, Box::new(Output(send))));
        renderer.process(&mut [[0.; 2]; SEAM]);
        for _ in 0..3 {
            let previous = events.try_iter().collect::<Vec<_>>();
            assert!(
                previous.iter().any(|(_, kind)| matches!(
                    kind,
                    Action {
                        action: ArticulationAction::KeyOn { pitch: 30, .. },
                        ..
                    }
                )),
                "{previous:?}"
            );
            renderer.process(&mut [[0.; 2]; 1]);
            let landing = events.try_iter().collect::<Vec<_>>();
            assert!(
                !landing.iter().any(|(_, kind)| *kind == AllNotesOff),
                "{landing:?}"
            );
            assert!(
                matches!(landing.first(), Some((_, NoteOff { pitch: 62, .. }))),
                "{landing:?}"
            );
            let edges = landing
                .iter()
                .filter_map(|(channel, kind)| match kind {
                    Action {
                        action: ArticulationAction::KeyOn { pitch, .. },
                        ..
                    } => Some((*channel, *pitch, true)),
                    Action {
                        action: ArticulationAction::KeyOff { pitch, .. },
                        ..
                    } => Some((*channel, *pitch, false)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(edges, [(1, 30, false), (0, 24, true)]);
            renderer.process(&mut [[0.; 2]; 959]);
            assert!(events.try_iter().next().is_none());
            renderer.process(&mut [[0.; 2]; 1]);
            assert!(matches!(
                events.try_iter().collect::<Vec<_>>().as_slice(),
                [(
                    0,
                    Action {
                        action: ArticulationAction::KeyOff { pitch: 24, .. },
                        ..
                    }
                )]
            ));
            renderer.process(&mut vec![[0.; 2]; span - 961]);
        }
    }
}
