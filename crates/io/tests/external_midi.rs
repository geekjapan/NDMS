// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::*},
    },
    thread,
    time::{Duration, Instant},
};

use ndms_engine::Renderer;
use ndms_io::{ExternalMidiPort, ExternalMidiSink};
use ndms_project::ProjectDocument;
use serde_json::json;

#[derive(Default)]
struct Cable {
    missing: AtomicBool,
    words: Mutex<Vec<u32>>,
    fail_on_reset: AtomicBool,
}

struct Virtual(Arc<Cable>);

impl ExternalMidiPort for Virtual {
    fn present(&self) -> bool {
        !self.0.missing.load(Acquire)
    }

    fn send(&mut self, word: u32) -> bool {
        if !self.present() || word == 0x20b2_7b00 && self.0.fail_on_reset.swap(false, AcqRel) {
            return false;
        }
        self.0.words.lock().unwrap().push(word);
        true
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(4);
    while !ready() {
        assert!(Instant::now() < limit);
        thread::sleep(Duration::from_millis(2));
    }
}

fn renderer() -> Renderer {
    let track = |pitch, start| {
        json!({
            "type":1, "instrument":{"kind":19},
            "midiClips":[{"startBeat":0,"lengthBeats":4,
                "notes":[{"pitch":pitch,"start":start,"length":0.01,"velocity":1.0},
                         {"pitch":pitch,"start":start+0.02,"length":1,"velocity":1.0}]}]
        })
    };
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "bpm":120, "tracks":[track(60,0.002),track(62,0.)]
        }))
        .unwrap();
    Renderer::prepare(&doc, 48_000).unwrap()
}

#[test]
fn external_midi_hotplug_retires_the_old_graph_before_new_notes() {
    let cable = Arc::new(Cable::default());
    let device = cable.clone();
    let mut sink = ExternalMidiSink::with_port(move || {
        (!device.missing.load(Acquire)).then(|| Virtual(device.clone()))
    })
    .unwrap();
    let mut graph = renderer();
    sink.attach(&mut graph, Arc::default(), [(0, 3), (1, 3)]);
    sink.set_playing(true);
    graph.process(&mut [[0.; 2]; 128]);
    until(|| cable.words.lock().unwrap().len() >= 2);
    assert_eq!(*cable.words.lock().unwrap(), [0x2092_3e7f, 0x2092_3c7f]);
    cable.missing.store(true, Release);
    until(|| sink.failed());
    sink.set_playing(false);
    let mut next = renderer();
    sink.attach(&mut next, Arc::default(), [(1, 16)]);
    sink.set_playing(true);
    next.process(&mut [[0.; 2]; 128]);
    assert!(sink.dropped(1) > 0);
    cable.fail_on_reset.store(true, Release);
    cable.missing.store(false, Release);
    until(|| !sink.failed());
    let mut releases = cable.words.lock().unwrap()[2..].to_vec();
    releases[..2].sort_unstable();
    assert_eq!(
        releases,
        [0x2082_3c00, 0x2082_3e00, 0x20b2_4000, 0x20b2_7b00]
    );
    next.seek(0);
    next.process(&mut [[0.; 2]; 128]);
    until(|| cable.words.lock().unwrap().last() == Some(&0x209f_3e7f));
    sink.set_playing(false);
    until(|| cable.words.lock().unwrap().last() == Some(&0x208f_3e00));
    drop(sink);
    assert_eq!(cable.words.lock().unwrap().len(), 8);
}

#[test]
fn external_midi_does_not_release_a_note_started_before_this_route() {
    let cable = Arc::new(Cable::default());
    let device = cable.clone();
    let mut sink = ExternalMidiSink::with_port(move || Some(Virtual(device.clone()))).unwrap();
    let mut graph = renderer();
    graph.process(&mut [[0.; 2]; 128]);
    sink.attach(&mut graph, Arc::default(), [(0, 3), (1, 3)]);
    sink.set_playing(true);
    for _ in 0..4 {
        graph.process(&mut [[0.; 2]; 128]);
    }
    until(|| cable.words.lock().unwrap().contains(&0x2092_3c7f));
    drop(sink);
    assert_eq!(
        &cable.words.lock().unwrap()[..2],
        &[0x2092_3e7f, 0x2092_3c7f]
    );
}

/// Nota adds the driver's output latency to a block's send time (RenderBlockLoop.cpp 138-147).
#[test]
fn f1302_notes_leave_the_port_after_the_output_latency() {
    let cable = Arc::new(Cable::default());
    let device = cable.clone();
    let mut sink = ExternalMidiSink::with_port(move || Some(Virtual(device.clone()))).unwrap();
    let mut graph = renderer();
    let clock = Arc::new(ndms_engine::ExternalMidiClock::default());
    let latency = Duration::from_millis(300);
    clock.set_output_latency(latency);
    sink.attach(&mut graph, clock, [(0, 3), (1, 3)]);
    sink.set_playing(true);
    let rendered = Instant::now();
    graph.process(&mut [[0.; 2]; 128]);
    until(|| cable.words.lock().unwrap().len() >= 2);
    assert!(rendered.elapsed() >= latency);
    assert_eq!(*cable.words.lock().unwrap(), [0x2092_3e7f, 0x2092_3c7f]);
}

fn render_track(track: serde_json::Value, channel: u8, releases: usize) -> Vec<u32> {
    let cable = Arc::new(Cable::default());
    let device = cable.clone();
    let mut sink = ExternalMidiSink::with_port(move || Some(Virtual(device.clone()))).unwrap();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":[track]
        }))
        .unwrap();
    let mut graph = Renderer::prepare(&doc, 48_000).unwrap();
    sink.attach(&mut graph, Arc::default(), [(0, channel)]);
    sink.set_playing(true);
    for _ in 0..8 {
        graph.process(&mut [[0.; 2]; 128]);
    }
    until(|| {
        cable
            .words
            .lock()
            .unwrap()
            .iter()
            .filter(|&&word| (word >> 20) & 15 == 8)
            .count()
            >= releases
    });
    drop(sink);
    Arc::try_unwrap(cable)
        .ok()
        .unwrap()
        .words
        .into_inner()
        .unwrap()
}

#[test]
fn external_midi_applies_articulations_and_note_length_before_fixed_output() {
    let track = json!({
        "type":1, "instrument":{"kind":19},
        "midiEffects":[{"kind":3,"params":[1,1,2,250,25]}],
        "articulationMap":{"format":"nota-articulation-map","version":1,
            "articulations":[{"id":1,"actions":[{"kind":"programChange","data1":12}]}]},
        "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
            {"pitch":65,"start":0.002,"length":0.125,"velocity":1.0,"articulation":1}]}]
    });
    assert_eq!(
        render_track(track, 5, 1),
        [0x20c4_0c00, 0x2094_417f, 0x2084_4100]
    );
}

/// An action that names a channel leaves on it. The others follow the channel of the device,
/// like the note (ExternalMidi.cpp:220-243, RenderHelpers.h:194-204).
#[test]
fn articulation_actions_leave_on_the_channel_their_map_names() {
    let track = json!({
        "type":1, "instrument":{"kind":19},
        "articulationMap":{"format":"nota-articulation-map","version":1,
            "articulations":[{"id":1,"actions":[
                {"kind":"programChange","channel":3,"data1":12},
                {"kind":"controlChange","channel":2,"data1":64,"data2":127},
                {"kind":"controlChange","data1":32,"data2":7},
                {"kind":"keyswitch","channel":1,"data1":24,"data2":100},
                {"kind":"keyswitch","data1":25,"data2":100}]}]},
        "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
            {"pitch":65,"start":0.002,"length":0.01,"velocity":1.0,"articulation":1}]}]
    });
    assert_eq!(
        render_track(track.clone(), 5, 3)[..9],
        [
            0x20c2_0c00,
            0x20b1_407f,
            0x20b4_2007,
            0x2090_1864,
            0x2094_1964,
            0x2094_417f,
            0x2084_4100,
            0x2080_1800,
            0x2084_1900,
        ]
    );

    // MPE: a named channel takes no member, and the zone is set up before any message
    // (ExternalMidi.cpp:153, 281-301).
    let words = render_track(track, 0, 3);
    let (zone, words) = words.split_at(5);
    assert_eq!(
        zone,
        [
            0x20b0_6500,
            0x20b0_6406,
            0x20b0_060f,
            0x20b0_657f,
            0x20b0_647f
        ]
    );
    assert_eq!(
        words[..9],
        [
            0x20c2_0c00,
            0x20b1_407f,
            0x20b0_2007,
            0x2090_1864,
            0x2091_1964,
            0x2092_417f,
            0x2082_4100,
            0x2080_1800,
            0x2081_1900,
        ]
    );
}

/// Each latching press has a release of its own, also when both actions meet on one channel
/// (ArticulationSchedule.cpp:97-99).
#[test]
fn a_named_and_a_default_switch_on_one_channel_each_get_a_release() {
    let track = json!({
        "type":1, "instrument":{"kind":19},
        "articulationMap":{"format":"nota-articulation-map","version":1,
            "articulations":[{"id":1,"actions":[
                {"kind":"keyswitch","channel":1,"data1":24,"data2":100},
                {"kind":"keyswitch","data1":24,"data2":100}]}]},
        "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
            {"pitch":65,"start":0.002,"length":0.01,"velocity":1.0,"articulation":1}]}]
    });
    assert_eq!(
        render_track(track, 1, 3)[..6],
        [
            0x2090_1864,
            0x2090_1864,
            0x2090_417f,
            0x2080_4100,
            0x2080_1800,
            0x2080_1800,
        ]
    );
}

/// Two notes hold one key, one through its own channel and one through channel 1. The key goes
/// up once, on the channel of the last note (ArticulationSchedule.cpp:118-127, 338-347).
#[test]
fn momentary_switches_on_the_default_and_the_first_channel_share_a_release() {
    for first in [0, 1] {
        let track = json!({
            "type":1, "instrument":{"kind":19},
            "articulationMap":{"format":"nota-articulation-map","version":1,"articulations":[
                {"id":1,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","channel":first,"data1":24,"data2":100}]},
                {"id":2,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","channel":1 - first,"data1":24,"data2":100}]}]},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
                {"pitch":65,"start":0.002,"length":0.02,"velocity":1.0,"articulation":1},
                {"pitch":67,"start":0.006,"length":0.004,"velocity":1.0,"articulation":2}]}]
        });
        let words = render_track(track, 5, 3);
        let switches: Vec<_> = words
            .into_iter()
            .filter(|word| (word >> 8) & 127 == 24)
            .take(3)
            .collect();
        let [long, short] = if first == 0 { [4, 0] } else { [0, 4] };
        assert_eq!(
            switches,
            [
                0x2090_1864 | long << 16,
                0x2090_1864 | short << 16,
                0x2080_1800 | long << 16,
            ]
        );
    }
}

#[test]
fn external_midi_keep_sends_bend_pressure_slide_and_releases_each_overlapping_press() {
    let track = json!({
        "type":1, "instrument":{"kind":19},
        "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
            {"pitch":60,"start":0,"length":0.01,"velocity":1.0,
             "mpe":{"bend":[0.,24.],"pressure":[0.,0.5],"slide":[0.,1.]}},
            {"pitch":60,"start":0.005,"length":0.015,"velocity":0.5},
            {"pitch":62,"start":0.013,"length":0.02,"velocity":1.0}]}]
    });
    let words = render_track(track, 0, 3);
    assert!(words.contains(&0x20e1_7f5f), "{words:x?}");
    assert!(words.contains(&0x20d1_4000), "{words:x?}");
    assert!(words.contains(&0x20b1_4a7f), "{words:x?}");
    let notes: Vec<_> = words
        .into_iter()
        .filter(|w| matches!((w >> 20) & 15, 8 | 9))
        .collect();
    assert_eq!(
        notes,
        [
            0x2091_3c7f,
            0x2091_3c40,
            0x2081_3c00,
            0x2092_3e7f,
            0x2081_3c00,
            0x2082_3e00
        ]
    );
}

#[test]
fn external_midi_full_mpe_zone_shares_the_oldest_member_without_resetting_it() {
    let notes = (0..16)
        .map(|index| {
            json!({
                "pitch":50+index, "start":0.001*index as f64, "length":0.02, "velocity":1.
            })
        })
        .collect::<Vec<_>>();
    let words = render_track(
        json!({
            "type":1, "instrument":{"kind":19},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":notes}]
        }),
        0,
        16,
    );
    assert_eq!(words.len(), 5 + 16 * 2);
    for i in 0..16 {
        let member = (i % 15 + 1) as u32;
        let data = (member << 16) | ((50 + i as u32) << 8);
        assert_eq!(words[5 + i], 0x2090_007f | data);
        assert_eq!(words[5 + 16 + i], 0x2080_0000 | data);
    }
}

#[test]
fn every_track_reaches_a_shared_external_port() {
    // As in Nota, a port takes every External MIDI track (EngineRouting.cpp:910-919).
    let tracks: Vec<_> = (0..40)
        .map(|index| {
            json!({"type":1,"instrument":{"kind":19},"midiClips":[{"startBeat":0,"lengthBeats":4,
                "notes":[{"pitch":40 + index,"start":0,"length":2,"velocity":1.0}]}]})
        })
        .collect();
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
        .unwrap();
    let cable = Arc::new(Cable::default());
    let device = cable.clone();
    let mut sink = ExternalMidiSink::with_port(move || Some(Virtual(device.clone()))).unwrap();
    let mut graph = Renderer::prepare(&doc, 48_000).unwrap();
    sink.attach(&mut graph, Arc::default(), (0..40).map(|track| (track, 1)));
    assert!(sink.attached(39));
    sink.set_playing(true);
    graph.process(&mut [[0.; 2]; 128]);
    let pressed = || {
        let words = cable.words.lock().unwrap();
        let on = words.iter().filter(|&&word| (word >> 20) & 15 == 9);
        let mut pitches: Vec<_> = on.map(|&word| (word >> 8) & 127).collect();
        pitches.sort_unstable();
        pitches
    };
    until(|| pressed().len() >= 40);
    assert_eq!(pressed(), (40..80).collect::<Vec<_>>());
}
