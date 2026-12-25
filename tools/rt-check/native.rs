// SPDX-License-Identifier: AGPL-3.0-only

mod paced;

use std::io::Read;
use std::time::Duration;

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use paced::{Probe, ProbeCounts, SAMPLES, SoftwareCallback};

struct Engine {
    audio: AudioEndpoint,
    control: Control,
}

impl SoftwareCallback for Engine {
    fn rewind(&mut self) -> i32 {
        self.control.seek(0);
        0
    }

    fn process(&mut self, output: &mut [f32; SAMPLES]) -> i32 {
        self.audio.process_interleaved(output, 2);
        0
    }
}

fn probe(reference: &std::path::Path) -> Option<Probe> {
    std::env::var_os("NDMS_RT_PROBE")?;
    // SAFETY: When enabled, these symbols come from the per-process dylib built with probe.c.
    let probe = unsafe {
        let enter = libc::dlsym(libc::RTLD_DEFAULT, c"ndms_rt_probe_enter".as_ptr());
        let leave = libc::dlsym(libc::RTLD_DEFAULT, c"ndms_rt_probe_leave".as_ptr());
        assert!(
            !enter.is_null() && !leave.is_null(),
            "callback probe symbols unavailable"
        );
        Probe {
            enter: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn()>(enter),
            leave: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn(*mut ProbeCounts)>(
                leave,
            ),
        }
    };

    let check = probe.measure(|| {
        let mut sample = [0; 1];
        std::fs::File::open(reference)
            .unwrap()
            .read_exact(&mut sample)
            .unwrap();
        std::thread::sleep(Duration::from_micros(1));
        // SAFETY: The initialized mutex is locked, unlocked and destroyed in this scope.
        unsafe {
            let mut mutex = libc::PTHREAD_MUTEX_INITIALIZER;
            assert_eq!(libc::pthread_mutex_lock(&mut mutex), 0);
            assert_eq!(libc::pthread_mutex_unlock(&mut mutex), 0);
            assert_eq!(libc::pthread_mutex_destroy(&mut mutex), 0);
        }
    });
    assert!(
        check.file_operations >= 2 && check.waits >= 2,
        "positive control did not reach the interposer: {check:?}"
    );
    eprintln!("callback probe positive control: {check:?}");
    Some(probe)
}

fn main() {
    let args = paced::Args::read();
    let document = ProjectDocument::open(&args.input).expect("open synthetic bundle");
    let renderer = Renderer::prepare(&document, paced::RATE).expect("prepare synthetic renderer");
    let (mut control, audio) = connect(
        renderer,
        GraphStamp {
            generation: 1,
            revision: 0,
        },
    );
    control.play();
    let probe = probe(&args.reference);
    paced::run(&args, Engine { audio, control }, probe.as_ref());
}
