// SPDX-License-Identifier: AGPL-3.0-only

mod assignment;
mod paced;
mod utility;
mod velocity;

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ndms_custom::{Approval, Program, ProgramDigest};
use ndms_engine::{
    Renderer,
    custom::{CustomPrograms, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD},
};
use ndms_instruments::Instrument;
use ndms_mixer::Mixer;
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use ndms_transport::TempoMap;
use paced::{Case, Probe, ProbeCounts, SAMPLES, SoftwareCallback};

struct Engine {
    audio: AudioEndpoint,
    control: Control,
    session: bool,
}

const STAMP: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

impl SoftwareCallback for Engine {
    fn rewind(&mut self) -> i32 {
        if self.session {
            while self.control.poll_session_receipt().is_some() {}
            while self.control.poll_session_event().is_some() {}
        }
        self.control.seek(0);
        if self.session && self.control.queue_scene(STAMP, 0).is_err() {
            return -1;
        }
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
    let mut command = std::env::args_os().skip(1);
    if let Some(measure) = match command.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("--velocity") => Some(velocity::measure as fn(&std::path::Path)),
        Some("--assignment") => Some(assignment::measure as fn(&std::path::Path)),
        Some("--utility") => Some(utility::measure as fn(&std::path::Path)),
        _ => None,
    } {
        let path = command.next().expect("synthetic bundle path");
        assert!(command.next().is_none());
        measure(path.as_ref());
        return;
    }
    let args = paced::Args::read();
    let mut document = ProjectDocument::open(&args.input).expect("open synthetic bundle");
    if let Case::P18Builtin(kind) = args.case {
        let metadata = ndms_effects::builtin_parameters(kind).expect("P18 effect parameters");
        let mut params: Vec<_> = metadata.iter().map(|parameter| parameter.default).collect();
        for &(name, value) in args.case.p18_settings() {
            let index = metadata
                .iter()
                .position(|parameter| parameter.name == name)
                .unwrap_or_else(|| panic!("unknown Rust P18 parameter {name}"));
            assert!((metadata[index].minimum..=metadata[index].maximum).contains(&value));
            params[index] = value;
        }
        let mut manifest = document.manifest().clone();
        let device = &mut manifest["tracks"][0]["devices"][0];
        assert_eq!(device["builtinKind"], kind);
        device["params"] = params.into();
        device["bypassed"] = (args.variant == "bypass").into();
        document = document
            .with_manifest(manifest)
            .expect("apply P18 built-in settings");
    } else if !args.variant.is_empty() {
        let mut manifest = document.manifest().clone();
        let track = &mut manifest["tracks"][0];
        if args.variant == "bypass" {
            if args.case == Case::P13 {
                track["midiEffects"][0]["bypassed"] = true.into();
            } else {
                track["devices"].as_array_mut().unwrap().clear();
            }
        } else {
            let source = if args.case == Case::P12 {
                "sessionSlots"
            } else {
                "midiClips"
            };
            track[source][0]["notes"]
                .as_array_mut()
                .unwrap()
                .pop()
                .unwrap();
        }
        document = document
            .with_manifest(manifest)
            .expect("apply P13 positive control");
    }
    if args.case == Case::P17 {
        let before = Instant::now();
        let instrument =
            Instrument::prepare(&document, &document.manifest()["tracks"][0], paced::RATE)
                .expect("restore P17 instrument");
        let elapsed = before.elapsed();
        std::hint::black_box(instrument);
        println!("{{\"preset_restore_ns\":{}}}", elapsed.as_nanos());
    }
    if args.case == Case::P11 {
        let tempo = TempoMap::from_manifest(document.manifest()).expect("parse P11 tempo");
        let before = Instant::now();
        let mixer = Mixer::prepare_inserts(&document, &tempo, paced::RATE, paced::BLOCK, |_| 0)
            .expect("prepare P11 mixer");
        let prepare = before.elapsed();
        std::hint::black_box(mixer);
        println!("{{\"routing_prepare_ns\":{}}}", prepare.as_nanos());
    }
    let mut renderer = if args.case == Case::P25 && args.variant.is_empty() {
        const PROGRAM: &[u8] = include_bytes!("scope_gain.ncdp");
        assert_eq!(
            std::fs::read(args.input.join("scope_gain.ncdp")).unwrap(),
            PROGRAM
        );
        let digest = ProgramDigest::of(PROGRAM);
        let approval = Approval::for_reviewed_digest(digest.clone());
        let program =
            Program::load(PROGRAM, Some(approval)).expect("validate the fixed Scope Gain patch");
        let mut programs = CustomPrograms::default();
        programs
            .register(
                1,
                program,
                Default::default(),
                Arc::new(CustomTelemetry::default()),
            )
            .unwrap();
        let mut manifest = document.manifest().clone();
        let device = &mut manifest["tracks"][0]["devices"][0];
        device[INSTANCE_FIELD] = 1.into();
        device[DIGEST_FIELD] = digest.to_string().into();
        let document = document
            .with_manifest(manifest)
            .expect("bind the fixed Scope Gain patch");
        Renderer::prepare_with_custom(&document, paced::RATE, &programs)
    } else {
        Renderer::prepare(&document, paced::RATE)
    }
    .expect("prepare synthetic renderer");
    if matches!(args.case, Case::P18Builtin(_)) {
        let latency = renderer.main_latency();
        println!("{{\"latency_frames\":{latency}}}");
    }
    let lens = (args.case == Case::P18Builtin(22) && args.variant.is_empty())
        .then(|| renderer.observe_effects().pop().unwrap().observer.unwrap());
    let (mut control, audio) = connect(renderer, STAMP);
    control.play();
    let probe = if args.case == Case::P09 {
        probe(&args.reference)
    } else {
        Probe::extended(&args.reference)
    };
    paced::run(
        &args,
        &mut Engine {
            audio,
            control,
            session: args.case == Case::P12,
        },
        probe.as_ref(),
    );
    if let (Some(lens), Some(path)) = (lens, &args.capture) {
        let mut wave = [0.0; 512];
        assert_eq!(lens.read_layer_wave(3, &mut wave), wave.len());
        paced::write_lens_capture(path, wave);
    }
}
