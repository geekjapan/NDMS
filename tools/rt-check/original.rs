// SPDX-License-Identifier: AGPL-3.0-only

mod paced;

#[allow(dead_code)]
mod original_abi {
    include!("../reference/abi.rs");

    use super::paced::{BLOCK, SAMPLES, SoftwareCallback};
    use std::path::Path;

    pub struct Engine(Handle);

    impl Engine {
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
    let engine = original_abi::Engine::new(&args.input);
    paced::run(&args, engine, None);
}
