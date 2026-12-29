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
