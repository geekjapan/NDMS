// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    thread,
    time::{Duration, Instant},
};

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, Recorder, RecordingConfig, Source, TakePreview, WaveChannel,
    open_arrangement_with_midi_previews, open_with_take_preview,
};

fn config() -> RecordingConfig {
    RecordingConfig {
        generation: 4,
        sample_rate: 48_000,
        start_frame: 0,
        punch_in: Some(64),
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: Vec::new(),
        session_slots: false,
        audio_queue_frames: 256,
        event_queue_capacity: 256,
    }
}

fn await_preview(recorder: &Recorder, ready: impl Fn(&TakePreview) -> bool) -> TakePreview {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(preview) = recorder.take_preview().filter(&ready) {
            return preview;
        }
        assert!(
            Instant::now() < deadline,
            "the journal writer did not publish the preview"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn mono_take_preview_grows_and_preserves_only_recorded_channel_peaks() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = config();
    config.audio.push(AudioRoute {
        track: 3,
        channels: 1,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open_with_take_preview(temp.path(), config, None).unwrap();
    let capture = &mut stream.audio[0];
    assert_eq!(capture.push(4, 0, &[[0.99, 0.99]; 64]), 0);
    assert_eq!(capture.push(4, 64, &[[0.125, 0.99]; 8]), 8);
    let preview = await_preview(&recorder, |value| !value.peaks().is_empty());
    assert_eq!(preview.peaks(), &[0.125; 8]);

    assert_eq!(capture.push(4, 72, &[[-0.75, 0.99]; 112]), 112);
    let preview = await_preview(&recorder, |value| value.peaks().contains(&0.75));
    assert!(preview.peaks().len() <= 48);
    assert_eq!(preview.peaks().first(), Some(&0.125));
    assert_eq!(preview.peaks().last(), Some(&0.75));
    assert!(preview.notes().is_empty());
    assert_eq!(recorder.finish(184).unwrap().takes()[0].audio.len(), 1);
}

#[test]
fn native_midi_preview_releases_only_matching_keys_and_channels() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = config();
    config.midi.push(MidiRoute {
        track: 2,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open_with_take_preview(temp.path(), config, None).unwrap();
    let event = |channel, kind| MidiEvent {
        frame_offset: 0,
        track: 2,
        role: 0,
        channel,
        kind,
    };
    let on = |channel, pitch| {
        event(
            channel,
            MidiEventKind::NoteOn {
                note_id: 0,
                pitch,
                velocity: 0.8,
            },
        )
    };
    let off = |channel, pitch| {
        event(
            channel,
            MidiEventKind::NoteOff {
                note_id: 0,
                pitch,
                velocity: 0,
            },
        )
    };
    let c4 = on(0, 60);
    assert_eq!(stream.midi.push(4, 63, &[c4]), 0);
    assert_eq!(
        stream.midi.push(
            4,
            64,
            &[MidiEvent { track: 3, ..c4 }, c4, on(1, 60), on(0, 64)]
        ),
        3
    );
    let preview = await_preview(&recorder, |value| value.notes().len() == 3);
    let key_states = |preview: &TakePreview| {
        preview
            .notes()
            .iter()
            .map(|note| (note.pitch, note.start, note.end))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        key_states(&preview),
        [(60, 64, None), (60, 64, None), (64, 64, None)]
    );

    assert_eq!(stream.midi.push(4, 96, &[off(0, 60)]), 1);
    let preview = await_preview(&recorder, |value| {
        value.notes().iter().any(|note| note.end.is_some())
    });
    assert_eq!(
        key_states(&preview),
        [(60, 64, Some(96)), (60, 64, None), (64, 64, None)]
    );

    assert_eq!(stream.midi.push(4, 104, &[on(0, 64)]), 1);
    assert_eq!(
        stream
            .midi
            .push(4, 112, &[event(1, MidiEventKind::AllNotesOff)]),
        1
    );
    let preview = await_preview(&recorder, |value| {
        value.notes().iter().any(|note| note.end == Some(112))
    });
    assert_eq!(
        key_states(&preview),
        [
            (60, 64, Some(96)),
            (60, 64, Some(112)),
            (64, 64, Some(104)),
            (64, 104, None)
        ]
    );

    assert_eq!(
        stream.midi.push(
            4,
            120,
            &[event(
                0,
                MidiEventKind::ControlChange {
                    controller: 120,
                    value: 0
                }
            )]
        ),
        1
    );
    let preview = await_preview(&recorder, |value| {
        value.notes().iter().any(|note| note.end == Some(120))
    });
    assert_eq!(
        key_states(&preview),
        [
            (60, 64, Some(96)),
            (60, 64, Some(112)),
            (64, 64, Some(104)),
            (64, 104, Some(120))
        ]
    );
    assert!(preview.peaks().is_empty());
    assert_eq!(recorder.finish(128).unwrap().takes().len(), 1);
}

/// Nota's audioRecordPeaksRange test keeps left 0.8 and right 0.2 apart (EngineRecordingAudio.cpp
/// 768-787). The lanes here are not in track order, and one track records MIDI.
#[test]
fn arrangement_audio_previews_keep_the_channels_of_each_track_apart() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = config();
    for (track, channels) in [(5, 2), (1, 1)] {
        config.audio.push(AudioRoute {
            track,
            channels,
            source: Source::Internal,
        });
    }
    config.midi.push(MidiRoute {
        track: 3,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) =
        open_arrangement_with_midi_previews(temp.path(), config, None, None).unwrap();
    let [stereo, mono] = &mut stream.audio[..] else {
        panic!("one queue for each audio track");
    };
    // Frames before the punch-in at 64 are not part of the take.
    stereo.push(4, 0, &[[0.99; 2]; 64]);
    assert_eq!(stereo.push(4, 64, &[[0.8, -0.2]; 128]), 128);
    assert_eq!(mono.push(4, 64, &[[0.5, 0.9]; 64]), 64);
    let deadline = Instant::now() + Duration::from_secs(5);
    let previews = loop {
        let previews = recorder.take_previews().unwrap_or_default();
        let ends: Vec<_> = previews.iter().map(TakePreview::wave_end).collect();
        if ends == [Some(128), None, Some(192)] {
            break previews;
        }
        assert!(Instant::now() < deadline, "{ends:?}");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        previews.iter().map(TakePreview::track).collect::<Vec<_>>(),
        [1, 3, 5]
    );
    let [mono, _, stereo] = &previews[..] else {
        panic!("three previews");
    };
    assert!(stereo.is_stereo() && !mono.is_stereo());
    let levels = |channel| stereo.levels(channel, 0..192, 64..192).unwrap();
    assert_eq!(levels(WaveChannel::Left), [0.8; 2]);
    assert_eq!(levels(WaveChannel::Right), [-0.2; 2]);
    assert!((levels(WaveChannel::Mix)[1] - 0.3).abs() < 1e-6);
    assert_eq!(
        mono.levels(WaveChannel::Mix, 64..128, 64..192),
        Some([0.5; 2])
    );
    assert_eq!(mono.levels(WaveChannel::Mix, 0..64, 0..192), None);
    assert!(stereo.peaks().is_empty() && stereo.notes().is_empty());
    assert_eq!(recorder.finish(192).unwrap().takes()[0].audio.len(), 2);
}
