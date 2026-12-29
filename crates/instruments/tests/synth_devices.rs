// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;

macro_rules! fixture {
    ($name:literal) => {
        (
            include_bytes!(concat!("synth_devices/", $name, ".bin")).as_slice(),
            include_bytes!(concat!("synth_devices/", $name, ".f32le")).as_slice(),
        )
    };
}

struct Counter;

thread_local! { static RT_OPS: Cell<Option<usize>> = const { Cell::new(None) }; }

impl Counter {
    fn record() {
        RT_OPS.with(|count| {
            if let Some(value) = count.get() {
                count.set(Some(value + 1));
            }
        });
    }
}

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::record();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::record();
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counter = Counter;

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn on(frame: u32, pitch: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity: ndms_midi::normalized_velocity(91),
        },
    )
}

fn off(frame: u32, pitch: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOff {
            note_id: u64::from(pitch),
            pitch,
            velocity: 0,
        },
    )
}

fn cc(frame: u32, controller: u8, value: u8) -> MidiEvent {
    event(frame, MidiEventKind::ControlChange { controller, value })
}

fn prepare(kind: i32, ref_state: &[u8], version: i32, rate: u32) -> Instrument {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("plugin-states")).unwrap();
    fs::write(temp.path().join("plugin-states/state.bin"), ref_state).unwrap();
    let project = json!({"formatVersion":version,"tracks":[{"type":1,"instrument":{
        "kind":kind,"state":"plugin-states/state.bin"
    }}]});
    fs::write(temp.path().join("project.json"), project.to_string()).unwrap();
    let document = ProjectDocument::open(temp.path()).unwrap();
    Instrument::prepare(&document, &document.manifest()["tracks"][0], rate).unwrap()
}

fn compare(
    kind: i32,
    slug: &str,
    defaults: (&[u8], &[u8]),
    alternate: (&[u8], &[u8]),
    old_count: usize,
    max_error: f32,
) {
    let registration = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == kind)
        .unwrap();
    assert_eq!(registration.slug, slug);
    assert_eq!(registration.parameters.len() * 4, defaults.0.len());
    for (parameter, bytes) in registration
        .parameters
        .iter()
        .zip(defaults.0.chunks_exact(4))
    {
        assert_eq!(
            parameter.default,
            f32::from_le_bytes(bytes.try_into().unwrap()),
            "{}",
            parameter.id
        );
    }
    let short = (&defaults.0[..old_count * 4], defaults.1);
    for (revision, (state, reference)) in [(39, defaults), (23, short), (39, alternate)] {
        let mut device = prepare(kind, state, revision, RATE);
        let mut pcm = [[0.0; 2]; 1024];
        device.process(&mut pcm, &[on(17, 57), off(273, 57)]);
        let mut peak = 0.0_f32;
        let mut mean = 0.0_f32;
        for (sample, bytes) in pcm.iter().flatten().zip(reference.chunks_exact(4)) {
            let expected = f32::from_le_bytes(bytes.try_into().unwrap());
            assert!(sample.is_finite() && expected.is_finite());
            peak = peak.max((*sample - expected).abs());
            mean += (*sample - expected).powi(2);
        }
        eprintln!(
            "{slug} v{revision} PCM max {peak:e} RMS {:e}",
            (mean / 2048.0).sqrt()
        );
        assert!(peak <= max_error);
        device.reset();
        device.process(&mut pcm, &[on(17, 57), off(273, 57)]);
        let initial = pcm;
        device.reset();
        device.process(&mut pcm, &[on(17, 57), off(273, 57)]);
        assert_eq!(initial, pcm);
    }
}

#[test]
fn monolith_native() {
    compare(
        13,
        "monolith",
        fixture!("monolith"),
        fixture!("monolith-alternate"),
        52,
        1e-5,
    );
}

#[test]
fn keys_native() {
    compare(
        16,
        "keys",
        fixture!("keys"),
        fixture!("keys-alternate"),
        35,
        // Small voice-sum rounding differences accumulate in the 25 Hz float32 cabinet stage.
        5e-5,
    );
}

#[test]
fn keys_pickup_symmetry_changes_a_held_voice_without_allocating_or_changing_its_tail() {
    let (state, _) = fixture!("keys");
    let mut baseline = prepare(16, state, 39, RATE);
    let mut modulated = prepare(16, state, 39, RATE);
    let mut dry = [[0.0; 2]; 256];
    let mut wet = dry;
    let note = on(0, 57);
    baseline.process(&mut dry, &[note]);
    modulated.process(&mut wet, &[note]);
    assert_eq!(dry, wet);
    let tail = modulated.tail_frames();
    assert_eq!(modulated.active_voices(), Some(1));

    baseline.process(&mut dry, &[]);
    RT_OPS.with(|count| count.set(Some(0)));
    modulated.set_automated_parameter(8, 0.0);
    modulated.process(&mut wet, &[]);
    assert_eq!(RT_OPS.with(|count| count.replace(None)), Some(0));

    assert_eq!(modulated.tail_frames(), tail);
    assert_eq!(modulated.active_voices(), Some(1));
    assert!(
        wet.iter()
            .zip(dry)
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.001)
    );
}

#[test]
fn consort_native() {
    compare(
        15,
        "consort",
        fixture!("consort"),
        fixture!("consort-alternate"),
        145,
        1e-5,
    );
}

#[test]
fn sustain_reset_voice_load_and_rate_change() {
    for (kind, (state, _)) in [
        (13, fixture!("monolith-alternate")),
        (15, fixture!("consort-alternate")),
        (16, fixture!("keys-alternate")),
    ] {
        for rate in [44_100, 96_000] {
            let mut device = prepare(kind, state, 39, rate);
            let mut output = [[0.0; 2]; 1024];
            let notes: [MidiEvent; 32] =
                std::array::from_fn(|index| on(index as u32, 48 + index as u8));
            device.process(&mut output, &notes);
            assert!(output.iter().flatten().any(|value| value.abs() > 1e-4));
            assert!(output.iter().flatten().all(|value| value.is_finite()));
            device.reset();
            device.process(&mut output, &[]);
            assert_eq!(output, [[0.0; 2]; 1024]);

            device.reset();
            let off = off(510, 57);
            let mut lifted = [[0.0; 2]; 1024];
            RT_OPS.with(|count| count.set(Some(0)));
            device.process(&mut output, &[on(0, 57), cc(256, 64, 127), off]);
            device.reset();
            device.process(
                &mut lifted,
                &[on(0, 57), cc(256, 64, 127), off, cc(510, 64, 0)],
            );
            let operations = RT_OPS.with(|count| count.replace(None));
            assert_eq!(operations, Some(0));
            assert!(output[..510] == lifted[..510], "kind {kind} rate {rate}");
            assert_ne!(output[510..], lifted[510..]);
        }
    }
}

#[test]
fn consort_clock_and_delay_match_native() {
    let (state, reference) = fixture!("consort-sequence");
    let mut instrument = prepare(15, state, 39, RATE);
    instrument.set_transport(0.0, 2048.0, true);
    let mut output = [[0.0; 2]; 2048];
    instrument.process(&mut output, &[on(17, 57), off(1017, 57)]);
    let error = output
        .iter()
        .flatten()
        .zip(reference.chunks_exact(4))
        .map(|(sample, bytes)| (*sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("Consort sequencer and delay PCM max {error:e}");
    assert!(error < 1e-5);
    assert!(
        output[1_600..]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-4)
    );
}

#[test]
#[ignore = "local release timing, run serially"]
fn synth_devices_timing() {
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    for (kind, name, (state, _)) in [
        (13, "monolith", fixture!("monolith-alternate")),
        (15, "consort", fixture!("consort-alternate")),
        (16, "keys", fixture!("keys-alternate")),
    ] {
        let notes: [MidiEvent; 8] = std::array::from_fn(|index| on(0, 52 + index as u8));
        let mut p99 = [Duration::ZERO; 5];
        let mut elapsed_prepare = [Duration::ZERO; 5];
        let mut misses = 0;
        for trial in 0..5 {
            let start = Instant::now();
            let mut device = prepare(kind, state, 39, RATE);
            elapsed_prepare[trial] = start.elapsed();
            let mut output = [[0.0; 2]; 128];
            device.process(&mut output, &notes);
            let mut times = [Duration::ZERO; 320];
            let mut peak = 0.0_f32;
            for elapsed in &mut times {
                let start = Instant::now();
                device.process(black_box(&mut output), &[]);
                *elapsed = start.elapsed();
                let finite = output.iter().flatten().all(|v| v.is_finite());
                assert!(finite);
                peak = output
                    .iter()
                    .flatten()
                    .map(|v| v.abs())
                    .fold(peak, f32::max);
                misses += usize::from(*elapsed > Duration::from_micros(2_130));
            }
            assert!(peak > 1e-4);
            times.sort_unstable();
            p99[trial] = times[316];
        }
        p99.sort_unstable();
        elapsed_prepare.sort_unstable();
        eprintln!(
            "{name} 5x320 128-frame blocks, p99 {:?} ({:?} to {:?}), preset load {:?} ({:?} to {:?}), {} over 2.13ms",
            p99[2],
            p99[0],
            p99[4],
            elapsed_prepare[2],
            elapsed_prepare[0],
            elapsed_prepare[4],
            misses
        );
    }
}

#[test]
fn consort_scope_tracks_slots_and_recent_poly_voices_without_allocating() {
    for (mode, poly, unison, notes, active) in [
        (0.0, false, false, [66.0; 4], 1),
        (0.5, false, false, [60.0, 60.0, 66.0, 66.0], 2),
        (1.0, false, false, [60.0, 66.0, -1.0, -1.0], 2),
        (1.0, false, true, [60.0, 66.0, 66.0, 60.0], 2),
        (1.0, true, false, [66.0, 60.0, -1.0, -1.0], 2),
    ] {
        let mut values = ndms_instruments::parameter_values(15, None).unwrap();
        values[7] = mode;
        values[8] = f32::from(poly);
        values[10] = f32::from(unison);
        let state: Vec<_> = values.into_iter().flat_map(f32::to_le_bytes).collect();
        let mut synth = prepare(15, &state, 39, RATE);
        let scope = synth.observe_synth_scope().unwrap();
        let mut readout = [0.0; 20];
        assert_eq!(scope.read(&mut readout), 20);
        assert_eq!(readout[7], -1.0);
        assert_eq!(readout[12..16], [-1.0; 4]);
        let mut output = [[0.0; 2]; 1024];
        RT_OPS.with(|count| count.set(Some(0)));
        synth.process(&mut output, &[on(0, 60), on(10, 66)]);
        assert_eq!(RT_OPS.with(|count| count.replace(None)), Some(0));
        scope.read(&mut readout);
        assert_eq!(readout[1], active as f32);
        assert_eq!(readout[12..16], notes);
        for (level, note) in readout[16..].iter().zip(notes) {
            assert_eq!(*level > 0.01, note >= 0.0);
        }
        if poly {
            synth.process(&mut output, &[on(0, 40), on(1, 90), on(2, 41)]);
            scope.read(&mut readout);
            assert_eq!(readout[12..16], [41.0, 90.0, 40.0, 66.0]);
        }
        synth.reset();
        scope.read(&mut readout);
        assert_eq!(readout[1], 0.0);
        assert_eq!(readout[12..16], [-1.0; 4]);
        assert_eq!(readout[16..], [0.0; 4]);
    }
}

#[test]
fn consort_scope_reports_the_sounding_pitch_through_a_tie_and_both_contours() {
    let mut values = ndms_instruments::parameter_values(15, None).unwrap();
    let params = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == 15)
        .unwrap()
        .parameters;
    for (id, value) in [
        ("seqmode", 0.5),
        ("seqrate", 1.0),
        ("sp1", 0.75),
        ("st2", 2.0 / 3.0),
        ("sp2", 0.0),
        ("st3", 1.0),
        ("seqlatch", 0.0),
        ("dlymix", 0.5),
        ("dlytime", 0.0),
        ("dlyspacing", 0.625),
        ("drift", 0.0),
        ("cutoff", 0.0),
        ("fenvamt", 0.5),
        ("kbdtrk", 0.0),
        ("spacing", 0.5),
        ("fattack", 0.5),
        ("aattack", 0.0),
        ("adecay", 0.0),
        ("asustain", 0.3),
    ] {
        values[params.iter().position(|p| p.id == id).unwrap()] = value;
    }
    let state: Vec<_> = values.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut synth = prepare(15, &state, 39, RATE);
    let scope = synth.observe_synth_scope().unwrap();
    let mut data = [0.0; 32];
    assert_eq!(scope.read(&mut data), 29);
    assert_eq!(data[24..29], [-1.0, 4.0, 0.0, 4.0, 0.0]);
    let mut output = [[0.0; 2]; 1024];
    RT_OPS.with(|count| count.set(Some(0)));
    synth.process(&mut output, &[on(0, 60)]);
    assert_eq!(RT_OPS.with(|count| count.replace(None)), Some(0));
    scope.read(&mut data);
    assert_eq!(
        [data[7], data[24], data[25], data[27]],
        [0.0, 72.0, 0.0, 2.0]
    );
    for (&actual, expected) in data[20..24].iter().zip([20., 20., 20., 145.]) {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }
    assert!((0.3..0.4).contains(&data[26]));
    assert!(data[28] > 0.99);
    for _ in 0..2 {
        synth.process(&mut output, &[]);
    }
    scope.read(&mut data);
    assert_eq!([data[7], data[24]], [1.0, 72.0]);
    assert!(data[26] > 0.7);
    for _ in 0..2 {
        synth.process(&mut output, &[]);
    }
    scope.read(&mut data);
    assert_eq!(
        [data[7], data[24], data[25], data[27]],
        [1.0, -1.0, 3.0, 3.0]
    );
    assert!(data[28] > 0.0 && data[28] < 1.0);
    synth.process(&mut output, &[off(0, 60)]);
    scope.read(&mut data);
    assert_eq!([data[7], data[24]], [-1.0, -1.0]);
    synth.reset();
    scope.read(&mut data);
    assert_eq!(data[22..29], [0.0, 0.0, -1.0, 4.0, 0.0, 4.0, 0.0]);
}

#[test]
fn consort_poly_retriggers_one_slot_and_keeps_focus_on_the_last_voice() {
    let mut values = ndms_instruments::parameter_values(15, None).unwrap();
    values[8] = 1.0; // truepoly
    values[53] = 0.0; // arelease
    let state: Vec<_> = values.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut synth = prepare(15, &state, 39, RATE);
    let scope = synth.observe_synth_scope().unwrap();
    let mut data = [0.0; 29];
    let mut output = [[0.0; 2]; 1024];
    synth.process(&mut output, &[on(0, 55), on(8, 67), on(16, 55)]);
    scope.read(&mut data);
    assert_eq!(data[1], 2.0);
    assert_eq!(data[12..16], [55., 67., -1., -1.]);
    assert!(data[22] > 0.0 && data[23] > data[22]);
    synth.process(&mut output, &[off(0, 55)]);
    scope.read(&mut data);
    assert_eq!(data[1], 1.0);
    assert_eq!(data[12], 67.0);
    assert_eq!(data[25..], [4., 0., 4., 0.]);
}
