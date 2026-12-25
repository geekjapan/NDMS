// SPDX-License-Identifier: AGPL-3.0-only

mod paced;

#[allow(dead_code)]
mod original_abi {
    include!("../reference/abi.rs");

    use super::paced::{Args, BLOCK, Case, SAMPLES, SoftwareCallback};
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

    unsafe extern "C" {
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

    pub struct Engine(Handle);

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
                let engine = Self(engine);
                assert_eq!(nota_engine_set_pan_law(engine.0, 0, 0), 0);
                assert_eq!(nota_engine_set_render_threads(engine.0, 0), 0);
                assert_eq!(nota_transport_set_bpm(engine.0, 120.0), 0);
                match args.case {
                    Case::P11 => engine.add_mix(&args.input),
                    Case::P13 => engine.add_synth(&args.input, &args.variant),
                    Case::P09 => unreachable!(),
                }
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

        fn add_synth(&self, path: &Path, variant: &str) {
            let notes: Vec<_> = (0..if variant == "fewer" { 15 } else { 16 })
                .map(|index| Note {
                    pitch: 48 + index,
                    start: f64::from(257 + index) / 24_000.0,
                    length: (6912.000001 - f64::from(index)) / 24_000.0,
                    velocity: 1.0,
                    expression: 0,
                    articulation: 0,
                    muted: 0,
                })
                .collect();
            let state = fs::read(path.join("plugin-states/synth.bin")).expect("read Synth state");
            let params = [1.0, 90.0 / 126.0, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 0.0];
            // SAFETY: self owns a live engine on its control thread; the ABI copies notes and state.
            unsafe {
                let track = nota_engine_add_instrument_track(self.0);
                assert!(track > 0);
                assert_eq!(nota_track_set_volume(self.0, track, 0.25), 0);
                assert_eq!(
                    nota_plugin_set_state(self.0, track, -1, state.as_ptr(), state.len() as i32),
                    0
                );
                assert_eq!(nota_track_add_midi_effect(self.0, track, 4), 0);
                for (index, param) in params.into_iter().enumerate() {
                    assert_eq!(
                        nota_midi_effect_set_param(self.0, track, 0, index as i32, param),
                        0
                    );
                }
                nota_midi_effect_set_bypassed(self.0, track, 0, i32::from(variant == "bypass"));
                let clip = nota_track_add_midi_clip(self.0, track, 0.0, FRAMES as f64 / 24_000.0);
                assert_eq!(clip, 0);
                assert_eq!(
                    nota_clip_set_notes(self.0, track, clip, notes.as_ptr(), notes.len() as i32),
                    0
                );
            }
        }

        pub fn new(path: &Path) -> Self {
            assert!(env::var_os("NOTA_DATA_DIR").is_some());
            let impulse = CString::new(path.as_os_str().as_bytes()).expect("NUL-free impulse path");
            let mut scratch = [0.0; SAMPLES];
            // SAFETY: The handle stays live until Drop. The WAV path and scratch outlive each call.
            unsafe {
                let engine = nota_engine_create();
                assert!(!engine.is_null());
                let engine = Self(engine);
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
            unsafe { nota_transport_seek(self.0, 0.0) }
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
    let engine = original_abi::Engine::from_args(&args);
    let probe = (args.case != paced::Case::P09)
        .then(|| paced::Probe::extended(&args.reference))
        .flatten();
    paced::run(&args, engine, probe.as_ref());
}
