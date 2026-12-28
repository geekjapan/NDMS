// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;

use ndms_engine::{RenderError, Renderer};

use super::*;

const RATE: u32 = 48_000;
const EFFECT: &str = "export default device({process(l, r) { return [l * 0.5, r * 0.5]; }});";
const MIDI: &str =
    "export default device({kind: 'midi', onNote(n) { send({...n, pitch: n.pitch + 7}); }});";
const INSTRUMENT: &str =
    "const sampleA = sample(); export default device({kind: 'instrument', voice: {
    process() { return [sampleA.read(0) * note.pitch / 127, sampleA.read(0) * note.pitch / 127]; }
}});";

fn asset(root: &Path, reference: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(reference);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn program(
    root: &Path,
    manifest: &mut Value,
    name: &str,
    source: &str,
    samples: Option<[[u8; 32]; 8]>,
) -> (String, String) {
    let bytes = ndms_custom::compiler::compile(source).unwrap();
    let description = ndms_custom::inspect_bytes(&bytes).unwrap();
    let fingerprint = ProgramDigest::from_bytes(description.source_fingerprint).to_string();
    let file = format!("custom/{fingerprint}.js");
    asset(root, &file, source);
    manifest["scripting"]["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"fingerprint":fingerprint,"file":file}));
    let state = SavedState::from_parts(description.source_fingerprint, vec![], samples).unwrap();
    let state_file = format!("plugin-states/{name}.bin");
    asset(root, &state_file, state.to_bytes());
    (state_file, file)
}

fn mono_wav() -> Vec<u8> {
    let mut wav = b"RIFF".to_vec();
    wav.extend(44_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([3, 0, 1, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 4).to_le_bytes());
    wav.extend([4, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend(8_u32.to_le_bytes());
    wav.extend(1.0_f32.to_le_bytes());
    wav.extend(1.0_f32.to_le_bytes());
    wav
}

fn project(root: &Path) -> (ProjectSession, String) {
    project_with_effect(root, EFFECT)
}

fn project_with_effect(root: &Path, source: &str) -> (ProjectSession, String) {
    let mut manifest = json!({"formatVersion":39,"scripting":{"devices":[],"samples":[]}});
    let wav = mono_wav();
    let sample = ProgramDigest::of(&wav);
    let file = format!("custom/samples/{sample}.wav");
    asset(root, &file, wav);
    manifest["scripting"]["samples"] = json!([{"fingerprint":sample.to_string(),"file":file}]);
    let mut samples = [[0; 32]; 8];
    samples[0] = *sample.as_bytes();
    let (effect, effect_source) = program(root, &mut manifest, "effect", source, None);
    let (midi, _) = program(root, &mut manifest, "midi", MIDI, None);
    let (instrument, _) = program(root, &mut manifest, "instrument", INSTRUMENT, Some(samples));
    manifest["tracks"] = json!([{
        "type":1,"volume":1.0,
        "instrument":{"kind":20,"state":instrument},
        "midiEffects":[{"kind":7,"state":midi}],
        "devices":[{"builtinKind":28,"state":effect}],
        "midiClips":[{"startBeat":0.0,"lengthBeats":1.0,
            "notes":[{"pitch":60,"start":0.0,"length":0.25,"velocity":1.0}]}]
    }]);
    asset(root, "project.json", serde_json::to_vec(&manifest).unwrap());
    (
        ProjectSession::new(ProjectDocument::open(root).unwrap()),
        effect_source,
    )
}

fn device(session: &ProjectSession, stage: DeviceKind) -> Device {
    let track = session.track_id(0).unwrap();
    Device {
        track,
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
    }
}

fn inspect(approvals: &mut Approvals, session: &ProjectSession, stage: DeviceKind) -> Arc<Review> {
    let device = device(session, stage);
    let Notice::Inspected { review, .. } = approvals
        .apply(
            session,
            Action::Inspect {
                stamp: session.stamp(),
                device,
            },
        )
        .unwrap()
    else {
        panic!("expected source review")
    };
    review
}

fn approve(approvals: &mut Approvals, session: &ProjectSession, stage: DeviceKind) -> Device {
    let review = inspect(approvals, session, stage);
    let device = review.device;
    assert!(
        review.validation.is_ok(),
        "{:?}",
        review.validation.as_ref().err()
    );
    approvals
        .apply(
            session,
            Action::Approve {
                stamp: session.stamp(),
                review,
            },
        )
        .unwrap();
    device
}

#[test]
fn all_three_custom_categories_use_approved_source_and_samples_and_revoke_live() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source.nota");
    let (session, _) = project(&source);
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["devices"][0][INSTANCE_FIELD] = json!(77);
    let session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let mut approvals = Approvals::default();

    let inactive = prepare_inactive(session.document()).unwrap();
    let mut disabled = Renderer::prepare(&inactive, RATE).unwrap();
    let mut output = [[0.0; 2]; 128];
    disabled.process(&mut output);
    assert_eq!(output, [[0.0; 2]; 128]);
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0][INSTANCE_FIELD],
        77
    );
    assert!(inactive.manifest()["tracks"][0]["devices"][0][INSTANCE_FIELD].is_null());

    approve(&mut approvals, &session, DeviceKind::Instrument);
    approve(&mut approvals, &session, DeviceKind::Midi);
    let effect = approve(&mut approvals, &session, DeviceKind::Audio);
    let plan = approvals.plan(&session).unwrap();
    let document = plan.prepare_document(session.document()).unwrap();
    let mut live = Renderer::prepare_with_custom(&document, RATE, plan.programs()).unwrap();
    let mut offline =
        Renderer::prepare_with_custom(&document, RATE, &plan.programs().for_offline()).unwrap();
    let (mut control, mut endpoint) = ndms_realtime::connect(
        Renderer::prepare_with_custom(&document, RATE, plan.programs()).unwrap(),
        ndms_realtime::GraphStamp {
            generation: session.stamp().generation,
            revision: session.stamp().revision,
        },
    );
    let mut cue = [[0.0; 2]; 128];
    live.process_with_cue(&mut output, &mut cue).unwrap();
    let expected = (67.0 / 127.0) * std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    assert!((output[32][0] - expected).abs() < 1e-6, "{:?}", output[32]);
    let mut export = [[0.0; 2]; 128];
    offline.process_with_cue(&mut export, &mut cue).unwrap();
    assert_eq!(output, export);

    approvals
        .apply(
            &session,
            Action::Revoke {
                stamp: session.stamp(),
                device: effect,
            },
        )
        .unwrap();
    assert!(matches!(
        live.process_with_cue(&mut output, &mut cue),
        Err(RenderError::CustomFault)
    ));
    assert!(matches!(
        offline.process_with_cue(&mut export, &mut cue),
        Err(RenderError::CustomFault)
    ));
    assert!(Renderer::prepare_with_custom(&document, RATE, plan.programs()).is_err());
    // Main-only transport keeps the dry signal when a custom insert is revoked.
    control.play();
    endpoint.process(&mut output);
    assert!(
        (output[32][0] - 2.0 * expected).abs() < 1e-6,
        "{:?}",
        output[32]
    );
}

#[test]
fn edited_bundle_source_requires_new_inspection_and_invalid_dsp_cannot_be_granted() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source.nota");
    let (mut session, source_file) = project(&source);
    let mut approvals = Approvals::default();
    let old = inspect(&mut approvals, &session, DeviceKind::Audio);
    asset(
        &source,
        &source_file,
        "export default device({process(l, r) { return eval(l); }});",
    );
    assert!(
        approvals
            .apply(
                &session,
                Action::Approve {
                    stamp: session.stamp(),
                    review: old
                }
            )
            .is_err()
    );
    let invalid = inspect(&mut approvals, &session, DeviceKind::Audio);
    assert!(invalid.validation.as_ref().err().unwrap().contains("line"));
    assert!(
        approvals
            .apply(
                &session,
                Action::Approve {
                    stamp: session.stamp(),
                    review: invalid
                }
            )
            .is_err()
    );

    asset(&source, &source_file, EFFECT);
    approve(&mut approvals, &session, DeviceKind::Audio);
    let plan = approvals.plan(&session).unwrap();
    let approved = plan.prepare_document(session.document()).unwrap();
    let mut previous = Renderer::prepare_with_custom(&approved, RATE, plan.programs()).unwrap();
    let copy = folder.path().join("copy.nota");
    let saved = ndms_storage::save_as(session.document(), &copy).unwrap();
    assert_eq!(fs::read_to_string(copy.join(&source_file)).unwrap(), EFFECT);
    session.replace(saved);
    approvals.refresh(&session);
    assert!(approvals.plan(&session).unwrap().binding.is_empty());
    assert!(matches!(
        previous.process_with_cue(&mut [[0.0; 2]; 1], &mut [[0.0; 2]; 1]),
        Err(RenderError::CustomFault)
    ));
}

#[test]
fn imported_source_is_inert_bounded_and_does_not_follow_symlinks() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("effect.js");
    fs::write(&source, EFFECT).unwrap();
    assert_eq!(super::import::source(&source).unwrap(), EFFECT);
    let oversized = folder.path().join("too-large.js");
    fs::File::create(&oversized)
        .unwrap()
        .set_len(262_145)
        .unwrap();
    assert!(super::import::source(&oversized).is_err());
    #[cfg(unix)]
    {
        let link = folder.path().join("link.js");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        assert!(super::import::source(&link).is_err());
    }
}

#[test]
fn changed_sample_bytes_cannot_be_approved() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source.nota");
    let (session, _) = project(&source);
    let mut approvals = Approvals::default();
    let review = inspect(&mut approvals, &session, DeviceKind::Instrument);
    let digest = ProgramDigest::from_bytes(review.samples[0]);
    let file = format!("custom/samples/{digest}.wav");
    let mut changed = mono_wav();
    *changed.last_mut().unwrap() ^= 1;
    asset(&source, &file, changed);
    let error = approvals
        .apply(
            &session,
            Action::Approve {
                stamp: session.stamp(),
                review,
            },
        )
        .err()
        .unwrap();
    assert!(error.contains("fingerprint"));
    assert!(approvals.plan(&session).unwrap().binding.is_empty());
}

#[test]
fn durable_authoring_keeps_parameter_edits_approved_and_source_edits_inactive() {
    use ndms_session::{Command, TrackKind};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Custom".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    for (kind, builtin_kind) in [
        (DeviceKind::Audio, 28),
        (DeviceKind::Midi, 7),
        (DeviceKind::Instrument, 20),
    ] {
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind,
                    builtin_kind,
                    index: 0,
                }],
            )
            .unwrap();
    }
    let audio = device(&session, DeviceKind::Audio);
    let source = "export default device({params:{gain: percent(50)}, process(l,r){return [l * gain,r * gain];}});";
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: audio.id,
                source: source.into(),
            }],
        )
        .unwrap();

    let mut approvals = Approvals::default();
    approve(&mut approvals, &session, DeviceKind::Audio);
    let review = inspect(&mut approvals, &session, DeviceKind::Audio);
    let parameter = &review.validation.as_ref().unwrap().parameters[0];
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceParameter {
                device: audio.id,
                parameter_id: parameter.id,
                normalized: 0.25,
            }],
        )
        .unwrap();
    approvals.refresh(&session);
    assert_eq!(approvals.plan(&session).unwrap().binding.len(), 1);
    let updated = inspect(&mut approvals, &session, DeviceKind::Audio);
    assert_eq!(updated.normalized(parameter), 0.25);
    let plan = approvals.plan(&session).unwrap();
    let document = plan.prepare_document(session.document()).unwrap();
    let mut renderer = Renderer::prepare_with_custom(&document, RATE, plan.programs()).unwrap();

    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: audio.id,
                source: EFFECT.into(),
            }],
        )
        .unwrap();
    approvals.refresh(&session);
    assert!(approvals.plan(&session).unwrap().binding.is_empty());
    assert!(matches!(
        renderer.process_with_cue(&mut [[0.0; 2]; 128], &mut [[0.0; 2]; 128]),
        Err(RenderError::CustomFault)
    ));
    session.undo(session.stamp()).unwrap();
    let restored = inspect(&mut approvals, &session, DeviceKind::Audio);
    assert_eq!(restored.source, source);
    assert_eq!(restored.normalized(parameter), 0.25);
}

#[test]
fn imported_instrument_wav_binds_a_slot_and_survives_save_as() {
    use ndms_session::Command;

    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("source.nota");
    let (mut session, _) = project(&source);
    let external = folder.path().join("chosen.wav");
    ndms_media::Audio {
        sample_rate: RATE,
        frames: vec![[0.25, 0.75]; 8],
    }
    .write_pcm16(&external)
    .unwrap();
    let wav = super::import::sample(&external).unwrap();
    let fingerprint = ProgramDigest::of(&wav);
    let instrument = device(&session, DeviceKind::Instrument);

    let mut approvals = Approvals::default();
    approve(&mut approvals, &session, DeviceKind::Instrument);
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSample {
                device: instrument.id,
                slot: 0,
                wav: Some(wav.clone()),
            }],
        )
        .unwrap();
    approvals.refresh(&session);
    assert!(approvals.plan(&session).unwrap().binding.is_empty());
    let with_sample = inspect(&mut approvals, &session, DeviceKind::Instrument);
    assert_eq!(&with_sample.samples[0], fingerprint.as_bytes());

    let copy_dir = folder.path().join("copy.nota");
    let _saved = ndms_storage::save_as(session.document(), &copy_dir).unwrap();
    assert_eq!(
        fs::read(copy_dir.join(format!("custom/samples/{fingerprint}.wav"))).unwrap(),
        wav
    );
    session.undo(session.stamp()).unwrap();
    let original = inspect(&mut approvals, &session, DeviceKind::Instrument);
    assert_eq!(
        &original.samples[0],
        ProgramDigest::of(&mono_wav()).as_bytes()
    );
}

#[test]
fn desktop_export_writes_approved_pcm_and_declines_a_revoked_plan() {
    use std::time::{Duration, Instant};

    use crate::files::{ExportJob, ExportMode};
    use crate::playback::Playback;
    use eframe::egui::Context;
    use ndms_export::{ExportOptions, ExportReport};

    fn finish(job: &ExportJob) -> Result<ExportReport, ndms_export::ExportError> {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            assert!(Instant::now() < limit, "desktop export timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    let folder = tempfile::tempdir().unwrap();
    let (session, _) = project(&folder.path().join("source.nota"));
    let mut playback = Playback::default();
    let stamp = session.stamp();
    for stage in [DeviceKind::Instrument, DeviceKind::Midi, DeviceKind::Audio] {
        let notice = playback
            .apply_custom_action(
                &session,
                Action::Inspect {
                    stamp,
                    device: device(&session, stage),
                },
            )
            .unwrap();
        let Some(Notice::Inspected { review, .. }) = notice else {
            panic!("expected reviewed device source");
        };
        playback
            .apply_custom_action(&session, Action::Approve { stamp, review })
            .unwrap();
    }
    let plan = playback.hosted_plan(&session).unwrap();
    let ctx = Context::default();
    let destination = folder.path().join("approved.wav");
    let options = ExportOptions {
        range: Some(0..128),
        ..ExportOptions::default()
    };
    let job = ExportJob::start(
        &ctx,
        session.document(),
        destination.clone(),
        ExportMode::Mix,
        options.clone(),
        Some(plan.clone()),
    )
    .unwrap();
    assert_eq!(finish(&job).unwrap().frames, 128);
    let rendered = ndms_media::Audio::read(&destination).unwrap();
    let expected = (67.0 / 127.0) * std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    assert!((rendered.frames[32][0] - expected).abs() < 1e-6);

    playback
        .apply_custom_action(
            &session,
            Action::Revoke {
                stamp,
                device: device(&session, DeviceKind::Audio),
            },
        )
        .unwrap();
    let rejected = folder.path().join("revoked.wav");
    let job = ExportJob::start(
        &ctx,
        session.document(),
        rejected.clone(),
        ExportMode::Mix,
        options,
        Some(plan),
    )
    .unwrap();
    assert!(finish(&job).is_err());
    assert!(!rejected.exists());
}

mod workflow;

#[test]
fn f0372_freeze_captures_approved_custom_dsp_and_unfreezes_in_place() {
    use std::time::{Duration, Instant};

    use crate::{Action as DesktopAction, Desktop, Workspace, freeze::Edit};
    use ndms_engine::freeze_blob::Frozen;

    let folder = tempfile::tempdir().unwrap();
    let (session, _) = project(&folder.path().join("source.nota"));
    let ctx = eframe::egui::Context::default();
    let mut app = Desktop::empty(None, vec![]);
    let mut workspace = Workspace::new(session.document().clone(), &ctx, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while workspace.assets.validation.is_none() {
        if workspace.assets.poll() {
            workspace.refresh();
        }
        assert!(
            Instant::now() < deadline,
            "custom project did not become ready"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    app.playback.set_streaming(true);
    let session = &workspace.session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    for stage in [DeviceKind::Instrument, DeviceKind::Midi, DeviceKind::Audio] {
        let notice = app
            .playback
            .apply_custom_action(
                session,
                Action::Inspect {
                    stamp,
                    device: device(session, stage),
                },
            )
            .unwrap();
        let Some(Notice::Inspected { review, .. }) = notice else {
            panic!("expected reviewed device source");
        };
        app.playback
            .apply_custom_action(session, Action::Approve { stamp, review })
            .unwrap();
    }
    app.workspace = Some(workspace);

    app.dispatch(
        DesktopAction::TrackFreeze(stamp, Edit::Freeze, vec![track]),
        &ctx,
    );
    assert!(app.freeze.is_some());
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.freeze.is_some() {
        app.tick_freeze(&ctx);
        assert!(Instant::now() < deadline, "custom track freeze timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let doc = session.document();
    let reference = doc.manifest()["tracks"][0]["frozenState"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", app.notice.as_ref().unwrap().message));
    let bytes = fs::read(doc.resolve_bundle_file(reference).unwrap()).unwrap();
    let frozen = Frozen::decode(&bytes, f64::from(RATE)).unwrap();
    let expected = (67.0 / 127.0) * 0.5;
    assert!((frozen.audio.frames[32][0] - expected).abs() < 1e-6);
    let stamp = session.stamp();

    app.dispatch(
        DesktopAction::TrackFreeze(stamp, Edit::Unfreeze, vec![track]),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.track_id(0), Some(track));
    assert!(session.document().manifest()["tracks"][0]["frozenState"].is_null());
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        20
    );
}

#[test]
fn script_device_snapshot_uses_the_card_parameter_labels() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"export default device({
        params: {gain: db(0), trim: db(-6), amount: percent(50), curve: choice(["A", "B"], "B"),
                 active: toggle(true), cutoff: hz(1500), delay: ms(75)},
        process(l, r) { return [l, r]; }
    });"#;
    let (session, _) = project_with_effect(dir.path(), source);
    let mut approvals = Approvals::default();
    let effect = approve(&mut approvals, &session, DeviceKind::Audio);
    let (snapshot, _) = approvals
        .reviewed_audio_source(&session, effect.id)
        .unwrap()
        .snapshot();
    assert_eq!(
        snapshot.params,
        [
            "gain = 0.0\u{2009}dB",
            "trim = −6.0\u{2009}dB",
            "amount = 50\u{2009}%",
            "curve = B",
            "active = On",
            "cutoff = 1.5\u{2009}kHz",
            "delay = 75.0\u{2009}ms",
        ]
    );
}

#[test]
fn script_source_snapshot_requires_a_current_audio_approval_and_revokes_its_lease() {
    let directory = tempfile::tempdir().unwrap();
    let (session, _) = project(directory.path());
    let mut approvals = Approvals::default();
    let effect = device(&session, DeviceKind::Audio);
    assert!(
        approvals
            .reviewed_audio_source(&session, effect.id)
            .is_none()
    );
    let reviewed_midi = approve(&mut approvals, &session, DeviceKind::Midi);
    assert!(
        approvals
            .reviewed_audio_source(&session, reviewed_midi.id)
            .is_none()
    );
    let reviewed_effect = approve(&mut approvals, &session, DeviceKind::Audio);
    let (snapshot, lease) = approvals
        .reviewed_audio_source(&session, reviewed_effect.id)
        .unwrap()
        .snapshot();
    assert_eq!(snapshot.source.as_deref(), Some(EFFECT));
    assert_eq!(snapshot.device, effect.id);
    assert!(lease.strong_count() > 0);
    approvals
        .apply(
            &session,
            Action::Revoke {
                stamp: session.stamp(),
                device: effect,
            },
        )
        .unwrap();
    assert!(
        approvals
            .reviewed_audio_source(&session, effect.id)
            .is_none()
    );
    assert_eq!(lease.strong_count(), 0);
}

#[test]
fn f2356_scripts_trust_list_opens_the_device_and_tracks_explicit_approval() {
    use crate::{Desktop, Workspace};
    use eframe::egui::{self, Context, Event, RawInput, Rect, accesskit};

    let folder = tempfile::tempdir().unwrap();
    let (source, _) = project(folder.path());
    let document = source.document();
    let mut manifest = document.manifest().clone();
    let first = &mut manifest["tracks"][0];
    first["name"] = json!("Trust test");
    let mut bypassed = first["devices"][0].clone();
    bypassed["bypassed"] = json!(true);
    first["devices"].as_array_mut().unwrap().extend([
        bypassed,
        json!({"builtinKind":28}),
        json!({"builtinKind":28,"state":"plugin-states/missing.bin"}),
    ]);
    let document = document.with_manifest(manifest).unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.scripts_visible = true;
    app.show_welcome = false;
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(870.0, 960.0));
    let frame = |app: &mut Desktop, events| {
        let mut actions = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut actions),
        );
        for action in actions {
            app.dispatch(action, &ctx);
        }
        output.platform_output.accesskit_update.unwrap().nodes
    };
    let click = |app: &mut Desktop, label| {
        let id = frame(app, Vec::new())
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| panic!("Missing {label}"));
        frame(
            app,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: id,
                data: None,
            })],
        );
    };
    const FOUR: &str = "4 custom devices awaiting approval";
    const THREE: &str = "3 custom devices awaiting approval";
    click(&mut app, FOUR);
    click(&mut app, "Review Trust test · Custom Audio Effect 1");
    assert!(app.devices_detail_visible);
    let workspace = app.workspace.as_ref().unwrap();
    let session = &workspace.session;
    let effect = device(session, DeviceKind::Audio);
    assert_eq!(
        app.device_editor.selected_for_script(workspace),
        Some(effect.id)
    );
    assert!(
        app.playback
            .reviewed_custom_source(session, effect.id)
            .is_none()
    );
    assert!(
        frame(&mut app, vec![])
            .iter()
            .any(|(_, node)| node.label() == Some(FOUR))
    );

    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let Some(Notice::Inspected { review, .. }) = app
        .playback
        .apply_custom_action(
            session,
            Action::Inspect {
                stamp,
                device: effect,
            },
        )
        .unwrap()
    else {
        panic!("expected saved device review");
    };
    app.playback
        .apply_custom_action(session, Action::Approve { stamp, review })
        .unwrap();
    assert!(
        frame(&mut app, vec![])
            .iter()
            .any(|(_, node)| node.label() == Some(THREE))
    );

    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .apply_custom_action(
            session,
            Action::Revoke {
                stamp,
                device: effect,
            },
        )
        .unwrap();
    assert!(
        frame(&mut app, vec![])
            .iter()
            .any(|(_, node)| node.label() == Some(FOUR))
    );
}

#[test]
fn f2356_clearing_an_approved_fault_resumes_dsp_without_changing_trust() {
    use ndms_effects::{ProcessContext, Processor};

    let folder = tempfile::tempdir().unwrap();
    let (session, _) = project_with_effect(
        folder.path(),
        "export default device({
        process(l, r) { if (l > 2) { return [l * 1e38, r]; } return [l * 0.5, r * 0.5]; }
    });",
    );
    let mut approvals = Approvals::default();
    let device = device(&session, DeviceKind::Audio);
    let stamp = session.stamp();
    assert!(
        approvals
            .apply(&session, Action::ClearFault { stamp, device })
            .is_err()
    );

    let review = inspect(&mut approvals, &session, DeviceKind::Audio);
    let Notice::Approved { telemetry, .. } = approvals
        .apply(&session, Action::Approve { stamp, review })
        .unwrap()
    else {
        panic!("expected explicitly approved DSP");
    };
    let plan = approvals.plan(&session).unwrap();
    let document = plan.prepare_document(session.document()).unwrap();
    let row = &document.manifest()["tracks"][0]["devices"][0];
    let mut runtime = plan
        .programs()
        .prepare(&document, row, Kind::Audio, f64::from(RATE), 32)
        .unwrap()
        .unwrap();
    let context = ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    };
    let mut fault = [[8.0, 1.0]; 32];
    runtime.process(&mut fault, context);
    assert_eq!(fault, [[8.0, 1.0]; 32]);
    assert_eq!(telemetry.fault().0, 1);
    let mut safe = [[1.0, 1.0]; 32];
    runtime.process(&mut safe, context);
    assert_eq!(safe, [[1.0, 1.0]; 32]);
    assert!(runtime.faulted());

    assert!(matches!(
        approvals.apply(&session, Action::ClearFault { stamp, device }),
        Ok(Notice::FaultCleared)
    ));
    runtime.process(&mut safe, context);
    assert_eq!(safe, [[0.5, 0.5]; 32]);
    assert_eq!(telemetry.fault().0, 0);
    assert!(!runtime.faulted());
}

#[test]
fn f2356_scripts_reviews_master_and_nested_rack_sources_without_approval() {
    use crate::{Desktop, Workspace};
    use eframe::egui::{self, Context, Event, RawInput, Rect, accesskit};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    const RACK: &str = "export default device({process(l,r) { return [l * 0.25, r * 0.25]; }});";
    const NESTED: &str = "export default device({process(l,r) { return [l * 0.75, r * 0.75]; }});";
    const MASTER: &str = "Master · Custom Audio Effect 1";
    const MASTER_RACK: &str = "Master · Audio Effect Rack 2 · Chain 1 · Custom Audio Effect 1";
    const NESTED_RACK: &str = "Rack owner · Instrument Rack · Chain 1 (Layer) · Drum Rack · Chain 1 (Pad) · Custom Audio Effect 1";
    const PENDING: &str = "3 custom devices awaiting approval";
    const LIMIT: &str = "Playback approval is unavailable for this device location.";

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let mut manifest = json!({"formatVersion":39,"scripting":{"devices":[],"samples":[]}});
    let (master_state, _) = program(root, &mut manifest, "master", EFFECT, None);
    let mut saved_child = |name, source| {
        let (state, _) = program(root, &mut manifest, name, source, None);
        Child {
            kind: 28,
            payload: Payload::Bytes(fs::read(root.join(state)).unwrap()),
            ..Child::default()
        }
    };
    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        effects: vec![saved_child("master-rack", RACK)],
        ..Chain::default()
    });
    let mut nested = RackState::empty(RackKind::Drum);
    nested.chains.push(Chain {
        name: "Pad".into(),
        trigger: 36,
        effects: vec![
            saved_child("nested-rack", NESTED),
            Child {
                kind: 28,
                ..Child::default()
            },
        ],
        ..Chain::default()
    });
    let mut instrument = RackState::empty(RackKind::Instrument);
    instrument.chains.push(Chain {
        name: "Layer".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(nested)),
            ..Child::default()
        },
        ..Chain::default()
    });
    asset(root, "plugin-states/audio.nrk", audio.encode().unwrap());
    asset(
        root,
        "plugin-states/instrument.nrk",
        instrument.encode().unwrap(),
    );
    manifest["master"]["devices"] = json!([
        {"builtinKind":28, "state":master_state},
        {"builtinKind":5, "state":"plugin-states/audio.nrk"}
    ]);
    manifest["tracks"] = json!([{
        "type":1, "name":"Rack owner",
        "instrument":{"kind":3, "state":"plugin-states/instrument.nrk"}
    }]);
    asset(root, "project.json", serde_json::to_vec(&manifest).unwrap());

    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(root).unwrap(),
        &ctx,
        false,
    ));
    app.scripts_visible = true;
    app.show_welcome = false;
    let frame = |app: &mut Desktop, events| {
        let mut actions = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(550.0, 840.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut actions),
        );
        for action in actions {
            app.dispatch(action, &ctx);
        }
        output.platform_output.accesskit_update.unwrap()
    };
    let click = |app: &mut Desktop, label: &str| {
        let id = frame(app, vec![])
            .nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| panic!("Missing {label}"));
        frame(
            app,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: id,
                data: None,
            })],
        );
    };

    click(&mut app, PENDING);
    for (label, expected) in [(MASTER, EFFECT), (MASTER_RACK, RACK), (NESTED_RACK, NESTED)] {
        click(&mut app, &format!("Review {label}"));
        let update = frame(&mut app, vec![]);
        assert!(
            update
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some(LIMIT))
        );
        assert!(
            update
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(PENDING))
        );
        let (id, source) = update
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == accesskit::Role::MultilineTextInput && node.value() == Some(expected)
            })
            .unwrap_or_else(|| panic!("Missing saved source for {label}"));
        assert!(source.is_read_only(), "Source is editable for {label}");
        assert_eq!(
            *id, update.focus,
            "Source did not receive focus for {label}"
        );
        assert!(
            source.bounds().is_some_and(|bounds| bounds.x1 <= 550.0),
            "Source exceeded the narrow viewport for {label}: {:?}",
            source.bounds()
        );
        assert!(
            !update
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Approve this version"))
        );
    }
    assert!(app.devices_detail_visible);

    let session = &mut app.workspace.as_mut().unwrap().session;
    let stale = session.stamp();
    let target = app
        .playback
        .unapproved_custom_devices(session)
        .into_iter()
        .find(|target| target.label == NESTED_RACK)
        .unwrap()
        .clone();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            stale,
            &[ndms_session::Command::RenameTrack {
                track,
                name: "Renamed rack owner".into(),
            }],
        )
        .unwrap();
    app.dispatch(crate::Action::ReviewCustomDevice(stale, target), &ctx);
    let update = frame(&mut app, vec![]);
    assert!(
        !update
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(NESTED))
    );
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(PENDING))
    );
    click(
        &mut app,
        &format!(
            "Review {}",
            NESTED_RACK.replace("Rack owner", "Renamed rack owner")
        ),
    );
    assert!(
        frame(&mut app, vec![])
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(NESTED))
    );
    click(&mut app, "Close custom device review");
    assert!(
        !frame(&mut app, vec![])
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(NESTED))
    );
}
