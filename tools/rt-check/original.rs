// SPDX-License-Identifier: AGPL-3.0-only

mod paced;

#[allow(dead_code)]
mod original_abi {
    include!("../reference/abi.rs");

    use super::paced::{
        Args, BLOCK, Case, P18_BEATS, P18_LOOP_DURATION_BEATS, SAMPLES, SoftwareCallback,
    };
    use std::path::Path;
    use std::time::Instant;

    #[repr(C)]
    struct Note {
        pitch: i32,
        start: f64,
        length: f64,
        velocity: f32,
        expression: i32,
        articulation: i32,
        muted: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MosaicStatus {
        state: i32,
        files_done: i32,
        files_total: i32,
        missing: i32,
        zones: i32,
        serial: i32,
        disk_done: i64,
        disk_total: i64,
        ram_bytes: i64,
    }

    unsafe extern "C" {
        fn nota_clip_set_arrangement_loop(
            engine: Handle,
            track: i32,
            clip: i32,
            begin: f64,
            end: f64,
            offset: f64,
            duration: f64,
            checkpoint: i32,
        ) -> i32;
        fn nota_device_param_count(engine: Handle, track: i32, device: i32) -> i32;
        fn nota_device_param_name(
            engine: Handle,
            track: i32,
            device: i32,
            param: i32,
        ) -> *const c_char;
        fn nota_track_set_device_bypassed(
            engine: Handle,
            track: i32,
            device: i32,
            bypass: i32,
        ) -> i32;
        fn nota_track_device_bypassed(engine: Handle, track: i32, device: i32) -> i32;
        fn nota_track_latency_samples(engine: Handle, track: i32) -> i32;
        fn nota_device_set_sidechain_source(engine: Handle, track: i32, device: i32, source: i32);
        fn nota_device_sidechain_source(engine: Handle, track: i32, device: i32) -> i32;
        fn nota_device_set_sidechain_tap_pre(engine: Handle, track: i32, device: i32, pre: i32);
        fn nota_device_sidechain_tap_pre(engine: Handle, track: i32, device: i32) -> i32;
        fn nota_device_layer_wave(
            engine: Handle,
            track: i32,
            device: i32,
            layer: i32,
            out: *mut f32,
            count: i32,
        ) -> i32;
        fn nota_engine_track_count(engine: Handle) -> i32;
        fn nota_engine_add_return_track(engine: Handle) -> i32;
        fn nota_track_return_index(engine: Handle, track: i32) -> i32;
        fn nota_track_set_send(engine: Handle, track: i32, bus: i32, level: f32) -> i32;
        fn nota_track_get_send(engine: Handle, track: i32, bus: i32) -> f32;
        fn nota_engine_master_track_id(engine: Handle) -> i32;
        fn nota_track_set_main_output(engine: Handle, track: i32, dest: i32) -> i32;
        fn nota_engine_set_pan_law(engine: Handle, law: i32, checkpoint: i32) -> i32;
        fn nota_engine_set_render_threads(engine: Handle, count: i32) -> i32;
        fn nota_engine_add_instrument_track(engine: Handle) -> i32;
        fn nota_path_root_set(name: *const c_char, path: *const c_char);
        fn nota_track_mosaic_status(engine: Handle, track: i32, status: *mut MosaicStatus) -> i32;
        fn nota_track_add_builtin_device(engine: Handle, track: i32, kind: i32) -> i32;
        fn nota_device_set_param(
            engine: Handle,
            track: i32,
            device: i32,
            param: i32,
            value: f32,
        ) -> i32;
        fn nota_engine_custom_program_load(
            engine: Handle,
            bytes: *const u8,
            n: i32,
            error: Handle,
        ) -> Handle;
        fn nota_engine_custom_set(
            engine: Handle,
            track: i32,
            chain: i32,
            device: i32,
            program: Handle,
            checkpoint: i32,
        ) -> i32;
        fn nota_track_set_builtin_instrument(engine: Handle, track: i32, kind: i32) -> i32;
        fn nota_session_set_launch_quant(engine: Handle, beats: f64) -> i32;
        fn nota_session_set_follow(engine: Handle, on: i32) -> i32;
        fn nota_session_launch_scene(engine: Handle, scene: i32) -> i32;
        fn nota_session_add_midi_clip(engine: Handle, track: i32, scene: i32, length: f64) -> i32;
        fn nota_session_set_notes(
            engine: Handle,
            track: i32,
            scene: i32,
            notes: *const Note,
            n: i32,
        ) -> i32;
        fn nota_track_add_midi_clip(engine: Handle, track: i32, start: f64, length: f64) -> i32;
        fn nota_clip_set_notes(
            engine: Handle,
            track: i32,
            clip: i32,
            notes: *const Note,
            n: i32,
        ) -> i32;
        fn nota_track_add_midi_effect(engine: Handle, track: i32, kind: i32) -> i32;
        fn nota_midi_effect_set_param(
            engine: Handle,
            track: i32,
            index: i32,
            parameter: i32,
            value: f32,
        ) -> i32;
        fn nota_midi_effect_set_bypassed(engine: Handle, track: i32, index: i32, bypassed: i32);
        fn nota_plugin_set_state(
            engine: Handle,
            track: i32,
            device: i32,
            data: *const u8,
            n: i32,
        ) -> i32;
    }

    pub struct Engine(Handle, bool, Option<i32>);

    impl Engine {
        pub fn from_args(args: &Args) -> Self {
            if args.case == Case::P09 {
                return Self::new(&args.input);
            }
            assert!(env::var_os("NOTA_DATA_DIR").is_some());
            let mut scratch = [0.0; SAMPLES];
            // SAFETY: The owned engine outlives all ABI calls and each buffer lives through its call.
            unsafe {
                let engine = nota_engine_create();
                assert!(!engine.is_null());
                let mut engine = Self(engine, args.case == Case::P12, None);
                assert_eq!(nota_engine_set_pan_law(engine.0, 0, 0), 0);
                assert_eq!(nota_engine_set_render_threads(engine.0, 0), 0);
                assert_eq!(nota_transport_set_bpm(engine.0, 120.0), 0);
                if args.case == Case::P17 {
                    assert_eq!(
                        nota_engine_render_offline_at(
                            engine.0,
                            scratch.as_mut_ptr(),
                            BLOCK as i32,
                            SAMPLE_RATE
                        ),
                        0
                    );
                }
                match args.case {
                    Case::P11 => engine.add_mix(&args.input),
                    Case::P12 | Case::P13 | Case::P17 => engine.add_instrument(args),
                    Case::P18 | Case::P18Builtin(_) | Case::P25 => {
                        let track = engine.add_effect(args);
                        if matches!(args.case, Case::P18Builtin(_)) {
                            engine.2 = Some(track);
                        }
                    }
                    Case::P09 => unreachable!(),
                }
                if args.case != Case::P17 {
                    assert_eq!(
                        nota_engine_render_offline_at(
                            engine.0,
                            scratch.as_mut_ptr(),
                            BLOCK as i32,
                            SAMPLE_RATE
                        ),
                        0
                    );
                }
                assert_eq!(nota_transport_play(engine.0), 0);
                engine
            }
        }

        fn add_mix(&self, path: &Path) {
            // SAFETY: self owns a live engine on its control thread. WAV strings are valid per call.
            unsafe {
                let mut tracks = [0; 32];
                for (index, track) in tracks.iter_mut().enumerate() {
                    *track = nota_engine_add_audio_track(self.0);
                    assert!(*track > 0);
                    let wav = path.join(format!("samples/p11-{index:02}.wav"));
                    let wav = CString::new(wav.as_os_str().as_bytes()).unwrap();
                    assert_eq!(
                        nota_track_add_audio_clip(self.0, *track, wav.as_ptr(), 0.0),
                        0
                    );
                    assert_eq!(nota_track_set_volume(self.0, *track, 0.25), 0);
                }
                for bus in 0..4 {
                    let track = nota_engine_add_return_track(self.0);
                    assert!(track > 0);
                    assert_eq!(nota_track_return_index(self.0, track), bus);
                    assert_eq!(
                        nota_track_set_volume(self.0, track, (bus + 1) as f32 / 4.0),
                        0
                    );
                }
                assert_eq!(nota_engine_track_count(self.0), 36);
                for (index, &track) in tracks.iter().enumerate() {
                    let bus = (index % 4) as i32;
                    assert_eq!(nota_track_set_send(self.0, track, bus, 0.375), 0);
                    assert_eq!(nota_track_get_send(self.0, track, bus), 0.375);
                }
                let master = nota_engine_master_track_id(self.0);
                let before = Instant::now();
                assert_eq!(nota_track_set_main_output(self.0, tracks[0], master), 0);
                println!("{{\"routing_prepare_ns\":{}}}", before.elapsed().as_nanos());
            }
        }

        fn add_instrument(&self, args: &Args) {
            let count = match args.case {
                Case::P12 => 2,
                Case::P13 => 16,
                Case::P17 => 8,
                _ => unreachable!(),
            } - i32::from(args.variant == "fewer");
            let kind = if args.case == Case::P17 {
                fs::read_to_string(args.input.join("instrument-kind"))
                    .unwrap()
                    .parse()
                    .unwrap()
            } else {
                0
            };
            let pads = [36, 38, 39, 37, 42, 46, 45, 41];
            let notes: Vec<_> = (0..count)
                .map(|index| Note {
                    pitch: if self.1 {
                        57 + 12 * index
                    } else if kind == 12 {
                        pads[index as usize]
                    } else {
                        48 + index
                    },
                    start: if self.1 {
                        255.000001 + f64::from(index)
                    } else {
                        f64::from(257 + index)
                    } / 24_000.0,
                    length: if self.1 {
                        6656.0
                    } else {
                        6912.000001 - f64::from(index)
                    } / 24_000.0,
                    velocity: if args.case == Case::P13 {
                        1.0
                    } else {
                        91.0 / 127.0
                    },
                    expression: 0,
                    articulation: 0,
                    muted: 0,
                })
                .collect();
            let state = fs::read(args.input.join("plugin-states/synth.bin"))
                .expect("read instrument state");
            let params = [1.0, 90.0 / 126.0, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 0.0];
            // SAFETY: self owns a live engine on its control thread; the ABI copies notes and state.
            unsafe {
                let track = nota_engine_add_instrument_track(self.0);
                assert!(track > 0);
                let gain = if kind == 12 { 0.0625 } else { 0.25 };
                assert_eq!(nota_track_set_volume(self.0, track, gain), 0);
                let before = Instant::now();
                if args.case == Case::P17 {
                    assert_eq!(nota_track_set_builtin_instrument(self.0, track, kind), 0);
                }
                if kind == 17 {
                    let root = CString::new(args.input.as_os_str().as_bytes()).unwrap();
                    nota_path_root_set(c"samples".as_ptr(), root.as_ptr());
                }
                assert_eq!(
                    nota_plugin_set_state(self.0, track, -1, state.as_ptr(), state.len() as i32),
                    0
                );
                if args.case == Case::P17 {
                    if kind == 17 {
                        let mut status = MosaicStatus::default();
                        loop {
                            assert_eq!(nota_track_mosaic_status(self.0, track, &mut status), 1);
                            if status.state == 2 {
                                assert_eq!(
                                    (
                                        status.files_done,
                                        status.files_total,
                                        status.missing,
                                        status.zones
                                    ),
                                    (1, 1, 0, 1)
                                );
                                break;
                            }
                            assert!(before.elapsed().as_secs() < 2, "Mosaic sample did not load");
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                    println!("{{\"preset_restore_ns\":{}}}", before.elapsed().as_nanos());
                }
                if args.case == Case::P13 {
                    assert_eq!(nota_track_add_midi_effect(self.0, track, 4), 0);
                    for (index, param) in params.into_iter().enumerate() {
                        assert_eq!(
                            nota_midi_effect_set_param(self.0, track, 0, index as i32, param),
                            0
                        );
                    }
                    nota_midi_effect_set_bypassed(
                        self.0,
                        track,
                        0,
                        i32::from(args.variant == "bypass"),
                    );
                }
                let length = FRAMES as f64 / 24_000.0;
                let count = notes.len() as i32;
                if self.1 {
                    assert_eq!(nota_session_set_launch_quant(self.0, 0.0), 0);
                    assert_eq!(nota_session_set_follow(self.0, 0), 0);
                    assert_eq!(nota_session_add_midi_clip(self.0, track, 0, length), 0);
                    assert_eq!(
                        nota_session_set_notes(self.0, track, 0, notes.as_ptr(), count),
                        0
                    );
                } else {
                    let clip = nota_track_add_midi_clip(self.0, track, 0.0, length);
                    assert_eq!(clip, 0);
                    assert_eq!(
                        nota_clip_set_notes(self.0, track, clip, notes.as_ptr(), count),
                        0
                    );
                }
            }
        }

        fn add_effect(&self, args: &Args) -> i32 {
            let wav = args
                .input
                .join(if matches!(args.case, Case::P18Builtin(_)) {
                    "samples/p18.wav"
                } else {
                    "samples/p11-00.wav"
                });
            let wav = CString::new(wav.as_os_str().as_bytes()).unwrap();
            // SAFETY: self owns a live engine and the WAV and program buffers live through the ABI calls.
            unsafe {
                let track = nota_engine_add_audio_track(self.0);
                assert!(track > 0);
                assert_eq!(
                    nota_track_add_audio_clip(self.0, track, wav.as_ptr(), 0.0),
                    0
                );
                assert_eq!(nota_track_set_volume(self.0, track, 0.25), 0);
                if let Case::P18Builtin(kind) = args.case {
                    assert_eq!(
                        nota_clip_set_arrangement_loop(
                            self.0,
                            track,
                            0,
                            0.0,
                            P18_BEATS as f64,
                            0.0,
                            P18_LOOP_DURATION_BEATS as f64,
                            0
                        ),
                        0
                    );
                    assert_eq!(nota_track_add_builtin_device(self.0, track, kind as i32), 0);
                    let count = nota_device_param_count(self.0, track, 0);
                    for &(name, value) in args.case.p18_settings() {
                        let index = (0..count)
                            .find(|&index| {
                                let actual = nota_device_param_name(self.0, track, 0, index);
                                !actual.is_null()
                                    && CStr::from_ptr(actual).to_bytes() == name.as_bytes()
                            })
                            .unwrap_or_else(|| panic!("unknown original P18 parameter {name}"));
                        assert_eq!(nota_device_set_param(self.0, track, 0, index, value), 0);
                    }
                    if kind == 29 {
                        nota_device_set_sidechain_tap_pre(self.0, track, 0, 1);
                        nota_device_set_sidechain_source(self.0, track, 0, track);
                        assert_eq!(nota_device_sidechain_source(self.0, track, 0), track);
                        assert_eq!(nota_device_sidechain_tap_pre(self.0, track, 0), 1);
                    }
                    if args.variant == "bypass" {
                        assert_eq!(nota_track_set_device_bypassed(self.0, track, 0, 1), 0);
                    }
                } else if args.variant == "bypass" {
                    return track;
                } else if args.case == Case::P18 {
                    assert_eq!(nota_track_add_builtin_device(self.0, track, 4), 0);
                    assert_eq!(nota_device_set_param(self.0, track, 0, 7, 1.0), 0);
                } else {
                    const PROGRAM: &[u8] = include_bytes!("../abi/groups/custom/scope_gain.ncdp");
                    assert_eq!(
                        fs::read(args.input.join("scope_gain.ncdp")).unwrap(),
                        PROGRAM
                    );
                    assert_eq!(nota_track_add_builtin_device(self.0, track, 28), 0);
                    let program = nota_engine_custom_program_load(
                        self.0,
                        PROGRAM.as_ptr(),
                        PROGRAM.len() as i32,
                        std::ptr::null_mut(),
                    );
                    assert!(!program.is_null());
                    assert_eq!(nota_engine_custom_set(self.0, track, 0, 0, program, 0), 0);
                }
                track
            }
        }

        pub fn p18_state(&self) -> (i32, i32) {
            let track = self.2.unwrap();
            // SAFETY: this live P18 track owns the single device.
            unsafe {
                (
                    nota_track_latency_samples(self.0, track),
                    nota_track_device_bypassed(self.0, track, 0),
                )
            }
        }

        pub fn lens_capture(&self, path: &Path) {
            let mut wave = [0.0; 512];
            // SAFETY: wave provides writable space for count floats.
            let count = unsafe {
                nota_device_layer_wave(self.0, self.2.unwrap(), 0, 3, wave.as_mut_ptr(), 512)
            };
            assert_eq!(count, 512, "Lens capture length");
            super::paced::write_lens_capture(path, wave);
        }

        pub fn new(path: &Path) -> Self {
            assert!(env::var_os("NOTA_DATA_DIR").is_some());
            let impulse = CString::new(path.as_os_str().as_bytes()).expect("NUL-free impulse path");
            let mut scratch = [0.0; SAMPLES];
            // SAFETY: The handle stays live until Drop. The WAV path and scratch outlive each call.
            unsafe {
                let engine = nota_engine_create();
                assert!(!engine.is_null());
                let engine = Self(engine, false, None);
                let track = nota_engine_add_audio_track(engine.0);
                assert!(track >= 0);
                assert_eq!(
                    nota_track_add_audio_clip(engine.0, track, impulse.as_ptr(), 0.0),
                    0
                );
                assert_eq!(nota_track_set_volume(engine.0, track, 0.5), 0);
                assert_eq!(nota_transport_set_bpm(engine.0, 120.0), 0);
                assert_eq!(
                    nota_engine_render_offline_at(
                        engine.0,
                        scratch.as_mut_ptr(),
                        BLOCK as i32,
                        SAMPLE_RATE
                    ),
                    0
                );
                assert_eq!(nota_transport_play(engine.0), 0);
                engine
            }
        }
    }

    impl SoftwareCallback for Engine {
        fn rewind(&mut self) -> i32 {
            // SAFETY: self owns a live engine handle.
            unsafe {
                let status = nota_transport_seek(self.0, 0.0);
                if status == 0 && self.1 {
                    nota_session_launch_scene(self.0, 0)
                } else {
                    status
                }
            }
        }

        fn process(&mut self, output: &mut [f32; SAMPLES]) -> i32 {
            // SAFETY: The ABI writes BLOCK stereo frames into SAMPLES writable floats.
            unsafe { nota_engine_render_device_block(self.0, output.as_mut_ptr(), BLOCK as i32) }
        }
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: This handle is stopped and destroyed only by its owner.
            unsafe {
                let _ = nota_transport_stop(self.0);
                nota_engine_destroy(self.0);
            }
        }
    }
}

fn main() {
    let args = paced::Args::read();
    let mut engine = original_abi::Engine::from_args(&args);
    let probe = (args.case != paced::Case::P09)
        .then(|| paced::Probe::extended(&args.reference))
        .flatten();
    let p18_state = matches!(args.case, paced::Case::P18Builtin(_)).then(|| engine.p18_state());
    if let Some((latency, bypassed)) = p18_state {
        assert!(latency >= 0, "invalid original P18 latency");
        assert_eq!(bypassed, i32::from(args.variant == "bypass"));
        println!("{{\"latency_frames\":{latency},\"device_bypassed\":{bypassed}}}");
    }
    paced::run(&args, &mut engine, probe.as_ref());
    if let Some(state) = p18_state {
        assert_eq!(
            engine.p18_state(),
            state,
            "original P18 latency or bypass changed"
        );
    }
    if let Some(path) = &args.capture {
        if args.case == paced::Case::P18Builtin(22) && args.variant.is_empty() {
            engine.lens_capture(path);
        }
    }
}
