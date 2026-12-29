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
        // SamplerSliceProgram.Encode at ea4778c2, before the native parameter suffix.
        let encoded = if sliced {
            "U0xDMtMAAAArAAAAAgAAAAAAAAAAAF5AAwAAAAMAAAAK1yM8j8L1PAAAYMAAAAAAQB8AAAAAAAAg0f///////wAAAAAAAAAAAAAAAAAAAAARKwAAAAAAAJqZmZmZmeE/IlYAAAAAAAAAAAAAAADwPw=="
        } else {
            "U0xDMtIAAAArAAAAAgAAAAAAAAAAAF5AAwAAAAMAAAAK1yM8j8L1PAAAYMAAAAAAQB8AAAAAAAAg0f///////wAAAAAAAAAAAAAAAAAAAAARKwAAAAAAAJqZmZmZmeE/IlYAAAAAAAAAAAAAAADwPw=="
        };
        let state = &saved.sampler.as_ref().unwrap().state;
        assert_eq!(
            &state[..state.len() - 62 * 4],
            STANDARD.decode(encoded).unwrap()
        );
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
        let before = other.document().manifest()["tracks"].clone();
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
        assert_eq!(other.document().manifest()["tracks"], before);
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

#[test]
fn f1136_sampler_program_without_audio_keeps_the_destination_source_and_root() {
    let dir = tempfile::tempdir().unwrap();
    let mut original = session();
    program(&mut original, true);
    let expected = original
        .sampler_editor_program(original.track_id(0).unwrap())
        .unwrap();
    let preset = capture(&mut original, &dir.path().join("settings.json")).unwrap();
    let mut other = session();
    let path = source(&mut other, 0.7, 47);
    let track = other.track_id(0).unwrap();
    apply(&mut other, &preset);
    let sampler = &other.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["sample"], path.to_str().unwrap());
    assert_eq!(sampler["rootNote"], 47);
    assert_eq!(other.sampler_editor_program(track).unwrap(), expected);
    play(&other);
}

#[test]
fn f1136_sampler_bad_audio_and_oversize_state_cannot_replace_a_sound() {
    let mut original = session();
    source(&mut original, 1., 43);
    let track = original.track_id(0).unwrap();
    let saved = preset::SamplerPreset::capture(&original, track).unwrap();
    let mut other = session();
    source(&mut other, 0.5, 44);
    let stamp = other.stamp();
    let before = other.document().manifest().clone();
    for corrupt in 0..4 {
        let mut invalid = saved.clone();
        let sample = invalid.source.as_mut().unwrap();
        match corrupt {
            0 => sample.root_note = 128,
            1 => sample.wav = Arc::from(&sample.wav[..40]),
            2 => sample.name = "../not-a-label".into(),
            _ => Arc::make_mut(&mut sample.wav)[24..28].copy_from_slice(&768001u32.to_le_bytes()),
        }
        let command = Command::ApplyDevicePreset {
            target: PresetTarget::NewTrack,
            patch: invalid.patch().unwrap(),
            tag: None,
        };
        assert!(other.apply(stamp, &[command]).is_err());
        assert_eq!(other.stamp(), stamp);
        assert_eq!(other.document().manifest(), &before);
    }
    let mut truncated = saved;
    truncated.state = Arc::from(&truncated.state[..48]);
    assert!(truncated.patch().is_none());
    let encoded = STANDARD.encode(vec![0; preset::MAX_SAMPLER_STATE_BYTES + 1]);
    let too_big = json!({"name":"Invalid","family":"Sampler","kind":1,"params":[],
        "sampler":{"state":encoded}});
    assert!(serde_json::from_value::<Preset>(too_big).is_err());
}

#[test]
fn f1136_sampler_palette_creates_a_playable_track_with_default_controls() {
    let folder = tempfile::tempdir().unwrap();
    let mut original = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":1}}]
            }))
            .unwrap(),
    );
    source(&mut original, 1., 43);
    let preset = capture(&mut original, &folder.path().join("settings.json")).unwrap();
    let patch = preset.palette_patch().unwrap();
    assert_eq!(preset.audition_patch().as_ref(), Some(&patch));
    drop(original);
    let mut fresh = ProjectSession::new(ProjectDocument::new());
    fresh
        .apply(
            fresh.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::NewTrack,
                patch,
                tag: Some((String::new(), preset.name().into())),
            }],
        )
        .unwrap();
    let track = fresh.track_id(0).unwrap();
    let info = fresh
        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
        .unwrap()
        .unwrap();
    assert_eq!((info.root, info.frames, info.channels), (43, 22_050, 2));
    assert_eq!(
        preset::state(&fresh, track, DeviceKind::Instrument, 0).name,
        preset.name()
    );
    fresh.undo(fresh.stamp()).unwrap();
    assert!(fresh.track_id(0).is_none());
    fresh.redo(fresh.stamp()).unwrap();
    assert_eq!(
        fresh
            .sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap(),
        Some(info)
    );
}

#[test]
fn f1136_sampler_audition_triggers_the_saved_slice_and_uses_its_embedded_pcm() {
    use crate::browser::audition::{Audition, Demo, Plan, Worker, rows::Item};
    use std::time::{Duration, Instant};

    let folder = tempfile::tempdir().unwrap();
    let worker = Worker::new().unwrap();
    let ctx = egui::Context::default();
    let render = |level| {
        let mut original = session();
        source(&mut original, level, 64);
        program(&mut original, true);
        let saved = capture(&mut original, &folder.path().join("settings.json")).unwrap();
        drop(original);
        let preview = Item::Saved(0).preview(&[saved]).unwrap();
        let mut task = Audition::prepare(&worker, &ctx, Plan::new(preview, Demo::Auto, None), 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(audio) = task.render_prepared().unwrap() {
                assert!(audio.frames.iter().flatten().any(|v| v.abs() > 1e-5));
                break audio.frames;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let positive = render(1.);
    let negative = render(-1.);
    assert_eq!(positive.len(), negative.len());
    assert!(
        positive
            .iter()
            .flatten()
            .zip(negative.iter().flatten())
            .all(|(a, b)| (a + b).abs() < 1e-5)
    );
}

#[test]
fn f1136_sampler_browser_drop_restores_a_rack_chain_or_nested_pad_in_one_edit() {
    use crate::browser::device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let saved = |level| {
        let mut original = session();
        source(&mut original, level, 43);
        program(&mut original, true);
        capture(&mut original, &path).unwrap()
    };
    let first = saved(1.);
    let replacement = saved(-0.5);
    for nested in [false, true] {
        let mut rack = RackState::empty(RackKind::Instrument);
        if nested {
            rack.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(RackState::empty(RackKind::Drum))),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = session().document().manifest().clone();
        manifest["tracks"][0]["instrument"] = json!({"kind":3,"state":state});
        let mut dest = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let track = dest.track_id(0).unwrap();
        let device = dest.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let ctx = egui::Context::default();
        let plan = |dest: &ProjectSession, preset: &Preset, placement| {
            let target = Target::Rack {
                track,
                rack: RackTarget {
                    device,
                    outer_chain: nested.then_some(0),
                    kind: if nested {
                        RackKind::Drum
                    } else {
                        RackKind::Instrument
                    },
                    placement,
                },
            };
            Source::User(preset.palette_patch().unwrap(), preset.name().into()).queue(
                &ctx,
                dest.stamp(),
                target,
            );
            Request::take(&ctx).unwrap().plan(dest).unwrap()
        };
        let add = plan(&dest, &first, RackPlacement::NewChain { pad: Some(43) });
        assert!(add.confirmation.is_none());
        dest.apply_manual(add.stamp, &add.commands).unwrap();
        let before = dest.rack_state(device).unwrap();
        let pcm = play(&dest);
        let change = plan(&dest, &replacement, RackPlacement::Chain(0));
        assert!(change.confirmation.is_some());
        assert_eq!(dest.rack_state(device).unwrap(), before);
        dest.apply_manual(change.stamp, &change.commands).unwrap();
        let after = dest.rack_state(device).unwrap();
        let updated_pcm = play(&dest);
        assert!(pcm != updated_pcm);
        let inner = if nested {
            after.chains[0].instrument.payload.rack().unwrap()
        } else {
            &after
        };
        let chain = &inner.chains[0];
        assert_eq!(
            chain.instrument.payload.bytes(),
            Some(replacement.sampler.as_ref().unwrap().state.as_ref())
        );
        let audio = chain.sampler.as_ref().unwrap();
        assert_eq!((audio.channels, audio.frames, audio.root), (2, 22050, 43));
        assert_eq!(audio.samples[1], 0.125);
        dest.undo(dest.stamp()).unwrap();
        assert_eq!(dest.rack_state(device).unwrap(), before);
        assert!(play(&dest) == pcm);
        dest.redo(dest.stamp()).unwrap();
        assert_eq!(dest.rack_state(device).unwrap(), after);
        let bundle = dir.path().join(format!("rack-{nested}.nota"));
        ndms_storage::save_as(dest.document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        assert!(play(&reopened) == updated_pcm);
    }
}

#[test]
fn f1136_sampler_capture_requires_authorized_unchanged_audio_and_never_serializes_a_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("Original.wav");
    let settings = dir.path().join("settings.json");
    let mut audio = Audio {
        sample_rate: 32_000,
        frames: vec![[0.25; 2]; 4096],
    };
    audio.write_wav_with_channels(&path, 1).unwrap();
    let mut manifest = session().document().manifest().clone();
    manifest["tracks"][0]["instrument"]["sampler"] = json!({"sample":path,"rootNote":43});
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut unapproved = ProjectSession::new(doc.clone());
    assert!(capture(&mut unapproved, &settings).is_err());
    assert!(!settings.exists());
    let mut granted = ProjectSession::new(doc.with_sample_file(dir.path(), &path).unwrap());
    let expected = play(&granted);
    let saved = capture(&mut granted, &settings).unwrap();
    let bytes = std::fs::read(&settings).unwrap();
    assert!(
        !std::str::from_utf8(&bytes)
            .unwrap()
            .contains("Original.wav")
    );
    let mut forged = serde_json::to_value(&saved).unwrap();
    forged["sampler"]["source"]["path"] = json!(path);
    assert!(serde_json::from_value::<Preset>(forged).is_err());
    std::fs::remove_file(path).unwrap();
    assert!(capture(&mut granted, &settings).is_err());
    drop(granted);
    let mut fresh = session();
    apply(&mut fresh, &saved);
    assert!(play(&fresh) == expected);
    let bundle = dir.path().join("test.nota");
    ndms_storage::save_as(fresh.document(), &bundle).unwrap();
    let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let doc = reopened.document();
    let reference = doc.manifest()["tracks"][0]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    let replacement = std::fs::File::create(doc.resolve_sample(reference).unwrap()).unwrap();
    audio.frames[42] = [-0.3; 2];
    audio.write_wav_to(replacement, 1).unwrap();
    assert!(capture(&mut reopened, &settings).is_err());
    assert_eq!(std::fs::read(&settings).unwrap(), bytes);
}

#[test]
fn f1136_sampler_old_controls_only_preset_keeps_the_loaded_program_and_source() {
    let mut dest = session();
    let track = dest.track_id(0).unwrap();
    source(&mut dest, 1., 43);
    program(&mut dest, true);
    let (before, mut controls) = dest.sampler_editor_program(track).unwrap();
    let approved = dest
        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
        .unwrap();
    controls[0] = 0.875;
    let old = serde_json::from_value::<Preset>(json!({
        "family":"Sampler","kind":1,"name":"Legacy","params":controls
    }))
    .unwrap();
    apply(&mut dest, &old);
    let short = serde_json::from_value::<Preset>(json!({
        "family":"Sampler","kind":1,"name":"Short","params":[0.375]
    }))
    .unwrap();
    apply(&mut dest, &short);
    controls[0] = 0.375;
    assert_eq!(
        dest.sampler_editor_program(track).unwrap(),
        (before, controls)
    );
    assert_eq!(
        dest.sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap(),
        approved
    );
}
