// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Workspace;
use ndms_session::Command;
use std::time::{Duration, Instant};

fn desk(ctx: &Context, kind: u32) -> Desktop {
    let mut desktop = Desktop::empty(None, vec![]);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":kind}]}]
        }))
        .unwrap();
    desktop.workspace = Some(Workspace::new(document, ctx, false));
    desktop
}

fn target(app: &Desktop, request: EffectRequest) -> EffectTarget {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    EffectTarget {
        stamp: session.stamp(),
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        slot: 0,
        request,
    }
}

fn finish(app: &mut Desktop, ctx: &Context, error: bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while app.card_job.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_card_job(ctx);
        std::thread::yield_now();
    }
    let notice = app.notice.as_ref().unwrap();
    assert_eq!(notice.error, error, "{}", notice.message);
}

fn audio() -> Audio {
    let mut frames = vec![[0.0, 0.0]; 64];
    frames[1] = [0.5, -0.25];
    frames[59] = [-0.125, 0.625];
    Audio {
        sample_rate: 44_100,
        frames,
    }
}

#[test]
fn captured_waves_preserve_channels_and_cannot_overwrite_or_publish_invalid_audio() {
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("capture.wav");
    let choose = || files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(dest.clone()));
    let mut app = desk(&ctx, 22);
    let mono = vec![0.5, -0.25, 0.75];
    let request = target(
        &app,
        EffectRequest::ExportMono("scope.wav", 32_000, mono.clone()),
    );
    choose();
    app.card_request(&ctx, request).unwrap();
    finish(&mut app, &ctx, false);
    let (output, channels) = ndms_import::decode(&dest).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(output.sample_rate, 32_000);
    assert_eq!(
        output.frames,
        mono.into_iter().map(|v| [v; 2]).collect::<Vec<_>>()
    );

    let mut app = desk(&ctx, 15);
    let before = std::fs::read(&dest).unwrap();
    choose();
    let request = target(&app, EffectRequest::ExportWave("layer.wav", audio()));
    app.card_request(&ctx, request).unwrap();
    finish(&mut app, &ctx, true);
    assert_eq!(std::fs::read(&dest).unwrap(), before);
    let out = dir.path().join("loop.wav");
    let mut invalid = audio();
    invalid.frames[0][1] = f32::NAN;
    assert!(write_wave(&out, invalid, 2).is_err());
    assert!(!out.exists());
    let request = target(
        &app,
        EffectRequest::ExportWavePrepared("loop.wav", Box::new(|| Some(audio()))),
    );
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(out.clone()));
    app.card_request(&ctx, request).unwrap();
    finish(&mut app, &ctx, false);
    let (actual, channels) = ndms_import::decode(&out).unwrap();
    assert_eq!(channels, 2);
    assert_eq!(actual.sample_rate, 44_100);
    assert_eq!(actual.frames, audio().frames);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    assert!(!app.dirty());
}

#[test]
fn chamber_import_is_one_edit_and_rejects_a_changed_project_and_wrong_device() {
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("röm 木.wav");
    write_wave(&path, audio(), 2).unwrap();
    let mut app = desk(&ctx, 20);
    let choice = || EffectRequest::LoadIr(Some(path.clone()));
    let first = target(&app, choice());
    let stale = target(&app, choice());
    let before = crate::RoutingEdit::before(&app.workspace.as_ref().unwrap().session);
    app.card_request(&ctx, first).unwrap();
    finish(&mut app, &ctx, false);
    assert!(app.card_request(&ctx, stale).is_err());
    let session = &mut app.workspace.as_mut().unwrap().session;
    let device = &session.document().manifest()["tracks"][0]["devices"][0];
    assert!(device["state"].is_string());
    assert_eq!(device["params"][6], 1.0);
    assert!(before.morphing_inserts_only(session));
    let loaded = crate::RoutingEdit::before(session);
    session.undo(session.stamp()).unwrap();
    assert!(loaded.morphing_inserts_only(session));
    assert!(!session.can_undo());
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    session.redo(session.stamp()).unwrap();
    assert!(before.morphing_inserts_only(session));
    session.undo(session.stamp()).unwrap();
    let request = target(&app, choice());
    let track = request.track;
    app.card_request(&ctx, request).unwrap();
    let session = &mut app.workspace.as_mut().unwrap().session;
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed".into(),
            }],
        )
        .unwrap();
    finish(&mut app, &ctx, true);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    let mut wrong = desk(&ctx, 22);
    let request = target(&wrong, choice());
    assert!(wrong.card_request(&ctx, request).is_err());
    assert!(wrong.card_job.is_none());
}

#[test]
fn chamber_import_preserves_quad_paths_in_playback_save_undo_and_reopen() {
    use std::io::Write;

    use ndms_effects::{Effect, ProcessContext};
    use ndms_project::ProjectDocument;

    let ctx = Context::default();
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("anonymous-quad.wav");
    let mut wav = std::fs::File::create(&source).unwrap();
    let mut kernel = vec![[0.0_f32; 4]; 4096];
    kernel[0][0] = 0.25;
    kernel[1024][1] = -0.5;
    kernel[1536][2] = 0.75;
    kernel[2048][3] = -1.0;
    let bytes = (kernel.len() * 16) as u32;
    wav.write_all(b"RIFF").unwrap();
    wav.write_all(&(36 + bytes).to_le_bytes()).unwrap();
    wav.write_all(b"WAVEfmt ").unwrap();
    wav.write_all(&16_u32.to_le_bytes()).unwrap();
    wav.write_all(&3_u16.to_le_bytes()).unwrap();
    wav.write_all(&4_u16.to_le_bytes()).unwrap();
    wav.write_all(&48_000_u32.to_le_bytes()).unwrap();
    wav.write_all(&(48_000_u32 * 16).to_le_bytes()).unwrap();
    wav.write_all(&16_u16.to_le_bytes()).unwrap();
    wav.write_all(&32_u16.to_le_bytes()).unwrap();
    wav.write_all(b"data").unwrap();
    wav.write_all(&bytes.to_le_bytes()).unwrap();
    for &sample in kernel.as_flattened() {
        wav.write_all(&sample.to_le_bytes()).unwrap();
    }
    drop(wav);

    assert!(ndms_import::decode(&source).is_err());
    let mut app = desk(&ctx, 20);
    let request = target(&app, EffectRequest::LoadIr(Some(source.clone())));
    app.card_request(&ctx, request).unwrap();
    finish(&mut app, &ctx, false);
    std::fs::remove_file(source).unwrap();
    let session = &mut app.workspace.as_mut().unwrap().session;
    let render = |document: &ProjectDocument| {
        let row = &document.manifest()["tracks"][0]["devices"][0];
        assert_eq!(row["params"][6], 1.0);
        let path = document
            .resolve_bundle_file(row["state"].as_str().unwrap())
            .unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[16..24], b"Sample 1");
        assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 4096);
        assert!(
            bytes[36..]
                .chunks_exact(4)
                .map(|sample| f32::from_le_bytes(sample.try_into().unwrap()))
                .eq(kernel.as_flattened().iter().copied())
        );
        let mut row = row.clone();
        for (index, value) in [(0, 0.0), (3, 0.0), (11, 0.0), (43, 1.0)] {
            row["params"][index] = serde_json::json!(value);
        }
        [0, 1].map(|input| {
            let mut effect = Effect::prepare_with_state(&row, Some(&bytes), 48_000, 128).unwrap();
            assert_eq!(effect.device_text(0).as_deref(), Some("Sample 1"));
            let mut output = vec![[0.0; 2]; 4096];
            output[0][input] = 1.0;
            for (block, frames) in output.chunks_mut(128).enumerate() {
                effect.process(
                    frames,
                    ProcessContext {
                        start_frame: (block * 128) as u64,
                        beat: 0.0,
                        bpm: 120.0,
                        playing: true,
                        beats_per_bar: 4.0,
                        sidechain: None,
                    },
                );
            }
            output
        })
    };
    let output = render(session.document());
    assert!(output[0][0][0] > 0.0);
    assert!(output[0][1024][1] < -0.01);
    assert!(output[1][1536][0] > 0.01);
    assert!(output[1][2048][1] < -0.01);
    for (input, sample) in [(0, 1536), (0, 2048), (1, 1024)] {
        assert!(
            output[input][sample]
                .iter()
                .all(|value| value.abs() < 1.0e-5)
        );
    }

    let saved = directory.path().join("chamber.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let stamp = session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    session.redo(stamp).unwrap();
    assert_eq!(render(session.document()), output);
    assert_eq!(render(&ProjectDocument::open(&saved).unwrap()), output);
}

#[test]
fn lens_controls_run_only_on_the_prepared_local_processor() {
    use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, EffectId, NodeId, Renderer};
    let ctx = Context::default();
    let app = desk(&ctx, 22);
    let session = &app.workspace.as_ref().unwrap().session;
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let readings = renderer.observe_effects();
    let effect = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    assert!(
        readings
            .iter()
            .any(|r| r.id == effect && r.observer.is_some())
    );
    for (kind, id, accepted) in [
        (22, 0, true),
        (22, 1, true),
        (22, 2, true),
        (22, 3, false),
        (3, 1, false),
    ] {
        let action = ndms_effects::DeviceAction {
            id,
            index: 0,
            value: 0.0,
        };
        if kind == 22 {
            assert!(!ndms_effects::accepts_builtin_action(kind, action));
        }
        let cmd = BuiltinDeviceAction::Audio {
            effect,
            kind,
            action,
        };
        assert_eq!(
            renderer.run_builtin_device_action(cmd),
            if accepted {
                BuiltinDeviceOutcome::Applied
            } else {
                BuiltinDeviceOutcome::Unsupported
            }
        );
    }
}

fn strata_request(app: &Desktop, id: u32, index: i32, value: f32) -> EffectTarget {
    target(
        app,
        EffectRequest::DeviceAction(ndms_effects::DeviceAction { id, index, value }),
    )
}

#[test]
fn local_strata_actions_validate_layers_and_do_not_expand_the_mcp_commands() {
    for (id, index, value, ok) in [
        (0, 0, 0.0, true),
        (5, 0, 0.0, true),
        (2, 1, 0.0, false),
        (6, -1, 0.0, false),
        (6, 0, 0.5, false),
        (6, 7, 1.0, true),
        (7, 0, -24.0, true),
        (7, 7, 12.0, true),
        (7, 0, 12.01, false),
        (7, 8, 1.0, false),
        (7, 2, f32::NAN, false),
        (8, 0, 0.0, false),
    ] {
        let action = ndms_effects::DeviceAction { id, index, value };
        assert_eq!(ndms_effects::accepts_live_action(15, action), ok);
        assert!(!ndms_effects::accepts_builtin_action(15, action));
    }
    let ctx = Context::default();
    let mut app = desk(&ctx, 15);
    let record = strata_request(&app, 0, 0, 0.0);
    assert!(app.card_request(&ctx, record).is_err());
    assert!(!app.strata_busy());
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
mod capture {
    use super::*;
    fn wait(app: &mut Desktop, ctx: &Context, condition: impl Fn(&Desktop) -> bool) {
        let start = Instant::now();
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                256.0,
                Default::default(),
                |_| {},
            );
            assert_eq!(app.playback.error, None);
            app.tick_strata(ctx);
            app.tick_card_job(ctx);
            if let Some(notice) = &app.notice {
                assert!(!notice.error, "{}", notice.message);
            }
            if condition(app) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(6),
                "take did not complete"
            );
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    fn ready(app: &Desktop) -> bool {
        !app.strata_busy()
            && app
                .playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
    }
    fn running() -> (Desktop, Context) {
        running_with_tempo(false, false)
    }

    fn running_with_tempo(set_tempo: bool, automated: bool) -> (Desktop, Context) {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        let mut manifest = serde_json::json!({
            "formatVersion":39,
            "transport":{"bpm":120,"timeSigNumerator":3,"timeSigDenominator":4},
            "tracks":[{"type":1,"name":"Tone","instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":64,"notes":[
                {"pitch":60,"start":0,"length":32,"velocity":0.8}
            ]}],
            "devices":[{"builtinKind":15,"params":[100,0,1,0,0,u8::from(set_tempo),0,0]}]}]
        });
        if automated {
            manifest["master"] = serde_json::json!({
                "automation":[{"target":6,"points":[{"beat":0,"value":124}]}]
            });
        }
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(manifest)
            .unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback
            .prepare_test_output(&ctx, session, Some(0.0))
            .unwrap();
        // The play request is visible before the first callback finishes
        // resetting the loop and publishing its scope. Wait for clock progress.
        wait(&mut app, &ctx, |a| {
            ready(a) && a.playback.playing && a.playback.beat > 0.0
        });
        (app, ctx)
    }

    #[test]
    fn utility_reset_clears_gain_once_on_the_running_card_and_rejects_stale_requests() {
        let ctx = Context::default();
        let mut app = desk(&ctx, 4);
        let reset = |app: &Desktop| {
            target(
                app,
                EffectRequest::DeviceAction(ndms_effects::DeviceAction {
                    id: 1,
                    index: 0,
                    value: 0.0,
                }),
            )
        };
        let device = reset(&app).device;
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 6.0,
                }],
            )
            .unwrap();
        let before = session.document().manifest().clone();
        app.playback
            .prepare_test_output(&ctx, session, None)
            .unwrap();
        wait(&mut app, &ctx, ready);
        let stale = reset(&app);
        app.card_request(&ctx, reset(&app)).unwrap();
        wait(&mut app, &ctx, ready);
        assert!(app.card_request(&ctx, stale).is_err());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0]["devices"][0]["params"][0], 0.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }

    #[test]
    fn strata_first_loop_sets_song_tempo_with_one_undo_and_keeps_an_active_tempo_lane() {
        for (enabled, automated) in [(true, false), (false, false), (true, true)] {
            let (mut app, ctx) = running_with_tempo(enabled, automated);
            let record = strata_request(&app, 0, 0, 0.0);
            let track = record.track;
            let device = record.device;
            let workspace = app.workspace.as_ref().unwrap();
            let before = workspace.session.stamp();
            let scope = |app: &Desktop| {
                let session = &app.workspace.as_ref().unwrap().session;
                let meters = app.playback.device_meters(session).unwrap();
                let observer = meters.effect(session, track, 0).unwrap().1;
                let mut scope = [0.0; 35];
                assert_eq!(observer.read_scope(&mut scope), scope.len());
                scope
            };
            let instance = scope(&app)[34];
            let lane = workspace.session.document().manifest()["master"]["automation"].clone();
            app.card_request(&ctx, record).unwrap();
            wait(&mut app, &ctx, |app| {
                let session = &app.workspace.as_ref().unwrap().session;
                app.playback
                    .device_meters(session)
                    .and_then(|m| m.effect(session, track, 0)?.1.strata_status())
                    .is_some_and(|status| status.recording)
            });
            let initial_beat = app.playback.beat;
            wait(&mut app, &ctx, |app| {
                app.playback.beat > initial_beat + 2.05
            });
            let workspace = app.workspace.as_ref().unwrap();
            assert_eq!(workspace.session.stamp(), before);
            assert_eq!(workspace.session.strata_state(device).unwrap(), None);

            let close = strata_request(&app, 2, 0, 0.0);
            app.card_request(&ctx, close).unwrap();
            wait(&mut app, &ctx, ready);
            let workspace = app.workspace.as_ref().unwrap();
            let session = &workspace.session;
            let take = session.strata_state(device).unwrap().unwrap();
            let info = ndms_session::StrataStateInfo::read(&mut take.as_slice(), take.len() as u64)
                .unwrap();
            assert_eq!(info.layers.len(), 1);
            assert_eq!(info.bars, 1);
            let bpm_from_loop =
                (18_000.0 * f64::from(info.sample_rate) / info.frames as f64).round() / 100.0;
            assert!((135.0..200.0).contains(&bpm_from_loop), "{bpm_from_loop}");
            let expected = if enabled && !automated {
                bpm_from_loop
            } else {
                120.0
            };
            let baseline = |s: &ProjectSession| {
                s.document().manifest()["transport"]["bpm"]
                    .as_f64()
                    .unwrap()
            };
            assert_eq!(baseline(session), expected);
            assert_eq!(session.document().manifest()["master"]["automation"], lane);
            assert_eq!(session.stamp().revision, before.revision + 1);
            let running_bpm = if automated { 124.0 } else { expected };
            assert_eq!(workspace.song.tempo.bpm_at(app.playback.beat), running_bpm);
            assert!(app.playback.playing);
            wait(&mut app, &ctx, |app| {
                app.playback
                    .studio_runtime(&app.workspace.as_ref().unwrap().session, false)
                    .launch
                    .is_ok_and(|clock| clock.playing && (clock.bpm - running_bpm).abs() < 1e-9)
            });

            let running_loop = scope(&app);
            assert_eq!(running_loop[0], 2.0, "first loop must keep playing");
            assert_eq!(
                running_loop[34], instance,
                "first loop processor was replaced"
            );
            let session = &mut app.workspace.as_mut().unwrap().session;
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("tempo.nota");
            ndms_storage::save_as(session.document(), &path).unwrap();
            let opened = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
            let reopened_id = opened
                .device_id(opened.track_id(0).unwrap(), DeviceKind::Audio, 0)
                .unwrap();
            assert_eq!(
                opened.strata_state(reopened_id).unwrap(),
                Some(take.clone())
            );
            assert_eq!(baseline(&opened), expected);
            assert_eq!(opened.document().manifest()["master"]["automation"], lane);

            session.undo(session.stamp()).unwrap();
            assert_eq!(session.strata_state(device).unwrap(), None);
            assert_eq!(baseline(session), 120.0);
            assert!(!session.can_undo());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.strata_state(device).unwrap(), Some(take));
            assert_eq!(baseline(session), expected);
        }
    }

    #[test]
    fn strata_tempo_keeps_the_first_loop_playing_when_another_card_folds() {
        let (mut app, ctx) = running_with_tempo(true, false);
        let record = strata_request(&app, 0, 0, 0.0);
        let track = record.track;
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.stamp();
        let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let read_scope = |app: &Desktop| {
            let session = &app.workspace.as_ref().unwrap().session;
            let meters = app.playback.device_meters(session).unwrap();
            let mut scope = [0.0; 35];
            assert_eq!(
                meters
                    .effect(session, track, 0)
                    .unwrap()
                    .1
                    .read_scope(&mut scope),
                scope.len()
            );
            scope
        };
        let instance = read_scope(&app)[34];

        app.card_request(&ctx, record).unwrap();
        wait(&mut app, &ctx, |app| read_scope(app)[0] == 1.0);
        let started = app.playback.beat;
        wait(&mut app, &ctx, |app| app.playback.beat > started + 2.05);
        let close = strata_request(&app, 2, 0, 0.0);
        app.card_request(&ctx, close).unwrap();
        wait(&mut app, &ctx, |app| {
            app.workspace.as_ref().unwrap().session.stamp() != before
        });
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, before.revision + 1);
        assert!(!app.playback.studio_ready(session));

        for folded in [true, false, true] {
            app.dispatch(
                crate::Action::Commands(vec![Command::SetDeviceFolded {
                    device: instrument,
                    folded,
                }]),
                &ctx,
            );
        }
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, before.revision + 4);
        let manifest = session.document().manifest();
        assert_eq!(manifest["tracks"][0]["instrument"]["folded"], true);
        assert_ne!(manifest["transport"]["bpm"], 120.0);

        wait(&mut app, &ctx, ready);
        let scope = read_scope(&app);
        assert_eq!(scope[0], 2.0, "first loop must keep playing");
        assert_eq!(scope[34], instance, "first loop processor was replaced");
    }

    #[test]
    fn strata_records_and_overdubs_on_the_software_clock_with_one_undo_per_take() {
        let (mut app, ctx) = running();
        let record = strata_request(&app, 0, 0, 0.0);
        let device = record.device;
        let track = record.track;
        let status = |app: &Desktop| {
            let session = &app.workspace.as_ref().unwrap().session;
            let meters = app.playback.device_meters(session).unwrap();
            meters.effect(session, track, 0).unwrap().1.strata_status()
        };
        app.card_request(&ctx, record).unwrap();
        wait(&mut app, &ctx, |a| status(a).is_some_and(|s| s.recording));
        assert!(app.strata_busy());
        assert!(!app.controller_launch_available());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.strata_state(device).unwrap(), None);
        let stale = strata_request(&app, 5, 0, 0.0);
        app.dispatch(crate::Action::Undo, &ctx);
        assert!(app.strata_busy());
        std::thread::sleep(Duration::from_millis(60));
        let close = strata_request(&app, 2, 0, 0.0);
        app.card_request(&ctx, close).unwrap();
        wait(&mut app, &ctx, ready);
        assert!(app.card_request(&ctx, stale).is_err());
        let bytes = |app: &Desktop| {
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .strata_state(device)
                .unwrap()
                .unwrap()
        };
        let first = bytes(&app);
        let info =
            ndms_session::StrataStateInfo::read(&mut first.as_slice(), first.len() as u64).unwrap();
        assert_eq!(info.layers.len(), 1);
        assert!(!info.layers[0].recording);
        assert!(
            first[info.layer_pcm_offset(0).unwrap() as usize..]
                .chunks_exact(4)
                .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
                .any(|sample| sample.abs() > 0.001)
        );
        let overdub = strata_request(&app, 1, 0, 0.0);
        app.card_request(&ctx, overdub).unwrap();
        wait(&mut app, &ctx, ready);
        let two = bytes(&app);
        let layers =
            ndms_session::StrataStateInfo::read(&mut two.as_slice(), two.len() as u64).unwrap();
        assert_eq!(layers.layers.len(), 2);
        assert_eq!(layers.frames, info.frames);
        assert!(layers.layers.iter().all(|layer| !layer.recording));
        for (id, value) in [(7, -6.0), (6, 1.0)] {
            let action = strata_request(&app, id, 1, value);
            app.card_request(&ctx, action).unwrap();
            wait(&mut app, &ctx, ready);
        }
        let mixed = bytes(&app);
        let info =
            ndms_session::StrataStateInfo::read(&mut mixed.as_slice(), mixed.len() as u64).unwrap();
        assert_eq!(info.layers[1].gain_db, -6.0);
        assert!(info.layers[1].muted);
        assert!(app.playback.playing);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("loops.nota");
        ndms_storage::save_as(app.workspace.as_ref().unwrap().session.document(), &path).unwrap();
        let opened = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
        let id = opened
            .device_id(opened.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        assert_eq!(opened.strata_state(id).unwrap().unwrap(), mixed);
        let clear = strata_request(&app, 5, 0, 0.0);
        app.card_request(&ctx, clear).unwrap();
        wait(&mut app, &ctx, ready);
        assert_eq!(status(&app).unwrap().layers, 0);
        app.playback.replace_project();
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.strata_state(device).unwrap(), None);
        for expected in [Some(mixed), None, Some(two), Some(first), None] {
            session.undo(session.stamp()).unwrap();
            if let Some(expected) = expected {
                assert_eq!(session.strata_state(device).unwrap(), Some(expected));
            }
        }
        assert!(!session.can_undo());
        assert_eq!(session.strata_state(device).unwrap(), None);
    }

    #[test]
    fn stopping_transport_stores_the_last_block_and_layer_edits_work_without_output() {
        let (mut app, ctx) = running();
        let record = strata_request(&app, 0, 0, 0.0);
        let track = record.track;
        let device = record.device;
        app.card_request(&ctx, record).unwrap();
        wait(&mut app, &ctx, |app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback
                .device_meters(session)
                .unwrap()
                .effect(session, track, 0)
                .unwrap()
                .1
                .strata_status()
                .is_some_and(|s| s.recording)
        });
        std::thread::sleep(Duration::from_millis(1050));
        app.playback.stop();
        app.tick_strata(&ctx);
        wait(&mut app, &ctx, ready);
        assert!(!app.playback.playing);
        app.playback.replace_project();
        let bytes = |app: &Desktop| {
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .strata_state(device)
                .unwrap()
        };
        let original = bytes(&app).unwrap();
        let info =
            ndms_session::StrataStateInfo::read(&mut original.as_slice(), original.len() as u64)
                .unwrap();
        assert!(info.frames > 0);
        assert!(!info.layers[0].recording);
        for (id, value) in [(7, -9.5), (6, 1.0)] {
            let request = strata_request(&app, id, 0, value);
            app.card_request(&ctx, request).unwrap();
            assert!(app.strata_busy());
            finish(&mut app, &ctx, false);
        }
        let changed = bytes(&app).unwrap();
        let updated =
            ndms_session::StrataStateInfo::read(&mut changed.as_slice(), changed.len() as u64)
                .unwrap();
        assert_eq!(updated.layers[0].gain_db, -9.5);
        assert!(updated.layers[0].muted);
        let start = info.layer_pcm_offset(0).unwrap() as usize;
        assert_eq!(changed[start..], original[start..]);
        let clear = strata_request(&app, 5, 0, 0.0);
        app.card_request(&ctx, clear).unwrap();
        finish(&mut app, &ctx, false);
        assert!(bytes(&app).is_none());
        for _ in 0..3 {
            let session = &mut app.workspace.as_mut().unwrap().session;
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(bytes(&app).unwrap(), original);
    }

    fn publish_session_edit(app: &mut Desktop, ctx: &Context) {
        let session = &mut app.workspace.as_mut().unwrap().session;
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::RenameTrack {
                    track,
                    name: "Take".into(),
                }],
            )
            .unwrap();
        app.revision_changed_for_graph(ctx, crate::GraphChange::SessionGates);
        wait(app, ctx, ready);
    }

    #[test]
    fn session_handoff_keeps_the_actual_strata_processor_observable_and_protects_the_take() {
        let (mut app, ctx) = running();
        publish_session_edit(&mut app, &ctx);
        let record = strata_request(&app, 0, 0, 0.0);
        let track = record.track;
        let device = record.device;
        app.card_request(&ctx, record).unwrap();
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        wait(&mut app, &ctx, |app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback
                .device_meters(session)
                .and_then(|m| m.effect(session, track, 0)?.1.strata_status())
                .is_some_and(|status| status.recording)
        });
        app.dispatch(crate::Action::UndoPaletteItem(stamp), &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert!(!app.palette_available());
        std::thread::sleep(Duration::from_millis(50));
        app.dispatch(crate::Action::Stop, &ctx);
        wait(&mut app, &ctx, ready);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.strata_state(device).unwrap().is_some());
        assert!(app.palette_available());
    }

    #[test]
    fn output_replaced_during_copy_reloads_the_committed_strata_loop() {
        let (mut app, ctx) = running();
        let record = strata_request(&app, 0, 0, 0.0);
        let device = record.device;
        let track = record.track;
        app.card_request(&ctx, record).unwrap();
        wait(&mut app, &ctx, |app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback
                .device_meters(session)
                .and_then(|m| m.effect(session, track, 0)?.1.strata_status())
                .is_some_and(|s| s.recording)
        });
        std::thread::sleep(Duration::from_millis(70));
        app.playback.stop();
        let start = Instant::now();
        while app.card_job.is_none() {
            app.tick_strata(&ctx);
            assert!(app.strata_busy() && start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(4));
        }
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.replace_project();
        app.playback
            .prepare_test_output(&ctx, session, Some(0.0))
            .unwrap();
        let pending = app.card_job.take().unwrap();
        wait(&mut app, &ctx, |a| ready(a) && a.playback.playing);
        app.card_job = Some(pending);
        wait(&mut app, &ctx, ready);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.strata_state(device).unwrap().is_some());
        let meter = app.playback.device_meters(session).unwrap();
        assert_eq!(
            meter
                .effect(session, track, 0)
                .unwrap()
                .1
                .strata_status()
                .unwrap()
                .layers,
            1
        );
    }

    #[test]
    fn replacing_output_does_not_attach_an_old_capture_to_a_new_renderer() {
        let (mut app, ctx) = running();
        let record = strata_request(&app, 0, 0, 0.0);
        let device = record.device;
        app.card_request(&ctx, record).unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.replace_project();
        app.playback
            .prepare_test_output(&ctx, session, Some(0.0))
            .unwrap();
        app.tick_strata(&ctx);
        assert!(!app.strata_busy());
        assert!(app.notice.as_ref().is_some_and(|n| n.error));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.strata_state(device).unwrap().is_none());
        assert!(!session.can_undo());
    }
}

fn write_chamber_wav<const N: usize>(path: &Path, rate: u32, frames: &[[f32; N]]) {
    let size = std::mem::size_of_val(frames) as u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(3_u16.to_le_bytes());
    wav.extend((N as u16).to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 4 * N as u32).to_le_bytes());
    wav.extend((4 * N as u16).to_le_bytes());
    wav.extend(32_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(
        frames
            .as_flattened()
            .iter()
            .flat_map(|sample| sample.to_le_bytes()),
    );
    std::fs::write(path, wav).unwrap();
}

fn chamber_file_state(app: &Desktop) -> Vec<u8> {
    let doc = app.workspace.as_ref().unwrap().session.document();
    let reference = doc.manifest()["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap();
    std::fs::read(doc.resolve_bundle_file(reference).unwrap()).unwrap()
}

// Chamber.cpp:564–608 at ea4778c2. Three inputs keep the first stereo pair.
// Exactly eight frames are legal after trimming. A shorter replacement must be atomic.
#[test]
fn chamber_three_channel_wav_saves_stereo_and_rejects_seven_frames_atomically() {
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("pulse.wav");
    let mut app = desk(&ctx, 20);
    let load = |app: &mut Desktop| {
        let request = target(app, EffectRequest::LoadIr(Some(source.clone())));
        app.card_request(&ctx, request).unwrap();
    };
    let mut frames = [[0.; 3]; 8];
    frames[0] = [0.5, -0.25, 1.0];
    frames[7] = [-0.375, 0.125, -0.75];
    write_chamber_wav(&source, 48_000, &frames);
    assert!(ndms_import::decode(&source).is_err());
    load(&mut app);
    finish(&mut app, &ctx, false);
    let state = chamber_file_state(&app);
    assert_eq!(&state[28..32], &2u32.to_le_bytes());
    assert_eq!(&state[32..36], &8u32.to_le_bytes());
    assert_eq!(
        state[36..],
        frames
            .iter()
            .flat_map(|frame| frame[..2].iter().flat_map(|sample| sample.to_le_bytes()))
            .collect::<Vec<_>>()
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let previous = session.document().manifest().clone();
    let stamp = session.stamp();
    write_chamber_wav(&source, 48_000, &frames[..7]);
    load(&mut app);
    finish(&mut app, &ctx, true);
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .message
            .contains("not a valid Chamber impulse response")
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &previous);
    assert_eq!(chamber_file_state(&app), state);
}

// Chamber.cpp:568–600 measures the peak and onset across *all* source channels
// before reducing to four paths. The 20-second cap in Chamber.h:277 starts at first−8.
#[test]
fn chamber_wide_wav_measures_all_channels_before_selecting_four_and_capping_length() {
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("five.wav");
    let mut frames = vec![[0.0; 5]; 8_000 * 21];
    frames[2][0] = 0.0009;
    frames[4][1] = 0.001;
    frames[32][4] = -1.;
    frames[52] = [0.1, 0.2, 0.3, 0.4, 0.5];
    frames[160_023][2] = -0.25;
    frames[160_024][0] = 0.8;
    write_chamber_wav(&path, 8000, &frames);
    let mut app = desk(&ctx, 20);
    let request = target(&app, EffectRequest::LoadIr(Some(path)));
    app.card_request(&ctx, request).unwrap();
    finish(&mut app, &ctx, false);
    let state = chamber_file_state(&app);
    assert_eq!(&state[28..32], &4u32.to_le_bytes());
    assert_eq!(&state[32..36], &160_000u32.to_le_bytes());
    assert!(
        state[36..]
            .chunks_exact(4)
            .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
            .eq(frames[24..160_024]
                .iter()
                .flat_map(|frame| frame[..4].iter().copied()))
    );
}

// Save the projected paths, never a reference to the multichannel input or discarded samples.
#[test]
fn chamber_projected_impulses_replay_after_undo_redo_and_reopen() {
    use ndms_effects::{Effect, ProcessContext};
    use ndms_project::ProjectDocument;

    fn replay(document: &ProjectDocument) -> Vec<[f32; 2]> {
        let mut row = document.manifest()["tracks"][0]["devices"][0].clone();
        let path = document
            .resolve_bundle_file(row["state"].as_str().unwrap())
            .unwrap();
        let state = std::fs::read(path).unwrap();
        for (index, value) in [(0, 0.), (3, 0.), (11, 0.), (14, 1.), (43, 1.)] {
            row["params"][index] = serde_json::json!(value);
        }
        let mut effect = Effect::prepare_with_state(&row, Some(&state), 48_000, 128).unwrap();
        let mut out = vec![[0.; 2]; 4096];
        out[2048] = [0.75, -0.5];
        for (block, frames) in out.chunks_mut(128).enumerate() {
            effect.process(
                frames,
                ProcessContext {
                    start_frame: (block * 128) as u64,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }
        out
    }

    for wide in [false, true] {
        let ctx = Context::default();
        let mut app = desk(&ctx, 20);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.wav");
        let mut frames = vec![[0.; 5]; 1024];
        frames[64][if wide { 4 } else { 2 }] = 1.;
        frames[128][0] = 0.25;
        frames[256][1] = -0.5;
        if wide {
            frames[384][2] = 0.75;
            frames[512][3] = -1.;
            write_chamber_wav(&path, 48000, &frames);
        } else {
            let three = frames
                .iter()
                .map(|frame| [frame[0], frame[1], frame[2]])
                .collect::<Vec<_>>();
            write_chamber_wav(&path, 48000, &three);
        }
        let request = target(&app, EffectRequest::LoadIr(Some(path.clone())));
        app.card_request(&ctx, request).unwrap();
        finish(&mut app, &ctx, false);
        std::fs::remove_file(path).unwrap();
        let session = &mut app.workspace.as_mut().unwrap().session;
        let output = replay(session.document());
        let offset = 2048 - (64 - 8);
        assert!(output[offset + 128][0] > 0.01);
        // Chamber.cpp:805–811 and ChamberKernel.h:81–84 feed summed input to
        // both stereo paths in True stereo mode. The second tap stays negative.
        assert!(output[offset + 256][1] < -0.01);
        if wide {
            assert!(output[offset + 384][0] < -0.01);
            assert!(output[offset + 512][1] > 0.01);
        } else {
            assert!(output[offset + 64].iter().all(|s| s.abs() < 1e-5));
        }
        let saved = dir.path().join("project.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let stamp = session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
        session.redo(stamp).unwrap();
        assert_eq!(replay(session.document()), output);
        assert_eq!(replay(&ProjectDocument::open(&saved).unwrap()), output);
    }
}
