// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{SamplerLoopMode, SamplerPlayback, SamplerProgram, SamplerSlicePolicy};
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::SampleInstrumentKind;
use serde_json::json;

use super::*;

fn session() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":1,"sampler":{"params":[0.7]}},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
                    "notes":[{"pitch":43,"start":0,"length":1,"velocity":0.8}]}]}]
            }))
            .unwrap(),
    )
}

fn source(session: &mut ProjectSession, level: f32, root: u8) -> std::path::PathBuf {
    let audio = Audio {
        sample_rate: 44_100,
        frames: (0..22_050)
            .map(|i| [((i % 73) as f32 - 36.0) / 50.0 * level, -0.25 * level])
            .collect(),
    };
    let asset = PreparedAudio::stage(Arc::new(audio), 2).unwrap();
    let staged = asset.path().to_owned();
    session
        .apply(
            session.stamp(),
            &[Command::load_instrument_sample(
                session.track_id(0).unwrap(),
                SampleInstrumentKind::Sampler,
                asset,
                root,
                "Sample 8".into(),
            )],
        )
        .unwrap();
    staged
}

fn program(session: &mut ProjectSession, sliced: bool) {
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut program = SamplerProgram::default();
    program.first_note = 43;
    program.sliced = sliced;
    program.playback = SamplerPlayback::Sync;
    program.warp_mode = 1;
    program.formant = -3.5;
    program.source_bpm = 120.;
    program.voice_limit = 3;
    program.policy = SamplerSlicePolicy::Gate;
    program.loop_mode = SamplerLoopMode::PingPong;
    program.fade_in = 0.01;
    program.fade_out = 0.03;
    program.set_cuts(vec![8000, -12000]);
    program.set_warp_markers(vec![[0., 0.], [11025., 0.55], [22050., 1.]]);
    session
        .apply(
            session.stamp(),
            &[
                Command::SetSamplerProgram { device, program },
                Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.63,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 4,
                    value: 0.04,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 7,
                    value: 0.5,
                },
            ],
        )
        .unwrap();
}

fn play(session: &ProjectSession) -> Vec<[f32; 2]> {
    let pcm = ndms_engine::Renderer::prepare(session.document(), 48_000)
        .unwrap()
        .render(16_384, 128)
        .unwrap()
        .frames;
    assert!(pcm.iter().flatten().all(|v| v.is_finite()));
    assert!(pcm.iter().flatten().any(|v| v.abs() > 1e-5));
    pcm
}

fn capture(session: &mut ProjectSession, path: &Path) -> Result<Preset, String> {
    let track = session.track_id(0).unwrap();
    let mut browser = PresetState {
        capture: Some(Capture {
            stamp: session.stamp(),
            track,
            device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            name: "Sample test".into(),
        }),
        ..Default::default()
    };
    let mut settings = Preferences::load(path)?;
    assert_eq!(browser.pump(session, &mut settings.presets)?, (false, true));
    settings.save(path)?;
    Ok(Preferences::load(path)?.presets.pop().unwrap())
}

fn apply(session: &mut ProjectSession, preset: &Preset) {
    let track = session.track_id(0).unwrap();
    let device = devices(session, track).pop().unwrap();
    let mut browser = PresetState {
        apply: Some(PendingApply {
            stamp: session.stamp(),
            commands: device.commands(preset).unwrap(),
            usage: None,
        }),
        ..Default::default()
    };
    assert_eq!(browser.pump(session, &mut vec![]), Ok((true, false)));
}

#[test]
fn f1136_sampler_preset_replaces_audio_and_program_after_the_original_disappears() {
    for sliced in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let mut original = session();
        let staged = source(&mut original, 1., 43);
        program(&mut original, sliced);
        let track = original.track_id(0).unwrap();
        let expected = original.sampler_editor_program(track).unwrap();
        let info = original
            .sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap()
            .unwrap();
        assert!(info.loop_enabled);
        let pcm = play(&original);
        let saved = capture(&mut original, &path).unwrap();
        drop(original);
        assert!(!staged.exists());
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains(staged.to_str().unwrap())
        );
        assert!(saved.mcp_publication().is_none());
        let mut other = session();
        source(&mut other, -0.5, 51);
        let previous = play(&other);
        assert!(previous != pcm);
        let before = other.document().manifest().clone();
        apply(&mut other, &saved);
        let check = |session: &ProjectSession| {
            let track = session.track_id(0).unwrap();
            assert_eq!(session.sampler_editor_program(track).unwrap(), expected);
            assert_eq!(
                session
                    .sample_instrument_info(track, SampleInstrumentKind::Sampler)
                    .unwrap()
                    .as_ref(),
                Some(&info)
            );
            assert!(play(session) == pcm);
        };
        check(&other);
        let bundle = folder.path().join("restored.nota");
        let saved_as = ndms_storage::save_as(other.document(), &bundle).unwrap();
        other.mark_saved_as(saved_as).unwrap();
        other.undo(other.stamp()).unwrap();
        assert_eq!(other.document().manifest(), &before);
        assert!(play(&other) == previous);
        other.redo(other.stamp()).unwrap();
        check(&other);
        drop(other);
        let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        check(&reopened);
        let recaptured = capture(&mut reopened, &path).unwrap();
        let mut fresh = session();
        apply(&mut fresh, &recaptured);
        check(&fresh);
    }
}

#[test]
fn f1136_sampler_preset_embeds_audio_even_without_program_edits() {
    let folder = tempfile::tempdir().unwrap();
    let mut original = session();
    source(&mut original, 1., 43);
    let expected = play(&original);
    let saved = capture(&mut original, &folder.path().join("settings.json")).unwrap();
    drop(original);
    let mut other = session();
    source(&mut other, -1., 43);
    apply(&mut other, &saved);
    assert!(play(&other) == expected);
}
