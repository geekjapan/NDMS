// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::{env, fs};

type Handle = *mut c_void;
const FRAMES: usize = 8192;
const SAMPLE_RATE: f64 = 48000.0;
const CHANNELS: usize = 2;

#[link(name = "nota_engine")]
unsafe extern "C" {
    fn nota_engine_version() -> *const c_char;
    fn nota_engine_create() -> Handle;
    fn nota_engine_destroy(engine: Handle);
    fn nota_engine_add_audio_track(engine: Handle) -> i32;
    fn nota_track_add_audio_clip(
        engine: Handle,
        track: i32,
        path: *const c_char,
        start: f64,
    ) -> i32;
    fn nota_track_set_volume(engine: Handle, track: i32, value: f32) -> i32;
    fn nota_transport_set_bpm(engine: Handle, bpm: f64) -> i32;
    fn nota_transport_seek(engine: Handle, beat: f64) -> i32;
    fn nota_transport_play(engine: Handle) -> i32;
    fn nota_transport_stop(engine: Handle) -> i32;
    fn nota_engine_set_offline_render(engine: Handle, mode: i32, rate: f64) -> i32;
    fn nota_engine_render_offline_at(engine: Handle, out: *mut f32, frames: i32, rate: f64) -> i32;
    fn nota_engine_render_offline(engine: Handle, out: *mut f32, frames: i32) -> i32;
    fn nota_engine_render_device_block(engine: Handle, out: *mut f32, frames: i32) -> i32;
}

fn main() {
    let mut args = env::args_os().skip(1);
    let path = args.next().expect("impulse WAV path");
    let path = CString::new(path.as_bytes()).expect("NUL-free WAV path");
    let output = args.next().expect("reference PCM path");
    assert!(env::var_os("NOTA_DATA_DIR").is_some());

    let mut reference = Vec::new();
    unsafe {
        let version = nota_engine_version();
        assert!(!version.is_null());
        println!(
            "engine={:?} rate={SAMPLE_RATE} frames={FRAMES}",
            CStr::from_ptr(version)
        );
        for render_path in ["offline", "device_block"] {
            for block in [128, 64, 512] {
                let engine = nota_engine_create();
                assert!(!engine.is_null());
                let track = nota_engine_add_audio_track(engine);
                assert!(track >= 0);
                assert_eq!(
                    nota_track_add_audio_clip(engine, track, path.as_ptr(), 0.0),
                    0
                );
                assert_eq!(nota_track_set_volume(engine, track, 0.5), 0);
                assert_eq!(nota_transport_set_bpm(engine, 120.0), 0);

                let mut pcm = vec![0f32; FRAMES * CHANNELS];
                let render = if render_path == "device_block" {
                    // Set the synthetic device rate before starting the transport.
                    assert_eq!(
                        nota_engine_render_offline_at(engine, pcm.as_mut_ptr(), block, SAMPLE_RATE),
                        0
                    );
                    nota_engine_render_device_block
                } else {
                    assert_eq!(nota_engine_set_offline_render(engine, 1, SAMPLE_RATE), 0);
                    nota_engine_render_offline
                };
                assert_eq!(nota_transport_seek(engine, 0.0), 0);
                assert_eq!(nota_transport_play(engine), 0);
                for buffer in pcm.chunks_exact_mut(CHANNELS * block as usize) {
                    assert_eq!(render(engine, buffer.as_mut_ptr(), block), 0);
                }
                assert_eq!(nota_transport_stop(engine), 0);
                nota_engine_destroy(engine);

                assert!(pcm.iter().all(|value| value.is_finite()));
                let peaks = [0, 1].map(|channel| {
                    (0..FRAMES)
                        .max_by_key(|frame| pcm[CHANNELS * frame + channel].abs().to_bits())
                        .unwrap()
                });
                let values = [pcm[CHANNELS * peaks[0]], pcm[CHANNELS * peaks[1] + 1]];
                assert_eq!(peaks, [257, 513]);
                assert!(values[0] > 0.0 && values[1] < 0.0);
                let bytes: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
                if reference.is_empty() {
                    reference = bytes;
                } else {
                    assert!(
                        bytes == reference,
                        "{render_path} block={block} differs from offline128"
                    );
                }
                println!(
                    "{render_path} block={block} peaks={peaks:?} values={values:?} max_abs_delta_vs_offline128=0"
                );
            }
        }
    }
    fs::write(output, reference).expect("write reference PCM");
}
