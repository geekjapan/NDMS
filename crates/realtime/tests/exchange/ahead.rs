// SPDX-License-Identifier: AGPL-3.0-only

//! Changes that reach the endpoint while whole instrument tracks are rendered ahead.

use super::*;
use ndms_engine::{HybridCounters, HybridObserver, MidiPreview};
use ndms_realtime::{AudioEndpoint, Control};
use serde_json::Value;

const BLOCK: usize = 256;
/// The look-ahead and one chunk, in blocks. A change that needs every strip at the
/// playhead waits no longer than this.
const LEAD: usize = (4096 + 1024) / BLOCK;
const EDIT: usize = 24;
const BLOCKS: usize = 72;

fn notes(low: u32) -> Value {
    let notes: Vec<_> = (0..32)
        .map(|step| {
            json!({"pitch":low + step * 5 % 12, "velocity":0.7,
                "start":0.0625 * f64::from(step), "length":0.09})
        })
        .collect();
    json!([{"startBeat":0, "lengthBeats":2, "notes":notes}])
}

/// Track 0 is heard on the right and the others on the left.
fn song(edit: impl FnOnce(&mut Value)) -> ProjectDocument {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let mut clip = manifest["tracks"][0].clone();
    clip["pan"] = json!(-1.0);
    manifest["transport"] = json!({"bpm":120});
    manifest["session"]["launchQuant"] = json!(0.0625);
    manifest["tracks"] = json!([
        {"type":1, "instrument":{"kind":0}, "midiClips":notes(60), "volume":0.4, "pan":1.0,
         "sessionSlots":[{"scene":0, "lengthBeats":1, "loop":true,
            "notes":[{"pitch":72, "start":0, "length":0.5, "velocity":0.8}]}]},
        {"type":1, "instrument":{"kind":6}, "midiClips":notes(48), "volume":0.4, "pan":-1.0,
         "devices":[{"builtinKind":2}]},
        {"type":1, "instrument":{"kind":5}, "midiClips":notes(52), "volume":0.4, "pan":-1.0},
        clip
    ]);
    edit(&mut manifest);
    source.with_manifest(manifest).unwrap()
}

struct Device {
    control: Control,
    audio: AudioEndpoint,
    observer: Option<HybridObserver>,
    counters: Option<HybridCounters>,
    pcm: Vec<[f32; 2]>,
}

impl Device {
    fn new(doc: &ProjectDocument, ahead: bool) -> Self {
        let counters = ahead.then(HybridCounters::default);
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        let observer = counters.as_ref().map(|counters| {
            renderer
                .enable_device_hybrid(doc, 0, counters.clone())
                .unwrap()
                .expect("independent tracks")
        });
        let (mut control, audio) = connect(renderer, FIRST);
        control.play();
        Self {
            control,
            audio,
            observer,
            counters,
            pcm: Vec::new(),
        }
    }

    fn graph(&self, doc: &ProjectDocument) -> Renderer {
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        if let Some(counters) = &self.counters {
            renderer
                .enable_device_hybrid(doc, 0, counters.clone())
                .unwrap();
        }
        renderer
    }

    fn run(&mut self, blocks: usize) {
        for _ in 0..blocks {
            let mut block = [[0.0; 2]; BLOCK];
            assert_eq!(memory_operations(|| self.audio.process(&mut block)), (0, 0));
            self.audio.settle_ahead();
            self.pcm.extend(block);
        }
        assert!(!self.control.snapshot().render_faulted);
    }

    fn hits(&self) -> u64 {
        self.observer.as_ref().unwrap().stats(true).cache_hits
    }
}

/// Apply one change to a graph that renders ahead. It must sound exactly as it does in a
/// live graph that receives the change a few blocks later, once the leads are played.
fn sounds_like_a_live_graph(
    name: &str,
    doc: &ProjectDocument,
    waits: bool,
    change: impl Fn(&mut Device),
) {
    let mut device = Device::new(doc, true);
    device.run(EDIT);
    assert_eq!(
        device
            .observer
            .as_ref()
            .unwrap()
            .stats(true)
            .anticipative_tracks,
        4,
        "{name}"
    );
    let before = device.hits();
    assert!(before > 0, "{name}");
    change(&mut device);
    device.run(BLOCKS - EDIT);

    let live = |delay: usize| {
        let mut live = Device::new(doc, false);
        live.run(EDIT + delay);
        change(&mut live);
        live.run(BLOCKS - EDIT - delay);
        live.pcm
    };
    let mut unchanged = Device::new(doc, false);
    unchanged.run(BLOCKS);
    assert!(live(0) != unchanged.pcm, "{name}: the change is audible");
    let delay = (0..=LEAD).find(|&delay| live(delay) == device.pcm);
    assert!(delay.is_some(), "{name}: no live graph sounds the same");
    assert_eq!(
        delay != Some(0),
        waits,
        "{name}: applied after {delay:?} blocks"
    );
}

#[test]
fn edits_that_keep_the_sound_wait_for_the_leads_and_match_the_live_graph() {
    let doc = song(|_| {});
    let louder = song(|manifest| manifest["tracks"][2]["volume"] = json!(0.7));
    sounds_like_a_live_graph("sound edit", &doc, true, |device| {
        let graph = device.graph(&louder);
        device
            .control
            .publish_edit(
                revision(1),
                graph,
                ndms_engine::GraphMap::in_place(&doc, &louder),
            )
            .unwrap();
    });
    let moved = song(|manifest| manifest["tracks"][1]["midiClips"] = notes(55));
    sounds_like_a_live_graph("note edit", &doc, true, |device| {
        let graph = device.graph(&moved);
        device
            .control
            .publish_edit(
                revision(1),
                graph,
                ndms_engine::GraphMap::in_place(&doc, &moved),
            )
            .unwrap();
    });
    sounds_like_a_live_graph("note preview", &doc, true, |device| {
        device
            .control
            .preview_midi(FIRST, MidiPreview::prepare(&moved, RATE.into()).unwrap())
            .unwrap();
        assert!(!device.control.midi_preview_rejected());
    });
}

#[test]
fn a_launched_slot_leaves_the_other_tracks_ahead_and_unchanged() {
    let doc = song(|_| {});
    let run = |ahead: bool| {
        let mut device = Device::new(&doc, ahead);
        device.run(EDIT);
        device.control.queue_slot(FIRST, 0, 0).unwrap();
        device.run(1);
        let outcome = device.control.poll_session_receipt().unwrap().outcome;
        assert!(matches!(
            outcome,
            SessionOutcome::SlotQueued { track: 0, .. }
        ));
        device.run(BLOCKS - EDIT - 1);
        (outcome, device)
    };
    let (expected, live) = run(false);
    let (outcome, device) = run(true);
    assert_eq!(outcome, expected);
    let left = |device: &Device| -> Vec<u32> {
        device.pcm.iter().map(|frame| frame[0].to_bits()).collect()
    };
    assert!(left(&live) == left(&device));
    assert!(live.pcm.iter().any(|frame| frame[0] != 0.0));
    let slot = |device: &Device| {
        device.pcm[(BLOCKS - 16) * BLOCK..]
            .iter()
            .any(|f| f[1] != 0.0)
    };
    assert!(slot(&live) && slot(&device));
    let stats = device.observer.as_ref().unwrap().stats(true);
    assert_eq!((stats.anticipative_tracks, stats.drop_ticks), (3, 0));
}

#[test]
fn a_track_that_returns_to_the_arrangement_renders_ahead_again() {
    // HybridBufferController.cpp:250 refuses a track only while its slot plays.
    let mut device = Device::new(&song(|_| {}), true);
    let ahead = |device: &Device| {
        let stats = device.observer.as_ref().unwrap().stats(true);
        assert_eq!(stats.drop_ticks, 0);
        stats.anticipative_tracks
    };
    device.run(EDIT);
    assert_eq!(ahead(&device), 4);
    device.control.queue_slot(FIRST, 0, 0).unwrap();
    device.run(EDIT);
    assert_eq!(ahead(&device), 3);
    device
        .control
        .return_track_to_arrangement(FIRST, 0)
        .unwrap();
    device.run(EDIT);
    assert_eq!(ahead(&device), 4);
}

#[test]
fn transport_changes_take_effect_in_the_callback_that_sees_them() {
    // The clip would go on reading its own cache of the disk.
    let doc = song(|manifest| manifest["tracks"].as_array_mut().unwrap().truncate(3));
    let mut live = Device::new(&doc, false);
    let mut device = Device::new(&doc, true);
    let mut both = |blocks: usize, change: fn(&mut Control)| {
        for one in [&mut live, &mut device] {
            change(&mut one.control);
            one.run(1);
        }
        assert_eq!(
            device.control.snapshot().position,
            live.control.snapshot().position
        );
        assert_eq!(
            device.control.snapshot().playing,
            live.control.snapshot().playing
        );
        let before = device.hits();
        for one in [&mut live, &mut device] {
            one.run(blocks - 1);
        }
        assert_eq!(
            device.control.snapshot().position,
            live.control.snapshot().position
        );
        let start = device.pcm.len() - blocks * BLOCK;
        let heard = |one: &Device| one.pcm[start..].iter().flatten().any(|v| v.abs() > 1e-3);
        assert_eq!(heard(&device), heard(&live));
        (device.hits() - before, heard(&device))
    };
    let (hits, heard) = both(EDIT, |_| {});
    assert!(hits > 0 && heard);
    // Eight blocks stay live after the seek. The look-ahead then resumes.
    let (hits, heard) = both(8, |control| control.seek(3001));
    assert!(hits == 0 && heard, "{hits} hits, heard {heard}");
    let (hits, heard) = both(EDIT, |_| {});
    assert!(hits > 0 && heard);
    let (hits, _) = both(400, Control::stop);
    assert_eq!(hits, 0);
    // No voice hangs after its track came back from ahead of the stop.
    let (hits, heard) = both(8, |_| {});
    assert!(hits == 0 && !heard, "a voice hangs after the stop");
    let (hits, heard) = both(EDIT, |control| {
        control.seek(0);
        control.play();
    });
    assert!(hits > 0 && heard);
    assert_eq!(device.observer.as_ref().unwrap().stats(true).drop_ticks, 0);
}
