// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::tests::text_position;
use ndms_instruments::{SamplerPlayback, SamplerProgram};
use ndms_media::Audio;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::SampleInstrumentKind;
use std::path::Path;

fn window(nested: bool) -> DesktopTest {
    let mut doc = project();
    let instrument = if nested {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument: Child {
                kind: 1,
                ..Default::default()
            },
            trigger: 36,
            ..Default::default()
        });
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            name: "Percussion".into(),
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Default::default()
            },
            ..Default::default()
        });
        let (staged, state) = doc.with_plugin_state(&rack.encode().unwrap()).unwrap();
        doc = staged;
        json!({"kind":3, "state":state})
    } else {
        json!({"kind":1})
    };
    let mut manifest = doc.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":1, "name":"Drop", "instrument":instrument,
        "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
        "notes":[{"pitch":if nested {36} else {60},"start":0,"length":1,"velocity":0.8}]}]
    }));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    if nested {
        test.open_control("Instrument Rack");
        test.open_control("Percussion");
        test.open_control("Drum Rack: Dedicated device editor");
        test.until_visible("Dock device editor");
        test.open_control("Chain");
        test.open_control("Sampler: Device parameters");
        test.open_control("Dedicated device editor");
    } else {
        test.open_control("Sampler: Open this device in a separate window");
    }
    test.until_visible("Sample");
    test
}

fn drop_audio(test: &mut DesktopTest, path: &Path, browser: bool) {
    test.frame(vec![]);
    let pos = text_position(&test.shapes, "Sample");
    if browser {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        egui::DragAndDrop::set_payload(&test.ctx, crate::browser::BrowserAudio(path.into()));
        assert!(
            test.frame(vec![Event::PointerMoved(pos), button(true)])
                .1
                .is_empty()
        );
        assert!(test.frame(vec![button(false)]).1.is_empty());
        assert!(!egui::DragAndDrop::has_payload_of_type::<
            crate::browser::BrowserAudio,
        >(&test.ctx));
    } else {
        let file = egui::DroppedFile {
            path: Some(path.into()),
            ..Default::default()
        };
        assert!(
            test.frame_with_drops(vec![Event::PointerMoved(pos)], vec![file])
                .1
                .is_empty()
        );
    }
    test.app.tick_card_job(&test.ctx);
}

/// DeviceChainView.Drop.cs:108 and DeviceInsertService.cs:399-411.
#[test]
fn f0897_a_file_dropped_beside_the_cards_goes_to_the_track_instrument() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Beside.wav");
    audio(0.5).write_wav(&path).unwrap();
    for kind in [1, 4] {
        let doc = project();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type":1, "name":"Drop", "instrument":{"kind":kind}
        }));
        let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
        let track = test.session().track_id(2).unwrap();
        test.dispatch(vec![Action::SelectTrack(track)]);
        test.frame(vec![]);
        test.frame(vec![]);
        let before = test.session().document().manifest().clone();
        let dock = egui::Id::new("palette-device-dock");
        let (_, bounds): (u64, Rect) = test.ctx.data(|data| data.get_temp(dock)).unwrap();
        let pos = bounds.right_center() - egui::vec2(24., 0.);
        let file = egui::DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        };
        test.frame_with_drops(vec![Event::PointerMoved(pos)], vec![file]);
        test.app.tick_card_job(&test.ctx);
        finish(&mut test, false);
        let session = test.session();
        if kind == 1 {
            let sampler = &session.document().manifest()["tracks"][2]["instrument"]["sampler"];
            assert!(
                sampler["sample"]
                    .as_str()
                    .is_some_and(|sample| !sample.is_empty())
            );
        } else {
            let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
            assert_eq!(session.rack_state(rack).unwrap().chains.len(), 1);
        }
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().document().manifest(), &before);
    }
}

fn finish(test: &mut DesktopTest, error: bool) {
    finish_within(test, error, 10);
}

fn finish_within(test: &mut DesktopTest, error: bool, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while test.app.card_job.is_some() {
        assert!(Instant::now() < deadline);
        test.app.tick_card_job(&test.ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let notice = test.app.notice.take().expect("Sampler assignment status");
    assert_eq!(notice.error, error, "{}", notice.message);
}

fn audio(level: f32) -> Audio {
    Audio {
        sample_rate: 44_100,
        frames: (0..4800)
            .map(|i| [if i % 40 < 20 { level } else { -level }, -level / 2.])
            .collect(),
    }
}

fn play(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let output = ndms_engine::Renderer::prepare(document, 48000)
        .unwrap()
        .render(4096, 128)
        .unwrap()
        .frames;
    assert!(output.iter().flatten().any(|value| value.abs() > 1e-5));
    output
}

#[test]
fn f1136_sampler_browser_and_os_drop_replace_the_source_in_one_edit() {
    for nested in [false, true] {
        let mut test = window(nested);
        let dir = tempfile::tempdir().unwrap();
        let track = test.session().track_id(2).unwrap();
        let device = test
            .session()
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut previous = None;
        for (browser, level) in [(true, 0.7), (false, -0.3)] {
            let path = dir.path().join("Private_F#3.wav");
            audio(level).write_wav(&path).unwrap();
            let before = test.session().stamp();
            drop_audio(&mut test, &path, browser);
            finish(&mut test, false);
            assert_eq!(test.session().stamp().revision, before.revision + 1);
            std::fs::remove_file(&path).unwrap();
            assert!(
                !test
                    .session()
                    .document()
                    .manifest()
                    .to_string()
                    .contains("Private_F")
            );
            test.until_visible("Zoom in");
            if nested {
                let rack = test.session().rack_state(device).unwrap();
                let drum = rack.chains[0].instrument.payload.rack().unwrap();
                let sample = drum.chains[0].sampler.as_ref().unwrap();
                assert_eq!((sample.frames, sample.channels, sample.root), (4800, 2, 60));
                assert_eq!(&sample.samples[..2], &[level, -level / 2.]);
            } else {
                let sample = test
                    .session()
                    .sample_instrument_info(track, SampleInstrumentKind::Sampler)
                    .unwrap()
                    .unwrap();
                assert_eq!((sample.frames, sample.channels, sample.root), (4800, 2, 60));
                if !browser {
                    let (program, controls) = test.session().sampler_editor_program(track).unwrap();
                    assert_eq!(program.playback, SamplerPlayback::Stretch);
                    assert_eq!(program.source_bpm, 0.);
                    assert!(program.cuts().is_empty() && program.warp_markers().is_empty());
                    assert_eq!(controls[7], 0.5);
                }
            }
            let pcm = play(test.session().document());
            if let Some(previous) = previous.take() {
                assert!(pcm != previous);
                let session = &mut test.app.workspace.as_mut().unwrap().session;
                session.undo(session.stamp()).unwrap();
                assert!(play(session.document()) == previous);
                session.redo(session.stamp()).unwrap();
                assert!(play(session.document()) == pcm);
                let bundle = dir.path().join("dropped.nota");
                ndms_storage::save_as(session.document(), &bundle).unwrap();
                assert!(play(&ProjectDocument::open(&bundle).unwrap()) == pcm);
            } else {
                if !nested {
                    let session = &mut test.app.workspace.as_mut().unwrap().session;
                    let mut program = SamplerProgram::default();
                    program.playback = SamplerPlayback::Sync;
                    program.source_bpm = 120.;
                    program.set_cuts(vec![400]);
                    program.set_warp_markers(vec![[0., 0.], [4800., 0.2]]);
                    session
                        .apply(
                            session.stamp(),
                            &[
                                Command::SetSamplerProgram { device, program },
                                Command::SetDeviceParameter {
                                    device,
                                    index: 7,
                                    value: 0.5,
                                },
                            ],
                        )
                        .unwrap();
                }
                previous = Some(play(test.session().document()));
            }
        }
    }
}

#[test]
fn f1136_sampler_takes_a_file_of_any_length_and_ignores_an_invalid_one() {
    let mut test = window(false);
    let dir = tempfile::tempdir().unwrap();
    let before = test.session().stamp();
    let path = dir.path().join("invalid.wav");
    std::fs::write(&path, b"not audio").unwrap();
    drop_audio(&mut test, &path, false);
    finish(&mut test, true);
    assert_eq!(test.session().stamp(), before);
    assert!(!test.session().can_undo());

    // decodeAudioFile has no limit (AudioFile.cpp:28). NDMS once stopped at 16,000,000 frames.
    let frames = 16_000_001_u32;
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    bytes[4..8].copy_from_slice(&(frames + 37).to_le_bytes());
    bytes.extend(48_000_u32.to_le_bytes());
    bytes.extend(48_000_u32.to_le_bytes());
    bytes.extend(b"\x01\0\x08\0data");
    bytes.extend(frames.to_le_bytes());
    bytes.resize(bytes.len() + frames as usize, 128);
    // 8-bit samples of 0.5 at the very end, and the padding byte.
    let tail = bytes.len() - 100;
    bytes[tail..].fill(192);
    bytes.push(0);
    std::fs::write(&path, bytes).unwrap();
    drop_audio(&mut test, &path, true);
    // An unoptimized build decodes, hashes and stages five minutes of audio here.
    finish_within(&mut test, false, 120);
    let track = test.session().track_id(2).unwrap();
    let check = |session: &ndms_session::ProjectSession| {
        let kind = ndms_session::SampleInstrumentKind::Sampler;
        let info = session
            .sample_instrument_info(track, kind)
            .unwrap()
            .unwrap();
        assert_eq!((info.frames, info.channels), (frames as usize, 1));
    };
    check(test.session());
    let saved = dir.path().join("long.nota");
    ndms_storage::save_as(test.session().document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    let reference = &reopened.manifest()["tracks"][2]["instrument"]["sampler"]["sample"];
    let file = reopened
        .resolve_sample(reference.as_str().unwrap())
        .unwrap();
    let audio = Audio::read(&file).unwrap();
    assert_eq!(audio.frames.len(), frames as usize);
    assert_eq!(
        audio.frames[frames as usize - 101..][..2],
        [[0.; 2], [0.5; 2]]
    );
}

#[test]
fn f1136_sampler_ignores_ambiguous_drops_and_rejects_a_stale_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Stereo.wav");
    audio(0.5).write_wav(&path).unwrap();
    let mut test = window(false);
    test.frame(vec![]);
    let pos = text_position(&test.shapes, "Sample");
    let file = egui::DroppedFile {
        path: Some(path),
        ..Default::default()
    };
    let before = test.session().stamp();
    for (point, files) in [
        (egui::pos2(1., 1.), vec![file.clone()]),
        (pos, vec![file.clone(), file.clone()]),
    ] {
        test.frame_with_drops(vec![Event::PointerMoved(point)], files);
        test.app.tick_card_job(&test.ctx);
        assert!(test.app.card_job.is_none());
        assert_eq!(test.session().stamp(), before);
    }
    test.frame_with_drops(vec![Event::PointerMoved(pos)], vec![file]);
    let session = &mut test.app.workspace.as_mut().unwrap().session;
    session
        .apply(before, &[Command::SetTempo { bpm: 99. }])
        .unwrap();
    let changed = session.stamp();
    test.app.tick_card_job(&test.ctx);
    finish(&mut test, true);
    assert_eq!(test.session().stamp(), changed);
    let track = test.session().track_id(2).unwrap();
    assert!(
        test.session()
            .sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap()
            .is_none()
    );
}
