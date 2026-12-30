// SPDX-License-Identifier: AGPL-3.0-only

mod mosaic {
    pub mod fixtures;
    mod loading;
    mod sf2_import;
    mod sfz;
    mod swap;
}

use std::fs;

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS, read_mosaic_program};
use ndms_midi::MidiEventKind;
use serde_json::json;

use mosaic::fixtures::{
    RATE, compare, event, note_off, note_on, open, sample, track, without_allocations,
};

const LEGACY: &[u8] = include_bytes!("mosaic/legacy-state.bin");
const SOUNDFONT: &[u8] = include_bytes!("mosaic/oracle.sf2");
const SF2_PROGRAM: &str = "mosaic 1\nfile oracle.sf2 sf2=0 pre=2 post=3\nzone f=0 root=60 klo=60 khi=60 s=2 e=1024 lm=2 ls=200 le=700\n";

#[test]
fn mosaic_layout_preserves_program_ordinals_without_resolving_files() {
    let layout = ndms_instruments::MosaicLayout::read(
        "mosaic 1\nname Test%20bank\nsource sf2 absent.sf2 1:7\npack test%2Dpack Test\n\
         file absent.sf2 sf2=2\nfile absent.sf2 sf2=3 copy=bundleSample:4\nfile bundleSample:0\n\
         group name=Held seq=2\ngroup name=Release\n\
         zone f=2 seq=1 root=61 lm=2\nzone f=0 seq=2 root=61 lm=1\nzone f=1 g=1 trig=1 root=72 vlo=20\n"
    ).unwrap();
    assert_eq!(layout.name, "Test bank");
    assert_eq!(layout.source_kind, "sf2");
    assert_eq!(layout.source_preset, Some((1, 7)));
    assert_eq!(layout.pack_id, "test-pack");
    assert_eq!(layout.file_slots, [None, Some(4), Some(0)]);
    assert_eq!(
        layout
            .zones
            .iter()
            .map(|z| (z.file, z.loop_mode))
            .collect::<Vec<_>>(),
        [(2, 2), (0, 1), (1, 0)]
    );
    assert_eq!(layout.summary.roots, 1);
    assert_eq!(layout.summary.velocity_layers, 1);
    assert_eq!(layout.summary.release_zones, 1);
    assert_eq!(layout.summary.to_string(), "1 root · rr 2 · release 1");
}

fn state(parameters: &[f32], text: &str) -> Vec<u8> {
    let mut bytes = b"MOSC".to_vec();
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend((parameters.len() as u32).to_le_bytes());
    for parameter in parameters {
        bytes.extend(parameter.to_le_bytes());
    }
    bytes.extend((text.len() as u32).to_le_bytes());
    bytes.extend(text.as_bytes());
    bytes
}

#[test]
fn legacy_loop_release_and_soundfont_match_native() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let registration = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 17)
        .unwrap();
    assert_eq!(registration.slug, "mosaic");
    assert_eq!(registration.parameters.len(), 34);
    assert_eq!(registration.parameters[33].id, "envexp");
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, LEGACY);
    sample(&root.join("oracle.wav"));
    let mut device = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
    compare(
        &mut device,
        60,
        include_bytes!("mosaic/mosaic-checkpoints.f32le"),
    );

    fs::write(root.join("oracle.sf2"), SOUNDFONT).unwrap();
    let doc = open(root, &instrument, &state(&[], SF2_PROGRAM));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let mut block = [[1.0; 2]; 256];
    device.process(&mut block, &[note_on(59), note_on(61)]);
    assert_eq!(block, [[0.0; 2]; 256]);
    device.reset();
    compare(
        &mut device,
        60,
        include_bytes!("mosaic/mosaic-sf2-checkpoints.f32le"),
    );
}

#[test]
fn mosaic_layers_advance_round_robin_and_honor_pedal_and_reset() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile samples:fixture%20mono.wav\ngroup seq=2\n\
        zone f=0 seq=1 vlo=80 lm=1 pan=-1\nzone f=0 seq=2 vlo=80 lm=1 pan=1\n";
    let mut params = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 17)
        .unwrap()
        .parameters
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    params[7] = -1.0;
    let doc = open(root, &instrument, &state(&params, program));
    sample(&root.join("fixture mono.wav"));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let mut first = [[0.0; 2]; 128];
    let mut held = first;
    let mut released = first;
    let mut second = first;
    let mut replay = first;
    without_allocations(|| {
        device.process(
            &mut first,
            &[
                event(MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                }),
                note_on(60),
            ],
        );
        device.process(&mut held, &[note_off(60)]);
        device.process(
            &mut released,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            })],
        );
        device.process(&mut second, &[note_on(61)]);
        device.reset();
        device.process(&mut replay, &[note_on(60)]);
    });
    assert_eq!(first, replay);
    assert!(first.iter().any(|frame| frame[0].abs() > 0.01));
    assert!(held.iter().any(|frame| frame[0].abs() > 0.01));
    assert!(first.iter().all(|frame| frame[1] == 0.0));
    assert!(
        released[100..]
            .iter()
            .flatten()
            .all(|&sample| sample == 0.0)
    );
    assert!(second.iter().any(|frame| frame[1].abs() > 0.01));
    assert!(second.iter().all(|frame| frame[0].abs() < 1e-7));
    let notes = (0..=127).map(note_on).collect::<Vec<_>>();
    without_allocations(|| {
        device.process(&mut first, &notes);
        assert!(first.iter().flatten().all(|sample| sample.is_finite()));
        device.process(&mut first, &[event(MidiEventKind::AllNotesOff)]);
    });
    assert!(first.iter().flatten().all(|&sample| sample == 0.0));
}

#[test]
fn mosaic_scope_reports_original_zone_ids_and_pedal_while_a_file_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let absent = root.join("absent.wav");
    let program = format!(
        "mosaic 1\nfile {}\nfile fixture.wav\nzone f=0\nzone f=1 lm=1\nzone f=1 trig=1\n",
        absent.display().to_string().replace(' ', "%20")
    );
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, &state(&[], &program));
    let assets = read_mosaic_program(&doc, &program).unwrap();
    assert_eq!(assets.file_count(), 2);
    assert_eq!(assets.zone_count(), 3);
    assert_eq!(assets.missing, 1);
    assert!(assets.zone(0).is_none());
    assert!(assets.zone(1).is_some());

    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let scope = device.observe_synth_scope().unwrap();
    let mut values = [f32::NAN; 138];
    let mut audio = [[0.0; 2]; 128];
    assert_eq!(scope.read(&mut values), 138);
    assert_eq!(values[1], 64.0);
    assert_eq!(values[15], 0.0);
    without_allocations(|| {
        device.process(&mut audio, &[note_on(60)]);
        assert_eq!(scope.read(&mut values), 138);
        assert_eq!([values[0], values[15], values[16]], [1.0, 1.0, 4.0]);
        assert!(values[6] > 0.0);
        scope.read(&mut values);
        assert_eq!(values[6], 0.0);

        device.process(
            &mut audio,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            })],
        );
        device.process(&mut audio, &[note_off(60)]);
        scope.read(&mut values);
        assert_eq!([values[3], values[5], values[16]], [1.0, 1.0, 5.0]);

        device.process(
            &mut audio,
            &[event(MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            })],
        );
        scope.read(&mut values);
        assert_eq!([values[4], values[5], values[15]], [1.0, 0.0, 2.0]);
        assert!(values[16..18].contains(&10.0));

        device.reset();
        scope.read(&mut values);
        assert_eq!([values[0], values[15]], [0.0, 0.0]);
    });
}

// MosaicProgram.cpp 24-116: a record it does not know and a zone that points nowhere are left out,
// and the rest of the program loads.
#[test]
fn unknown_records_and_stray_zones_leave_the_rest_of_the_program_playable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let known = "file fixture.wav\ngroup gain=-3\nzone f=0 root=60 klo=60 khi=60\n\
                 zone f=0 root=72 klo=72 khi=72\n";
    let newer = "mosaic 2\nsparkle depth=3\nfile\nfile fixture.wav\ngroup gain=-3\nzone klo=1\n\
                 zone f=-1 klo=2\nzone f=0 root=60 klo=60 khi=60\nzone f=1 klo=3\nzone f=1e99\n\
                 curve 1 2 3\nzone f=0 g=9 root=72 klo=72 khi=72\n";
    let render = |text: &str| {
        let doc = open(root, &instrument, &state(&[], text));
        let mut device = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
        let assets = device.mosaic_readback().unwrap();
        assert_eq!(
            [assets.file_count(), assets.zone_count(), assets.missing],
            [1, 2, 0]
        );
        let mut audio = [[0.0; 2]; 256];
        device.process(&mut audio, &[note_on(60), note_on(72)]);
        audio
    };
    let expected = render(known);
    assert!(expected.iter().flatten().any(|v| v.abs() > 0.01));
    assert_eq!(render(newer), expected);
    let layout = ndms_instruments::MosaicLayout::read(newer).unwrap();
    assert_eq!(
        layout.zones,
        ndms_instruments::MosaicLayout::read(known).unwrap().zones
    );
}

// MosaicProgram.cpp 163-233: every file that does not decode adds one to `missing`.
#[test]
fn damaged_and_missing_files_are_counted_while_the_other_zones_play() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let whole = fs::read(root.join("fixture.wav")).unwrap();
    fs::write(root.join("cut.wav"), &whole[..whole.len() - 6]).unwrap();
    fs::write(root.join("header.wav"), &whole[..30]).unwrap();
    fs::write(root.join("text.wav"), b"not audio").unwrap();
    fs::write(root.join("cut.sf2"), &SOUNDFONT[..120]).unwrap();
    fs::write(root.join("whole.sf2"), SOUNDFONT).unwrap();
    let program = "mosaic 1\nfile absent.wav\nfile cut.wav\nfile header.wav\nfile text.wav\n\
        file cut.sf2 sf2=0\nfile cut.sf2 sf2=1\nfile whole.sf2 sf2=900\nfile whole.sf2 sf2=0\n\
        file fixture.wav\nzone f=0 klo=1 khi=1\nzone f=1 klo=2 khi=2\nzone f=4 klo=3 khi=3\n\
        zone f=7 root=61 klo=61 khi=61\nzone f=8 root=60 klo=60 khi=60\n";
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, &state(&[], program));
    let reports = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = reports.clone();
    let loader = ndms_instruments::MosaicLoader::new(Default::default(), move |_, progress| {
        sink.lock().unwrap().push(progress);
    });
    let mut device = loader
        .prepare_track(&doc, &track(instrument), 0, RATE.into())
        .unwrap();
    let last = *reports.lock().unwrap().last().unwrap();
    assert_eq!([last.files_done, last.files_total], [9, 9]);
    assert_eq!(last.disk_done, last.disk_total);
    let assets = device.mosaic_readback().unwrap();
    assert_eq!([assets.file_count(), assets.missing], [9, 7]);
    assert_eq!(
        (0..5)
            .map(|zone| assets.zone(zone).is_some())
            .collect::<Vec<_>>(),
        [false, false, false, true, true]
    );
    for (pitch, sounds) in [(1, false), (2, false), (3, false), (61, true), (60, true)] {
        let mut audio = [[0.0; 2]; 256];
        device.reset();
        device.process(&mut audio, &[note_on(pitch)]);
        assert_eq!(
            audio.iter().flatten().any(|v| v.abs() > 0.001),
            sounds,
            "{pitch}"
        );
    }
}

#[test]
fn peeking_at_a_scope_leaves_the_peak_for_the_reader_that_holds_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0\n";
    let doc = open(root, &instrument, &state(&[], program));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let screen = device.observe_synth_scope().unwrap();
    let other = screen.clone();
    device.process(&mut [[0.0; 2]; 128], &[note_on(60)]);

    let (mut seen, mut again, mut shown) = ([f32::NAN; 138], [f32::NAN; 138], [f32::NAN; 138]);
    assert_eq!(other.peek(&mut seen), 138);
    assert_eq!(other.peek(&mut again), 138);
    assert_eq!(screen.read(&mut shown), 138);
    assert!(shown[6] > 0.0);
    assert_eq!([seen, again], [shown; 2]);
    screen.read(&mut shown);
    assert_eq!(shown[6], 0.0);
}

#[test]
fn mosaic_rejects_malformed_or_unavailable_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    for invalid in [LEGACY[..LEGACY.len() - 1].to_vec(), state(&[f32::NAN], "")] {
        let doc = open(root, &instrument, &invalid);
        // Nota plays the readable part of a song's state (Mosaic.cpp 190-215).
        let damaged = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
        assert!(damaged.state_was_damaged());
        assert!(matches!(
            Instrument::prepare_with_state(&doc, &instrument, Some(&invalid), RATE),
            Err(InstrumentError::Invalid(_) | InstrumentError::Unsupported(_))
        ));
    }
    let program = "mosaic 1\nfile samples:../hidden.wav\nzone f=0\n";
    let doc = open(root, &instrument, &state(&[], program));
    assert!(matches!(
        Instrument::prepare(&doc, &track(instrument), RATE),
        Err(InstrumentError::Asset(_))
    ));
}

#[test]
fn routing_handoff_keeps_mosaic_sound_and_replacement_readback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 lm=1\n";
    let doc = open(root, &instrument, &state(&[], program));
    let track = track(instrument);
    let prepare = || Instrument::prepare(&doc, &track, RATE).unwrap();
    let mut old = prepare();
    let mut next = prepare();
    let mut reference = prepare();
    let old_scope = old.observe_synth_scope().unwrap();
    let next_scope = next.observe_synth_scope().unwrap();
    let old_assets = old.mosaic_readback().unwrap().clone();
    let next_assets = next.mosaic_readback().unwrap().clone();
    let next_zone = next_assets.zone(0).unwrap();
    assert!(!std::ptr::eq(old_assets.zone(0).unwrap(), next_zone));

    let mut audio = [[0.0; 2]; 128];
    let mut expected = audio;
    old.process(&mut audio, &[note_on(60)]);
    reference.process(&mut expected, &[note_on(60)]);
    assert_eq!(audio, expected);

    let mut old_values = [0.0; 138];
    let mut next_values = [0.0; 138];
    assert_eq!(old_scope.read(&mut old_values), 138);
    old_scope.read(&mut old_values);
    assert_eq!(old_values[2], 1.0);
    assert_eq!(next_scope.read(&mut next_values), 138);
    assert_eq!(next_values[2], 0.0);

    without_allocations(|| {
        assert!(old.can_continue_midi_routing() && next.can_continue_midi_routing());
        next.continue_midi_routing_from(&mut old);
        next.process(&mut audio, &[]);
    });

    reference.process(&mut expected, &[]);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
    assert_eq!(audio, expected);
    let mut old_after = [0.0; 138];
    old_scope.read(&mut old_after);
    assert_eq!(old_after, old_values);
    next_scope.read(&mut next_values);
    assert_eq!(next_values[2], 1.0);
    assert!(next_values[7] > old_values[7]);
    assert!(std::ptr::eq(
        next.mosaic_readback().unwrap().zone(0).unwrap(),
        next_zone
    ));
}

#[test]
fn mosaic_continuous_controls_keep_the_zone_playing_and_match_saved_settings() {
    use ndms_instruments::named_automation_parameter;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 lm=1 pan=0.2\n";
    let row = REGISTRATIONS.iter().find(|r| r.kind == 17).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    values[8] = 1. / 3.;
    let prepare = |values: &[f32]| {
        let doc = open(root, &instrument, &state(values, program));
        Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap()
    };
    assert_eq!(named_automation_parameter(17, 9), Some("cutoff"));
    assert_eq!(named_automation_parameter(17, 19), Some("polyphony"));
    assert_eq!(named_automation_parameter(17, 30), None);
    assert_eq!(named_automation_parameter(17, row.parameters.len()), None);
    let mut count = 0;
    for (index, param) in row.parameters.iter().enumerate() {
        if named_automation_parameter(17, index).is_none() {
            continue;
        }
        let value = if param.default < 0.5 { 0.73 } else { 0.23 };
        let mut changed = values.clone();
        changed[index] = value;
        let mut actual = prepare(&values);
        let mut expected = prepare(&changed);
        let mut a = [[0.; 2]; 1024];
        let mut b = a;
        without_allocations(|| {
            actual.set_automated_parameter(index, value);
            actual.process(&mut a, &[note_on(60)]);
            expected.process(&mut b, &[note_on(60)]);
        });
        let error = a
            .iter()
            .flatten()
            .zip(b.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0_f32, f32::max);
        assert!(error < 2e-6, "{}: {error}", param.id);
        count += 1;
    }
    let mut playing = prepare(&values);
    let mut a = [[0.; 2]; 512];
    without_allocations(|| {
        playing.process(&mut a, &[note_on(60)]);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.0001));
        playing.set_automated_parameter(0, 0.);
        playing.process(&mut a, &[]);
        assert!(a.iter().flatten().all(|x| *x == 0.));
        playing.set_automated_parameter(0, 1.);
        playing.process(&mut a, &[]);
        assert!(a.iter().flatten().any(|x| x.abs() > 0.0001));
    });
    assert_eq!(count, 33);
}

fn automated_mosaic(program: &str, values: &[f32]) -> Instrument {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    sample(&root.join("fixture.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(root, &instrument, &state(values, program));
    Instrument::prepare(&doc, &track(instrument), RATE).unwrap()
}

const ZONES: &str =
    "mosaic 1\nfile fixture.wav\nzone f=0 root=60 lm=1\nzone f=0 root=60 trig=1 pan=-0.3\n";

#[test]
fn mosaic_pitch_filter_and_release_zone_follow_the_native_render() {
    let mut m = automated_mosaic(ZONES, &[]);
    let mut pcm = [[0.; 2]; 4096];
    let on = event(MidiEventKind::NoteOn {
        note_id: 60,
        pitch: 60,
        velocity: 0.75,
    });
    let change = |m: &mut Instrument, updates: &[(usize, f32)]| {
        for &(i, v) in updates {
            m.set_automated_parameter(i, v);
        }
    };
    without_allocations(|| {
        m.set_automated_parameter(25, 0.77);
        m.process(&mut pcm[..256], &[on]);
        change(&mut m, &[(2, 0.75), (3, 0.7), (8, 0.33), (9, 0.67)]);
        m.process(&mut pcm[256..512], &[]);
        change(&mut m, &[(15, 0.32), (16, 1.), (17, 0.37), (33, 1.)]);
        m.process(&mut pcm[512..1024], &[]);
        change(&mut m, &[(22, 1.), (23, 0.8), (24, 0.2)]);
        m.process(&mut pcm[1024..1536], &[note_off(60)]);
        change(&mut m, &[(2, 0.55), (8, 0.)]);
        m.process(&mut pcm[1536..], &[]);
    });
    for (frame, expected) in MOSAIC_NATIVE {
        let actual = pcm[frame][0];
        assert!(
            (expected - actual).abs() < 2e-6,
            "frame {frame}: {actual} vs {expected}"
        );
    }
}

#[test]
fn mosaic_glide_bend_and_filter_hold_across_host_block_boundaries() {
    let play = |block: usize| {
        let mut m = automated_mosaic(ZONES, &[]);
        let mut pcm = vec![[0.; 2]; 4096];
        without_allocations(|| {
            for (i, v) in [
                (11, 0.5),
                (14, 0.49),
                (8, 0.33),
                (9, 0.62),
                (16, 1.),
                (27, 0.),
            ] {
                m.set_automated_parameter(i, v);
            }
            m.process(
                &mut pcm[..131],
                &[
                    note_on(60),
                    event(MidiEventKind::PitchBend { value: 16383 }),
                ],
            );
            m.set_automated_parameter(27, 0.5);
            m.process(&mut pcm[131..150], &[note_on(72)]);
            for part in pcm[150..].chunks_mut(block) {
                m.set_automated_parameter(27, 0.5);
                m.process(part, &[]);
            }
        });
        pcm
    };
    let reference = play(128);
    assert!(reference.iter().flatten().any(|x| x.abs() > 0.01));
    assert!(reference == play(73));
}

#[test]
fn mosaic_pedal_lift_triggers_the_new_release_layer_once_and_extends_the_tail() {
    let row = REGISTRATIONS.iter().find(|r| r.kind == 17).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    values[7] = 0.;
    values[22] = 0.;
    let mut m = automated_mosaic(ZONES, &values);
    let mut pcm = [[0.; 2]; 512];
    without_allocations(|| {
        m.process(
            &mut pcm,
            &[
                note_on(60),
                event(MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                }),
            ],
        );
        m.process(&mut pcm, &[note_off(60)]);
        assert_eq!(m.active_voices(), Some(1));
        m.set_automated_parameter(26, 0.);
        m.set_automated_parameter(22, 1.);
        m.set_automated_parameter(2, 0.);
        m.process(&mut pcm, &[]);
        assert_eq!(m.active_voices(), Some(1));
        assert!(pcm.iter().flatten().any(|x| x.abs() > 0.01));
        m.set_automated_parameter(26, 0.);
        m.process(&mut pcm, &[]);
        assert_eq!(m.active_voices(), Some(1));
        assert!(m.tail_frames() >= 12288);
    });
}
const MOSAIC_NATIVE: [(usize, f32); 20] = [
    (16, 0.03929892),
    (17, 0.05184816),
    (60, -0.05944375),
    (255, -0.05944375),
    (256, -0.00072652),
    (275, 0.007053055),
    (511, -0.006025334),
    (512, -0.005990265),
    (515, -0.003539034),
    (740, 0.0003329552),
    (1023, -0.000967044),
    (1024, -0.0008997843),
    (1025, -0.0007595929),
    (1055, -0.0003566194),
    (1535, 0.0002783628),
    (1536, -0.0417667),
    (1600, 0.05129243),
    (2047, 0.01588252),
    (3000, -0.01345509),
    (4095, 0.),
];

#[test]
fn mosaic_limits_and_fades_are_applied_to_subsequent_strikes() {
    let mut m = automated_mosaic(ZONES, &[]);
    let mut samples = [[0.; 2]; 64];
    without_allocations(|| {
        m.set_automated_parameter(21, 0.);
        m.set_automated_parameter(20, 1.);
        for _ in 0..4 {
            m.process(&mut samples, &[note_on(60)]);
        }
        assert_eq!(m.active_voices(), Some(4));
        m.set_automated_parameter(20, 0.);
        m.process(&mut samples, &[]);
        assert_eq!(m.active_voices(), Some(4));
        m.process(&mut samples[..32], &[note_on(60)]);
        assert_eq!(m.active_voices(), Some(5));
        m.process(&mut samples, &[]);
        assert_eq!(m.active_voices(), Some(1));
        m.set_automated_parameter(19, 0.);
        for pitch in 61..=77 {
            m.process(&mut samples, &[note_on(pitch)]);
        }
        assert_eq!(m.active_voices(), Some(16));
        m.set_automated_parameter(11, 1.);
        m.process(&mut samples, &[note_on(78)]);
        assert_eq!(m.active_voices(), Some(17));
        for _ in 0..3 {
            m.process(&mut samples, &[]);
        }
        assert_eq!(m.active_voices(), Some(1));
    });
}

#[test]
fn mosaic_prepares_for_the_lowest_automated_release_pitch_without_applying_it() {
    let root = tempfile::tempdir().unwrap();
    sample(&root.path().join("fixture.wav"));
    let node = json!({"kind":17,"state":"plugin-states/device.bin"});
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 root=60 lm=1\nzone f=0 root=60 klo=60 khi=60 trig=1\n";
    let row = REGISTRATIONS.iter().find(|r| r.kind == 17).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    values[22] = 0.;
    let doc = open(root.path(), &node, &state(&values, program));
    let mut part = track(node);
    let prepare = |track: &serde_json::Value| Instrument::prepare(&doc, track, RATE).unwrap();
    let mut plain = prepare(&part);
    let lane = |id: &str, end: f32| {
        json!({"target":3,"deviceIndex":-1,"pluginParamId":id,
        "points":[{"beat":0,"value":0.5},{"beat":1,"value":end}]})
    };
    part["automation"] = json!([
        lane("relon", 1.),
        lane("transpose", 0.),
        lane("bendrange", 0.5)
    ]);
    let mut automated = prepare(&part);
    assert!(automated.tail_frames() >= 8 * 3072);
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    let notes = [note_on(60), note_off(60)];
    plain.process(&mut a, &notes);
    automated.process(&mut b, &notes);
    assert_eq!(a, b);
    part["automation"][0]["suppressRead"] = json!(true);
    assert_eq!(prepare(&part).tail_frames(), plain.tail_frames());
    part["automation"][0]["suppressRead"] = json!(false);
    part["automation"][0]["chain"] = json!(0);
    assert_eq!(prepare(&part).tail_frames(), plain.tail_frames());
}

#[test]
fn mosaic_macro_tail_uses_both_release_zones_and_envelope_extrema() {
    let program = "mosaic 1\nfile fixture.wav\nzone f=0 root=60 lm=1\nzone f=0 root=60 klo=60 khi=60 trig=1\n";
    let mosaic = automated_mosaic(program, &[]);
    let plain = mosaic.tail_frames();
    let mut bounds = ndms_instruments::AutomationBounds::from([(2, [0., 0.5]), (27, [0., 0.5])]);
    let mut reference = automated_mosaic(program, &[]);
    reference.set_automated_parameter(2, 0.);
    reference.set_automated_parameter(27, 0.5);
    assert_eq!(
        mosaic.tail_frames_with_automation(&bounds),
        reference.tail_frames()
    );
    assert!(reference.tail_frames() > plain);
    bounds.insert(7, [0., 1.]);
    reference.set_automated_parameter(7, 1.);
    assert_eq!(
        mosaic.tail_frames_with_automation(&bounds),
        reference.tail_frames()
    );
    assert_eq!(mosaic.tail_frames(), plain);
}

#[test]
fn f1121_mosaic_reports_elapsed_attack_even_when_its_level_is_curved() {
    let mut synth = automated_mosaic(ZONES, &[]);
    synth.set_automated_parameter(4, 0.);
    synth.set_automated_parameter(33, 1.);
    let scope = synth.observe_synth_scope().unwrap();
    let mut data = [0.; 138];
    let mut block = [[0.; 2]; 6];
    synth.process(&mut block, &[note_on(60)]);
    assert_eq!(scope.read(&mut data), 138);
    assert!(data[8] > 0.55);
    assert_eq!(data[136], 0.);
    assert!((data[137] - 0.25).abs() < 1e-6, "{}", data[137]);
    synth.process(&mut block, &[]);
    scope.read(&mut data);
    assert!((data[137] - 0.5).abs() < 1e-6);
}
