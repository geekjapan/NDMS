// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{
    collections::VecDeque,
    f32::consts::FRAC_1_SQRT_2,
    fs::{self, File, Permissions},
    os::{fd::FromRawFd, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use ndms_engine::{
    HostedNode, HostedOfflineRenderer, PreparedHostedInsert, PreparedOfflineHostedInsert, Renderer,
};
use ndms_media::Audio;
use ndms_plugins::{
    BLOCK_FRAMES, ParameterTiming, PlaybackConfig, PluginCommand, PluginControl, PluginDescriptor,
    PluginError, PluginEvent, PluginHost, PluginId, PluginInfo, PluginState,
    start_playback_for_callback,
    wire::{self, Reply, Request},
};
use ndms_project::ProjectDocument;
use serde_json::json;

const ID: PluginId = PluginId::AppleLowPass;
const SYNTH: PluginId = PluginId::Vst2(0x4e444d53);
const RATE: u32 = 48_000;
const IMPULSE: usize = 253;
const INTRINSIC: usize = 17;
const OFFLINE_MODE_DELAY: usize = 7;
const TIMEOUT: Duration = Duration::from_secs(5);
const MOCK_WORKER: &str = "NDMS_TILE_PIPELINE_MOCK_WORKER";

fn quote_shell(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

fn synthetic_worker_command(root: &Path) -> PathBuf {
    let worker = root.join("worker");
    let exe = quote_shell(&std::env::current_exe().unwrap());
    let gate = quote_shell(&root.join("run-dsp"));
    fs::write(
        &worker,
        format!(
            "#!/bin/sh\n{MOCK_WORKER}={gate} exec {exe} --exact offline_impulse_and_parallel_path_stay_aligned_across_partitions \\
                3<&0 4>&1 </dev/null >/dev/null\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, Permissions::from_mode(0o700)).unwrap();
    worker
}

fn fixture(root: &Path) -> (PathBuf, ProjectDocument) {
    let worker = synthetic_worker_command(root);
    for (name, impulse) in [("hosted", [0.5, 0.0]), ("direct", [0.0, 0.25])] {
        let mut frames = vec![[0.0; 2]; 2_048];
        frames[IMPULSE] = impulse;
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join(format!("{name}.wav")))
        .unwrap();
    }
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "tracks": [
                {
                    "type": 0, "volume": 1.0,
                    "audioClips": [{"sample": "hosted.wav", "startBeat": 0}],
                    "devices": [{"builtinKind": -1, "pluginId": ID.to_string()}]
                },
                {
                    "type": 0, "volume": 1.0,
                    "audioClips": [{"sample": "direct.wav", "startBeat": 0}]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    (worker, ProjectDocument::open(root).unwrap())
}

fn synthetic_worker(gate: &Path) {
    // The fixture inherits the protocol sockets on fd 3/4 to keep libtest output off the wire.
    let stream = |socket| {
        // SAFETY: dup either fails or gives us a new descriptor owned solely by this File.
        let fd = unsafe { libc::dup(socket) };
        assert!(fd >= 0, "missing worker channel");
        unsafe { File::from_raw_fd(fd) }
    };
    let (mut input, mut output) = (stream(3), stream(4));
    let instrument = gate.with_file_name("capture-midi").is_file();
    let mut info = PluginInfo {
        descriptor: PluginDescriptor {
            sidechain: None,
            id: if instrument { SYNTH } else { ID },
            name: "Synthetic delay".into(),
            vendor: None,
            category: None,
            version: 1,
            instrument,
        },
        sample_rate: f64::from(RATE),
        latency_frames: INTRINSIC as u32,
        parameter_timing: ParameterTiming::SampleOffset,
        supports_offline_info: gate.with_file_name("report-latency").is_file(),
        instrument,
        parameters: vec![],
    };
    let mut offline_mode = false;
    let mut intrinsic = INTRINSIC;
    let mut delay = VecDeque::from(vec![[0.0; 2]; intrinsic]);
    while let Some(request) = wire::read(&mut input).unwrap() {
        let reply = match request {
            Request::Open { id, sample_rate } => {
                assert!(!instrument);
                assert_eq!((id, sample_rate), (ID, f64::from(RATE)));
                Reply::Info(info.clone())
            }
            Request::OpenBinary {
                id,
                sample_rate,
                path,
            } => {
                assert!(instrument);
                assert_eq!((id, sample_rate), (SYNTH, f64::from(RATE)));
                assert_eq!(fs::read(path).unwrap(), b"synthetic instrument");
                Reply::Info(info.clone())
            }
            Request::Process { .. } if gate.with_file_name("short-reply").is_file() => {
                Reply::Audio(vec![[1.0; 2]; 63])
            }
            Request::Process { midi, .. } if instrument => {
                let mut audio = vec![[0.0; 2]; BLOCK_FRAMES];
                for event in &midi {
                    if event.data[0] & 0xf0 == 0x90 {
                        audio[event.frame_offset as usize] = [0.25; 2];
                    }
                }
                if !midi.is_empty() {
                    let tmp = gate.with_file_name("incoming-midi");
                    fs::write(&tmp, serde_json::to_vec(&midi).unwrap()).unwrap();
                    fs::rename(tmp, gate.with_file_name("received-midi")).unwrap();
                }
                Reply::Audio(audio)
            }
            Request::Process { input, .. } => {
                if !gate.is_file() {
                    fs::write(gate.with_file_name("entered-dsp"), []).unwrap();
                }
                let deadline = Instant::now() + TIMEOUT;
                while !gate.is_file() {
                    assert!(Instant::now() < deadline, "synthetic DSP gate timed out");
                    thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(input.len(), 64);
                Reply::Audio(
                    input
                        .into_iter()
                        .map(|frame| {
                            delay.push_back(frame.map(|sample| sample * 0.5));
                            delay.pop_front().unwrap()
                        })
                        .collect(),
                )
            }
            Request::RestoreState(state) => {
                intrinsic = usize::from(state.as_bytes()[0]);
                let latency = intrinsic + usize::from(offline_mode) * OFFLINE_MODE_DELAY;
                delay = VecDeque::from(vec![[0.0; 2]; latency]);
                info.latency_frames = latency as u32;
                Reply::Done
            }
            Request::Reset => {
                delay = VecDeque::from(vec![[0.0; 2]; info.latency_frames as usize]);
                Reply::Done
            }
            Request::SetOffline {
                offline,
                return_info,
            } => {
                assert_eq!(return_info, info.supports_offline_info);
                if offline != offline_mode && info.supports_offline_info {
                    offline_mode = offline;
                    let latency = intrinsic + usize::from(offline_mode) * OFFLINE_MODE_DELAY;
                    delay = VecDeque::from(vec![[0.0; 2]; latency]);
                    info.latency_frames = latency as u32;
                }
                if return_info {
                    Reply::Info(info.clone())
                } else {
                    Reply::Done
                }
            }
            Request::Close => {
                wire::write(&mut output, &Reply::Done).unwrap();
                return;
            }
            _ => panic!("unexpected synthetic worker request"),
        };
        wire::write(&mut output, &reply).unwrap();
    }
}

fn impulses(frames: &[[f32; 2]]) -> Vec<(usize, [f32; 2])> {
    frames
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, frame)| frame != [0.0; 2])
        .collect()
}

#[test]
fn offline_impulse_and_parallel_path_stay_aligned_across_partitions() {
    if let Some(gate) = std::env::var_os(MOCK_WORKER) {
        synthetic_worker(Path::new(&gate));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let (worker, document) = fixture(root.path());
    fs::write(root.path().join("run-dsp"), []).unwrap();
    let host = PluginHost::open(&worker, ID, RATE, TIMEOUT).unwrap();
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
    let mut renderer = HostedOfflineRenderer::prepare(&document, RATE, vec![insert]).unwrap();

    for partition in [1, 17, 63, 64, 65, 127, 128, 129, 512] {
        renderer.seek(0).unwrap();
        let rendered = renderer.render(512, partition).unwrap();
        assert_eq!(
            impulses(&rendered.frames),
            [(
                IMPULSE + 64 + INTRINSIC,
                [0.25, 0.25].map(|sample| sample * FRAC_1_SQRT_2)
            )]
        );
    }
}

#[test]
fn realtime_impulse_stays_aligned_when_callback_has_to_use_dry_fallback() {
    const CALLBACK: usize = 512;
    let root = tempfile::tempdir().unwrap();
    let (worker, document) = fixture(root.path());
    let (mut control, endpoint) = start_playback_for_callback(
        PlaybackConfig {
            worker,
            id: ID,
            sample_rate: RATE,
            initial_state: None,
            timeout: TIMEOUT,
        },
        CALLBACK,
    )
    .unwrap();
    let event = next_event(&mut control);
    assert!(matches!(event, PluginEvent::Ready(_)), "{event:?}");
    let insert = PreparedHostedInsert::new(
        HostedNode::Track(0),
        0,
        endpoint,
        Arc::new(Mutex::new(control)),
    )
    .unwrap();
    let mut renderer =
        Renderer::prepare_with_hosted_inserts(&document, RATE, vec![insert]).unwrap();
    let latency = 64 + INTRINSIC;
    assert_eq!(renderer.main_latency(), latency);
    assert_eq!(renderer.track_tap_latency(0), Some(latency));
    let mut rendered = [[0.0; 2]; 2 * CALLBACK + BLOCK_FRAMES];
    let (first, rest) = rendered.split_at_mut(CALLBACK);
    let (second, third) = rest.split_at_mut(CALLBACK);
    renderer.process(first);
    renderer.process(second);
    // The first tile primes the pipeline. Both callbacks finish with the worker gated.
    let missed = (2 * CALLBACK / 64 - 1) as u64;
    assert_eq!(renderer.hosted_telemetry().underruns, missed);

    fs::write(root.path().join("run-dsp"), []).unwrap();
    renderer
        .wait_for_pending_hosted_insert_wet(Instant::now() + TIMEOUT)
        .unwrap();
    renderer.process(third);
    let telemetry = renderer.hosted_telemetry();
    assert_eq!(telemetry.underruns, missed);
    assert_eq!(telemetry.late_blocks, missed);
    assert_eq!(
        impulses(&rendered),
        [(
            IMPULSE + latency,
            [0.5, 0.25].map(|sample| sample * FRAC_1_SQRT_2)
        )]
    );
}

#[test]
fn short_host_reply_keeps_live_audio_aligned_and_stops_offline_rendering() {
    let root = tempfile::tempdir().unwrap();
    let (worker, document) = fixture(root.path());
    fs::write(root.path().join("short-reply"), []).unwrap();

    let host = PluginHost::open(&worker, ID, RATE, TIMEOUT).unwrap();
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
    let mut offline = HostedOfflineRenderer::prepare(&document, RATE, vec![insert]).unwrap();
    assert!(offline.render(512, 129).is_err());
    assert!(offline.render(64, 64).is_err());

    let (mut control, endpoint) = start_playback_for_callback(
        PlaybackConfig {
            worker,
            id: ID,
            sample_rate: RATE,
            initial_state: None,
            timeout: TIMEOUT,
        },
        129,
    )
    .unwrap();
    assert!(matches!(next_event(&mut control), PluginEvent::Ready(_)));
    let control = Arc::new(Mutex::new(control));
    let insert =
        PreparedHostedInsert::new(HostedNode::Track(0), 0, endpoint, control.clone()).unwrap();
    let mut live = Renderer::prepare_with_hosted_inserts(&document, RATE, vec![insert]).unwrap();
    let mut output = [[0.0; 2]; 512];
    live.process(&mut output[..63]);
    live.process(&mut output[63..64]);
    assert!(matches!(
        next_event(&mut control.lock().unwrap()),
        PluginEvent::Failed(PluginError::Protocol(_))
    ));
    for block in output[64..].chunks_mut(129) {
        live.process(block);
    }
    assert_eq!(live.hosted_telemetry().unavailable, 1);
    assert_eq!(
        impulses(&output),
        [(
            IMPULSE + 64 + INTRINSIC,
            [0.5, 0.25].map(|sample| sample * FRAC_1_SQRT_2)
        )]
    );
}

#[test]
fn independent_hosted_workers_and_clip_lookahead_share_the_device_graph() {
    const CALLBACK: usize = 512;
    let root = tempfile::tempdir().unwrap();
    let (first, document) = fixture(root.path());
    let second_root = root.path().join("second");
    fs::create_dir(&second_root).unwrap();
    let second = synthetic_worker_command(&second_root);

    let mut manifest = document.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["armed"] = json!(true);
    let mut third = tracks[0].clone();
    third["armed"] = json!(false);
    third["audioClips"] = tracks[1]["audioClips"].clone();
    tracks.push(third);
    // Two live detectors use the same device pool as the clip cache. They
    // must not add a second tile of delay to the independent hosted routes.
    for key in [0, 2] {
        tracks.push(json!({
            "type":0, "armed":true, "mainOutput":-1,
            "audioClips":[{"sample":"direct.wav"}],
            "devices":[{"builtinKind":1, "sidechainSource":key}]
        }));
    }
    let document = document.with_manifest(manifest).unwrap();

    let inserts = [(0, first), (2, second)]
        .into_iter()
        .map(|(track, worker)| {
            let (mut control, endpoint) = start_playback_for_callback(
                PlaybackConfig {
                    worker,
                    id: ID,
                    sample_rate: RATE,
                    initial_state: None,
                    timeout: TIMEOUT,
                },
                CALLBACK,
            )
            .unwrap();
            let event = next_event(&mut control);
            assert!(matches!(event, PluginEvent::Ready(_)), "{event:?}");
            PreparedHostedInsert::new(
                HostedNode::Track(track),
                0,
                endpoint,
                Arc::new(Mutex::new(control)),
            )
            .unwrap()
        })
        .collect();
    let mut renderer = Renderer::prepare_with_hosted_inserts(&document, RATE, inserts).unwrap();
    let observer = renderer
        .enable_device_workers(&document, 0, Some(Default::default()), Some(2))
        .unwrap()
        .expect("hosted processing can coexist with arrangement clip workers");
    assert_eq!(observer.insert_capacity(), 1);
    assert_eq!(renderer.main_latency(), 64 + INTRINSIC);
    assert_eq!(
        renderer.hosted_telemetry().minimum_pipeline_frames,
        CALLBACK as u64
    );

    let mut rendered = [[0.0; 2]; 2 * CALLBACK];
    let began = renderer.begin_device_hybrid_callback().unwrap();
    renderer.process(&mut rendered[..64]);
    renderer.finish_device_hybrid_callback(64, began);
    let stats = observer.stats(true);
    assert_eq!(stats.anticipative_tracks, 2);
    assert_eq!(stats.live_tracks, 3);
    assert!(stats.cache_hits > 0);

    let worker_roots = [root.path(), second_root.as_path()];
    let deadline = Instant::now() + TIMEOUT;
    while !worker_roots
        .iter()
        .all(|root| root.join("entered-dsp").is_file())
    {
        assert!(
            Instant::now() < deadline,
            "both hosted DSP workers must start before release"
        );
        thread::sleep(Duration::from_millis(1));
    }
    for root in worker_roots {
        fs::write(root.join("run-dsp"), []).unwrap();
    }
    for tile in rendered[64..].chunks_exact_mut(64) {
        renderer
            .wait_for_pending_hosted_insert_wet(Instant::now() + TIMEOUT)
            .unwrap();
        let began = renderer.begin_device_hybrid_callback().unwrap();
        renderer.process(tile);
        renderer.finish_device_hybrid_callback(tile.len(), began);
    }

    let telemetry = renderer.hosted_telemetry();
    assert_eq!(telemetry.inserts, 2);
    assert_eq!(telemetry.underruns, 0);
    assert_eq!(
        impulses(&rendered),
        [(
            IMPULSE + 64 + INTRINSIC,
            [
                0.25 * FRAC_1_SQRT_2,
                0.25 * FRAC_1_SQRT_2 + 0.125 * FRAC_1_SQRT_2
            ]
        )]
    );
}

fn next_event(control: &mut PluginControl) -> PluginEvent {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(event) = control.poll_event() {
            return event;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn state_restore_updates_native_latency_in_the_selected_processing_mode() {
    const RESTORED: u8 = 29;
    let root = tempfile::tempdir().unwrap();
    let (worker, document) = fixture(root.path());
    fs::write(root.path().join("report-latency"), []).unwrap();
    fs::write(root.path().join("run-dsp"), []).unwrap();

    let mut host = PluginHost::open(&worker, ID, RATE, TIMEOUT).unwrap();
    host.set_offline(true).unwrap();
    assert_eq!(
        host.info().latency_frames as usize,
        INTRINSIC + OFFLINE_MODE_DELAY
    );
    host.restore_state(&PluginState::from_bytes(ID, vec![RESTORED]).unwrap())
        .unwrap();
    let native_latency = usize::from(RESTORED) + OFFLINE_MODE_DELAY;
    assert_eq!(host.info().latency_frames as usize, native_latency);
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
    let mut renderer = HostedOfflineRenderer::prepare(&document, RATE, vec![insert]).unwrap();
    assert_eq!(
        renderer.prepare_track_capture(0).unwrap(),
        64 + native_latency
    );

    let rendered = renderer.render(512, 127).unwrap();
    assert_eq!(
        impulses(&rendered.frames),
        [(
            IMPULSE + 64 + native_latency,
            [0.25, 0.25].map(|sample| sample * FRAC_1_SQRT_2),
        )]
    );
}

#[test]
fn changed_live_latency_requires_preparation_and_keeps_fallback_aligned() {
    const CALLBACK: usize = 512;
    const INITIAL: u8 = 29;
    let root = tempfile::tempdir().unwrap();
    let (worker, document) = fixture(root.path());
    fs::write(root.path().join("report-latency"), []).unwrap();
    fs::write(root.path().join("run-dsp"), []).unwrap();
    let (mut control, endpoint) = start_playback_for_callback(
        PlaybackConfig {
            worker,
            id: ID,
            sample_rate: RATE,
            initial_state: Some(PluginState::from_bytes(ID, vec![INITIAL]).unwrap()),
            timeout: TIMEOUT,
        },
        CALLBACK,
    )
    .unwrap();
    let PluginEvent::Ready(info) = next_event(&mut control) else {
        panic!("expected ready after startup state restore");
    };
    assert_eq!(info.latency_frames, u32::from(INITIAL));

    let latency = 64 + usize::from(INITIAL);
    assert_eq!(endpoint.latency_frames() as usize, latency);
    let control = Arc::new(Mutex::new(control));
    let insert =
        PreparedHostedInsert::new(HostedNode::Track(0), 0, endpoint, control.clone()).unwrap();
    let mut renderer =
        Renderer::prepare_with_hosted_inserts(&document, RATE, vec![insert]).unwrap();
    let mut control = control.lock().unwrap();
    control
        .try_command(PluginCommand::RestoreState(
            PluginState::from_bytes(ID, vec![INITIAL]).unwrap(),
        ))
        .unwrap();
    let event = next_event(&mut control);
    assert!(matches!(event, PluginEvent::StateRestored), "{event:?}");

    control
        .try_command(PluginCommand::RestoreState(
            PluginState::from_bytes(ID, vec![INITIAL + 2]).unwrap(),
        ))
        .unwrap();
    let event = next_event(&mut control);
    assert!(
        matches!(event, PluginEvent::Failed(PluginError::Protocol(_))),
        "{event:?}"
    );
    drop(control);

    assert_eq!(renderer.main_latency(), latency);
    assert_eq!(renderer.hosted_telemetry().unavailable, 1);
    let mut rendered = [[0.0; 2]; 2 * CALLBACK];
    for callback in rendered.chunks_exact_mut(CALLBACK) {
        renderer.process(callback);
    }
    assert_eq!(
        impulses(&rendered),
        [(
            IMPULSE + latency,
            [0.5, 0.25].map(|sample| sample * FRAC_1_SQRT_2),
        )]
    );
}

#[test]
fn instrument_worker_receives_the_same_member_messages_live_offline_and_in_a_rack() {
    use ndms_engine::PreparedOfflineRackInstrument;
    use ndms_racks::{Chain, Child, HostedInstrumentAddress, RackKind, RackState};

    let address = HostedInstrumentAddress {
        drum: None,
        chain: 0,
    };
    for rack in [false, true] {
        let mut doc = ProjectDocument::new();
        let instrument = if rack {
            let mut state = RackState::empty(RackKind::Instrument);
            state.chains.push(Chain {
                instrument: Child {
                    plugin_id: SYNTH.to_string(),
                    ..Child::default()
                },
                ..Chain::default()
            });
            let (project, reference) = doc.with_plugin_state(&state.encode().unwrap()).unwrap();
            doc = project;
            json!({"kind":3,"state":reference})
        } else {
            json!({"kind":-1,"pluginId":SYNTH.to_string()})
        };
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":1,"instrument":instrument,"midiClips":[{"lengthBeats":1,
                    "notes":[{"pitch":60,"start":5.0/24000.0,"length":32.0/24000.0,
                        "mpe":{"bendRoute":[0,1536],"bend":[0,24],"pressure":[0,1],"slide":[0,0]}}]
                }]}]
            }))
            .unwrap();

        for live in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let worker = synthetic_worker_command(root.path());
            fs::write(root.path().join("capture-midi"), []).unwrap();
            let received = root.path().join("received-midi");
            let path = root.path().join("synth.so");
            fs::write(&path, b"synthetic instrument").unwrap();
            let approval =
                ndms_plugins::StagedBinary::stage(ndms_plugins::BinaryFormat::Vst2, &path)
                    .unwrap()
                    .approve();
            if live {
                let (mut control, endpoint) = ndms_plugins::start_binary_playback_for_callback(
                    PlaybackConfig {
                        worker,
                        id: SYNTH,
                        sample_rate: RATE,
                        initial_state: None,
                        timeout: TIMEOUT,
                    },
                    &approval,
                    BLOCK_FRAMES,
                )
                .unwrap();
                assert!(
                    matches!(next_event(&mut control),PluginEvent::Ready(info) if info.instrument)
                );
                let control = Arc::new(Mutex::new(control));
                let insert = if rack {
                    PreparedHostedInsert::new_rack_instrument(0, address, endpoint, control)
                } else {
                    PreparedHostedInsert::new_instrument(0, endpoint, control)
                }
                .unwrap();
                let mut renderer =
                    Renderer::prepare_with_hosted_inserts(&doc, RATE, vec![insert]).unwrap();
                renderer.process(&mut [[0.0; 2]; BLOCK_FRAMES]);
                let deadline = Instant::now() + TIMEOUT;
                while !received.is_file() {
                    assert!(
                        Instant::now() < deadline,
                        "no MIDI packet from instrument worker"
                    );
                    thread::sleep(Duration::from_millis(1));
                }
            } else {
                let host =
                    PluginHost::open_binary(&worker, SYNTH, &approval, RATE, TIMEOUT).unwrap();
                let mut renderer = if rack {
                    let insert = PreparedOfflineRackInstrument::new(0, address, host).unwrap();
                    HostedOfflineRenderer::prepare_with_rack_plugins(
                        &doc,
                        RATE,
                        vec![],
                        vec![],
                        vec![insert],
                        &Default::default(),
                        ndms_engine::StreamingPolicy::Memory,
                    )
                } else {
                    let insert = PreparedOfflineHostedInsert::new_instrument(0, host).unwrap();
                    HostedOfflineRenderer::prepare(&doc, RATE, vec![insert])
                }
                .unwrap();
                let audio = renderer.render(128, 17).unwrap();
                assert!(audio.frames.iter().flatten().any(|x| x.abs() > 1e-5));
            }
            let events: Vec<ndms_plugins::MidiEvent> =
                serde_json::from_slice(&fs::read(received).unwrap()).unwrap();
            let messages: Vec<_> = events
                .iter()
                .map(|event| (event.frame_offset, event.data, event.note_id))
                .collect();
            assert_eq!(
                messages,
                [
                    (5, [0x91, 60, 127], Some(0)),
                    (5, [0xe1, 127, 95], None),
                    (5, [0xd1, 127, 0], None),
                    (5, [0xb1, 74, 0], None),
                    (37, [0x81, 60, 0], Some(0)),
                    (37, [0xe1, 0, 64], None),
                    (37, [0xd1, 0, 0], None),
                    (37, [0xb1, 74, 64], None)
                ]
            );
        }
    }
}
