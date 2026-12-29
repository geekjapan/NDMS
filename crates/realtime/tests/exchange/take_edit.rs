// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 publishes an edited graph under a running take and follows tracks by ID.

use super::*;
use ndms_engine::{SlotCapture, TrackMap};
use ndms_realtime::{AudioEndpoint, BusCapture, Control, SessionEvent, SessionPass};

const BLOCK: usize = 96;
const START: u64 = 4_800;

struct Material {
    directory: std::path::PathBuf,
    document: ProjectDocument,
    path: std::path::PathBuf,
}

impl Drop for Material {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Every frame has its own value, so a moved, repeated or missing frame shows.
fn material(name: &str) -> Material {
    let directory =
        std::env::temp_dir().join(format!("ndms-take-edit-{name}-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    let path = directory.join("ramp.wav");
    let mut pcm = silent().render(96_000, 256).unwrap();
    for (frame, channels) in pcm.frames.iter_mut().enumerate() {
        *channels = [
            (1 + frame) as f32 / 131_072.,
            -((1 + frame) as f32) / 262_144.,
        ];
    }
    pcm.write_wav(&path).unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(&directory, &path)
        .unwrap();
    Material {
        directory,
        document,
        path,
    }
}

impl Material {
    /// One audio track per gain. The gain identifies the track in a captured frame.
    fn tracks(&self, gains: &[f32]) -> Vec<serde_json::Value> {
        gains
            .iter()
            .map(|gain| {
                json!({"type": 0, "volume": gain, "audioClips": [{
                    "startBeat": 0, "sample": self.path, "lengthFrames": 96_000
                }]})
            })
            .collect()
    }

    fn renderer(&self, tracks: Vec<serde_json::Value>) -> Renderer {
        let document = self
            .document
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 1,
                "transport": {"bpm": 120},
                "session": {"launchQuant": 0.01},
                "tracks": tracks
            }))
            .unwrap();
        Renderer::prepare(&document, RATE).unwrap()
    }

    fn gains(&self, gains: &[f32]) -> Renderer {
        self.renderer(self.tracks(gains))
    }
}

struct Take {
    control: Control,
    audio: AudioEndpoint,
    bus: BusCapture,
    // Dropping the pass closes it.
    pass: SessionPass,
}

impl Take {
    fn start(renderer: Renderer, source: NodeId) -> Self {
        let (mut control, mut audio) = connect(renderer, FIRST);
        control.seek(START);
        control.play();
        audio.process(&mut [[0.; 2]; BLOCK]);
        let take = control
            .arm_rolling_take(
                FIRST,
                Some((source, 1 << 16)),
                None,
                Box::new(|frame| frame.is_some()),
                true,
            )
            .unwrap();
        Self {
            control,
            audio,
            bus: take.bus.unwrap(),
            pass: take.session.unwrap(),
        }
    }

    fn run(&mut self, blocks: usize) {
        for _ in 0..blocks {
            let mut block = [[0.; 2]; BLOCK];
            assert_eq!(memory_operations(|| self.audio.process(&mut block)), (0, 0));
        }
    }

    fn recorded(&mut self) -> Vec<[f32; 2]> {
        let mut pcm = vec![[0.; 2]; self.bus.available_frames()];
        self.bus.read(&mut pcm);
        assert_eq!(self.bus.dropped_frames(), 0);
        pcm
    }

    fn events(&mut self) -> Vec<SessionEvent> {
        std::iter::from_fn(|| self.control.poll_session_event()).collect()
    }
}

fn carried(next: GraphStamp, frame: u64) -> SessionEventKind {
    SessionEventKind::TakeCarried { next, frame }
}

#[test]
fn every_kind_of_edit_leaves_the_same_recorded_samples_as_an_unedited_take() {
    let material = material("kinds");
    let mut plain = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    plain.run(12);
    let expected = plain.recorded();
    assert_eq!(expected.len(), 12 * BLOCK);
    let position = plain.control.snapshot().session_recording_position;
    assert_eq!(
        position.map(|(_, frame)| frame),
        Some(START + 13 * BLOCK as u64)
    );

    type Publish = fn(&mut Control, GraphStamp, Renderer) -> Result<(), PublishError>;
    let kinds: [(&str, Publish); 6] = [
        ("replace", Control::publish),
        ("routing", Control::publish_routing_edit),
        ("gates", Control::publish_session_gates),
        ("notes", Control::publish_midi_notes),
        ("external", Control::publish_external_routes),
        ("sound", |control, stamp, renderer| {
            control.publish_sound_edit(stamp, renderer, None)
        }),
    ];
    for (name, publish) in kinds {
        let mut take = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
        take.run(3);
        for edit in 1..=3 {
            take.control
                .carry_take(revision(edit), TrackMap::new(&["a", "b"], &["a", "b"]));
            publish(
                &mut take.control,
                revision(edit),
                material.gains(&[0.5 / edit as f32, 1.0]),
            )
            .unwrap();
            // The recorder keeps reading while the callback still plays the outgoing graph.
            assert_eq!(take.bus.fault(), None, "{name}");
            take.run(3);
        }
        assert_eq!(take.bus.fault(), None, "{name}");
        assert_eq!(take.recorded(), expected, "{name}");
        assert_eq!(
            take.control.snapshot().session_recording_position,
            Some((take.pass.id(), START + 13 * BLOCK as u64)),
            "{name}"
        );
        let events = take.events();
        assert!(events.iter().all(|event| event.stamp == FIRST), "{name}");
        assert!(matches!(
            events[0].kind,
            SessionEventKind::PassStarted { .. }
        ));
        assert_eq!(
            events[1..]
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>(),
            [4, 7, 10]
                .iter()
                .zip(1..)
                .map(|(&blocks, edit)| carried(revision(edit), START + blocks * BLOCK as u64))
                .collect::<Vec<_>>(),
            "{name}"
        );
    }
}

#[test]
fn a_recorded_track_is_followed_when_tracks_are_added_removed_and_reordered() {
    let material = material("order");
    let gains = [0.25, 1.0, 0.75];
    let mut plain = Take::start(material.gains(&gains), NodeId::Track(1));
    plain.run(12);
    let expected = plain.recorded();

    let mut take = Take::start(material.gains(&gains), NodeId::Track(1));
    take.run(3);
    // Move the source to the end, then insert a track before it, then remove the first two.
    // The last two edits reach the same callback.
    take.control.carry_take(
        revision(1),
        TrackMap::new(&["a", "b", "c"], &["a", "c", "b"]),
    );
    take.control
        .publish(revision(1), material.gains(&[0.25, 0.75, 1.0]))
        .unwrap();
    take.run(3);
    take.control.carry_take(
        revision(2),
        TrackMap::new(&["a", "c", "b"], &["new", "a", "c", "b"]),
    );
    take.control
        .publish(revision(2), material.gains(&[0.1, 0.25, 0.75, 1.0]))
        .unwrap();
    take.control.carry_take(
        revision(3),
        TrackMap::new(&["new", "a", "c", "b"], &["c", "b"]),
    );
    take.control
        .publish(revision(3), material.gains(&[0.75, 1.0]))
        .unwrap();
    take.run(6);
    assert_eq!(take.control.snapshot().stamp, revision(3));
    assert_eq!(take.bus.fault(), None);
    assert_eq!(take.recorded(), expected);
}

#[test]
fn a_removed_source_records_silence_until_it_comes_back() {
    // Nota ea4778c2 stops feeding the lane of a deleted source and keeps the take running
    // (RenderMainAudio.cpp:105). Silence keeps later frames at the time they were heard.
    let material = material("removed");
    let mut plain = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    plain.run(12);
    let mut expected = plain.recorded();

    let mut take = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    take.run(4);
    assert_eq!(take.bus.silent_frames(), 0);
    take.control
        .carry_take(revision(1), TrackMap::new(&["a", "b"], &["a"]));
    take.control
        .publish(revision(1), material.gains(&[0.5]))
        .unwrap();
    take.run(4);
    assert_eq!(take.bus.fault(), None);
    assert_eq!(take.bus.silent_frames(), 4 * BLOCK as u64);
    assert_eq!(
        take.control.snapshot().session_recording_position,
        Some((take.pass.id(), START + 9 * BLOCK as u64))
    );
    // The map from the previous graph knows nothing about the restored track.
    take.control
        .carry_take(revision(2), TrackMap::new(&["a"], &["b", "a"]));
    take.control.set_take_source(revision(2), 0);
    take.control
        .publish(revision(2), material.gains(&[1.0, 0.5]))
        .unwrap();
    take.run(4);
    assert_eq!(take.bus.fault(), None);
    assert_eq!(take.bus.silent_frames(), 0);
    expected[4 * BLOCK..8 * BLOCK].fill([0.; 2]);
    assert_eq!(take.recorded(), expected);
}

#[test]
fn an_edit_published_before_the_first_recorded_block_does_not_reject_the_take() {
    let material = material("armed");
    let mut plain = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    plain.run(6);
    let expected = plain.recorded();

    let mut take = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    take.control
        .carry_take(revision(1), TrackMap::new(&["a", "b"], &["b", "a"]));
    take.control
        .publish(revision(1), material.gains(&[1.0, 0.5]))
        .unwrap();
    take.run(6);
    assert_eq!(take.bus.fault(), None);
    assert_eq!(take.recorded(), expected);
    // The new track order arrives before the pass that already uses it.
    let events = take.events();
    assert!(events.iter().all(|event| event.stamp == FIRST));
    assert!(matches!(events[..], [order, start]
        if order.kind == carried(revision(1), START + BLOCK as u64)
            && matches!(start.kind, SessionEventKind::PassStarted { request, clock }
                if request == take.pass.id() && clock.frame == START + BLOCK as u64)));
}

#[test]
fn a_carried_pass_reports_the_slots_the_next_graph_does_not_continue() {
    let material = material("slots");
    let tracks = |slot: bool| {
        let mut tracks = material.tracks(&[0.5, 1.0]);
        if slot {
            tracks[0]["sessionSlots"] = json!([{
                "scene": 0, "lengthBeats": 4, "loop": true,
                "audio": {"sample": material.path, "lengthFrames": 96_000}
            }]);
        }
        tracks
    };
    let (mut control, mut audio) = connect(material.renderer(tracks(true)), FIRST);
    control.seek(START);
    control.play();
    control.queue_slot_immediate(FIRST, 0, 0).unwrap();
    audio.process(&mut [[0.; 2]; BLOCK]);
    while control.poll_session_event().is_some() {}
    let take = control
        .arm_rolling_take(
            FIRST,
            Some((NodeId::Track(1), 1 << 16)),
            None,
            Box::new(|frame| frame.is_some()),
            true,
        )
        .unwrap();
    let mut take = Take {
        control,
        audio,
        bus: take.bus.unwrap(),
        pass: take.session.unwrap(),
    };
    take.run(2);
    take.control
        .carry_take(revision(1), TrackMap::new(&["a", "b"], &["a", "b"]));
    take.control
        .publish_routing_edit(revision(1), material.renderer(tracks(false)))
        .unwrap();
    take.run(2);
    let edited = START + 3 * BLOCK as u64;
    let events = take.events();
    assert_eq!(
        events[1..]
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        [
            SessionEventKind::Transition(SessionTransition {
                track: 0,
                scene: 0,
                frame: START + BLOCK as u64,
                started: true,
                capture: match events[1].kind {
                    SessionEventKind::Transition(change) => change.capture,
                    _ => Some(SlotCapture::new(0., 1.)),
                },
            }),
            SessionEventKind::Transition(SessionTransition {
                track: 0,
                scene: 0,
                frame: edited,
                started: false,
                capture: None,
            }),
            carried(revision(1), edited),
        ]
    );
    assert_eq!(take.recorded().len(), 4 * BLOCK);
}

#[test]
fn a_publication_that_does_not_carry_still_ends_the_take() {
    let material = material("ends");
    let mut take = Take::start(material.gains(&[0.5, 1.0]), NodeId::Track(1));
    take.run(2);
    // A mapping belongs to one publication.
    take.control
        .carry_take(revision(1), TrackMap::new(&["a", "b"], &["a", "b"]));
    take.control
        .publish(revision(1), material.gains(&[0.5, 1.0]))
        .unwrap();
    take.run(1);
    take.control
        .publish(revision(2), material.gains(&[0.5, 1.0]))
        .unwrap();
    take.run(1);
    assert_eq!(take.bus.fault(), Some(BusCaptureFault::GraphChanged));
    assert_eq!(take.recorded().len(), 3 * BLOCK);
    assert!(matches!(
        take.events().last().unwrap().kind,
        SessionEventKind::GraphReplaced { next, .. } if next == revision(2)
    ));
    assert_eq!(take.control.snapshot().session_recording_position, None);
}

#[test]
fn a_playing_slot_and_its_queued_launch_follow_a_moved_track() {
    let material = material("moved-slot");
    let looped = |scene: usize, beats: f64| {
        json!({"scene": scene, "quant": 0.25, "lengthBeats": beats, "loop": true,
            "audio": {"sample": material.path, "lengthFrames": 96_000}})
    };
    let tracks = |order: &[&str]| {
        let mut tracks = material.tracks(&vec![0.25; order.len()]);
        for (track, name) in tracks.iter_mut().zip(order) {
            if *name == "slots" {
                track["volume"] = json!(1.0);
                track["sessionSlots"] = json!([looped(0, 0.05), looped(1, 0.03)]);
            }
        }
        material
            .document
            .with_manifest(json!({
                "formatVersion": 39, "sceneCount": 2, "transport": {"bpm": 120},
                "session": {"launchQuant": 0.25}, "tracks": tracks
            }))
            .map(|document| Renderer::prepare(&document, RATE).unwrap())
            .unwrap()
    };
    let start = |order: &[&str]| {
        let source = order.iter().position(|name| *name == "slots").unwrap();
        let (mut control, mut audio) = connect(tracks(order), FIRST);
        control.seek(START);
        control.play();
        control.queue_slot_immediate(FIRST, source, 0).unwrap();
        audio.process(&mut [[0.; 2]; BLOCK]);
        let take = control
            .arm_rolling_take(
                FIRST,
                Some((NodeId::Track(source), 1 << 16)),
                None,
                Box::new(|frame| frame.is_some()),
                true,
            )
            .unwrap();
        // Beat 0.25 falls between the two edits.
        control.queue_slot(FIRST, source, 1).unwrap();
        while control.poll_session_event().is_some() {}
        Take {
            control,
            audio,
            bus: take.bus.unwrap(),
            pass: take.session.unwrap(),
        }
    };
    let blocks = 3 * RATE as usize / 8 / BLOCK;
    let first = ["other", "slots"];
    let mut plain = start(&first);
    plain.run(blocks);
    let expected = plain.recorded();
    let launches = |events: Vec<SessionEvent>| -> Vec<_> {
        (events.iter())
            .filter_map(|event| match event.kind {
                SessionEventKind::Transition(change) => {
                    Some((change.scene, change.started, change.frame, change.capture))
                }
                _ => None,
            })
            .collect()
    };
    let expected_launches = launches(plain.events());
    assert!(
        expected_launches
            .iter()
            .any(|launch| launch.0 == 1 && launch.1),
        "{expected_launches:?}"
    );

    let mut take = start(&first);
    let mut previous = first.to_vec();
    take.run(7);
    let orders: [&[&str]; 2] = [&["slots", "new", "other"], &["new", "slots"]];
    for (order, edit) in orders.into_iter().zip(1..) {
        take.control
            .carry_take(revision(edit), TrackMap::new(&previous, order));
        take.control.publish(revision(edit), tracks(order)).unwrap();
        previous = order.to_vec();
        take.run((blocks - 7) / 2);
    }
    take.run(blocks - 7 - (blocks - 7) / 2 * 2);
    assert_eq!(take.bus.fault(), None);
    let recorded = take.recorded();
    assert_eq!(recorded.len(), expected.len());
    let moved = recorded.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(moved, None, "the first different frame");
    assert_eq!(launches(take.events()), expected_launches);
}
