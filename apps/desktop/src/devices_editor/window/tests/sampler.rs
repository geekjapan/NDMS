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

fn finish(test: &mut DesktopTest, error: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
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
fn f1136_sampler_oversize_and_invalid_file_drops_leave_the_project_untouched() {
    let mut test = window(false);
    let dir = tempfile::tempdir().unwrap();
    let before = test.session().stamp();
    let path = dir.path().join("invalid.wav");
    std::fs::write(&path, b"not audio").unwrap();
    drop_audio(&mut test, &path, false);
    finish(&mut test, true);
    assert_eq!(test.session().stamp(), before);
    let mut bytes = Vec::new();
    audio(0.5).write_wav_to(&mut bytes, 2).unwrap();
    let size = (ndms_project::PreparedAudio::MAX_VERIFIED_FRAMES as u32 + 1) * 8;
    bytes[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    bytes[40..44].copy_from_slice(&size.to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(u64::from(size) + 44)
        .unwrap();
    drop_audio(&mut test, &path, true);
    finish(&mut test, true);
    assert_eq!(test.session().stamp(), before);
    assert!(!test.session().can_undo());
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
