// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tempo::Gesture;
use super::*;

fn start(app: &mut Desktop, ctx: &Context, bars: u8) {
    app.recording.settings.count_in_bars = bars;
    app.dispatch(Action::Recording(RecordingAction::Start), ctx);
    assert!(capture(app).count_in_waiting());
    assert!(app.playback.slot_count_pending());
}

fn finish_count_in(app: &mut Desktop, clock: &mut SteppedClock) -> ndms_realtime::Snapshot {
    for _ in 0..600 {
        clock.step();
        if !app.playback.slot_count_pending() {
            let snapshot = app.playback.recording_test_snapshot();
            assert!(snapshot.playing && snapshot.position > 0);
            assert!(capture(app).count_in_waiting());
            return snapshot;
        }
    }
    panic!("the callback did not finish starting the Arrangement take");
}

fn stop(app: &mut Desktop, ctx: &Context) {
    stop_take(app, ctx);
    until(app, ctx, "the stopped take", |app| {
        !matches!(app.recording.phase, Phase::Finishing(..))
    });
}

fn stop_with_pending_tap(bars: u8, import_first: bool) -> (usize, Vec<[f32; 2]>) {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(
        bus_project(tmp.path(), json!({"bpm":120})),
        &ctx,
        tmp.path(),
    );
    let original = manifest(&app).clone();
    let mut clock = SteppedClock::connect(&mut app);
    start(&mut app, &ctx, bars);
    tap(&mut app, &ctx, 100.0);
    assert!(app.recording.tapped_tempo.is_some());
    let callback = finish_count_in(&mut app, &mut clock);
    assert_eq!(callback.position, if bars == 0 { 512 } else { 256 });
    if import_first {
        tick(&mut app, &ctx);
    }
    stop(&mut app, &ctx);
    assert_landed(&app);
    assert!(app.recording.tapped_tempo.is_none());
    assert_eq!(bpm(&app), 120.0, "{bars} bars, UI first={import_first}");
    assert_tempo_step(session(&app), callback.session_beat);
    let audio = recorded(&app);
    assert_eq!(audio.0, 0);
    assert_eq!(audio.1.len() as u64, callback.position);
    assert!(audio.1.iter().any(|sample| *sample != [0.0; 2]));

    let landed = manifest(&app).clone();
    assert_eq!(session(&app).history_depth(), (2, 0));
    for _ in 0..2 {
        accepted(&mut app, &ctx, Action::Undo);
        tick(&mut app, &ctx);
    }
    assert_eq!(manifest(&app), &original);
    assert!(!session(&app).can_undo());
    for _ in 0..2 {
        accepted(&mut app, &ctx, Action::Redo);
        tick(&mut app, &ctx);
    }
    assert_eq!(manifest(&app), &landed);
    assert!(!session(&app).can_redo());
    let save = tmp.path().join("stopped.nota");
    assert!(app.save_to(&ctx, &save, false));
    let reopened = ProjectSession::new(ProjectDocument::open(&save).unwrap());
    assert_tempo_step(&reopened, callback.session_beat);
    let document = reopened.document();
    let clip = &document.manifest()["tracks"][1]["audioClips"][0];
    let sample = clip["sample"].as_str().unwrap();
    let saved_audio = Audio::read(&document.resolve_sample(sample).unwrap()).unwrap();
    assert_eq!(audio.1, saved_audio.frames);

    app.playback.wait_for_prepared_graph();
    for _ in 0..4 {
        clock.step();
        tick(&mut app, &ctx);
    }
    start(&mut app, &ctx, 0);
    finish_count_in(&mut app, &mut clock);
    tick(&mut app, &ctx);
    assert!(app.recording.tapped_tempo.is_none());
    assert_eq!(bpm(&app), 120.0);
    assert_tempo_step(session(&app), callback.session_beat);
    stop(&mut app, &ctx);
    audio
}

#[test]
fn stop_consumes_a_tap_after_the_zero_bar_start() {
    assert_eq!(
        stop_with_pending_tap(0, false),
        stop_with_pending_tap(0, true)
    );
}

#[test]
fn stop_consumes_a_tap_after_the_one_bar_start() {
    assert_eq!(
        stop_with_pending_tap(1, false),
        stop_with_pending_tap(1, true)
    );
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Controller,
    Numeric,
    Drag,
    Commands,
    Panel,
    Tap,
}

fn change(app: &mut Desktop, ctx: &Context, input: Input, bpm: f64, stamp: ndms_session::Stamp) {
    let commands = vec![Command::SetTempo { bpm }];
    let action = match input {
        Input::Controller => Action::ControllerCommands(commands),
        Input::Numeric => Action::TempoGesture(stamp, Some(Gesture::Set(bpm))),
        Input::Drag => {
            app.dispatch(
                Action::TempoGesture(stamp, Some(Gesture::Drag { bpm, changed: true })),
                ctx,
            );
            Action::TempoGesture(stamp, Some(Gesture::Release { bpm, changed: true }))
        }
        Input::Commands => Action::Commands(commands),
        Input::Panel => Action::PanelCommands(stamp, commands),
        Input::Tap => return tap(app, ctx, bpm),
    };
    app.dispatch(action, ctx);
}

#[test]
fn an_accepted_count_in_tempo_follows_the_queued_tap() {
    for input in [
        Input::Controller,
        Input::Numeric,
        Input::Drag,
        Input::Commands,
        Input::Panel,
        Input::Tap,
    ] {
        for tick_first in [false, true] {
            let ctx = Context::default();
            let tmp = tempfile::tempdir().unwrap();
            let mut app = open(
                bus_project(tmp.path(), json!({"bpm":120})),
                &ctx,
                tmp.path(),
            );
            let mut clock = SteppedClock::connect(&mut app);
            start(&mut app, &ctx, 1);
            tap(&mut app, &ctx, 100.0);
            assert_eq!(bpm(&app), 120.0);
            clock.step();
            assert!(!app.playback.arrangement_callback_playing());
            if tick_first {
                tick(&mut app, &ctx);
                assert_eq!(bpm(&app), 100.0);
            }
            let stamp = session(&app).stamp();
            change(&mut app, &ctx, input, 140.0, stamp);
            assert_eq!(bpm(&app), 140.0, "{input:?}, UI first={tick_first}");
            assert!(
                app.recording.tapped_tempo.is_none(),
                "{input:?}, UI first={tick_first}"
            );
            assert_eq!(session(&app).history_depth(), (2, 0));
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            finish_count_in(&mut app, &mut clock);
            tick(&mut app, &ctx);
            assert_eq!(bpm(&app), 140.0);
            assert!(!session(&app).playback_tempo().unwrap().has_tempo_lane());
            stop(&mut app, &ctx);
        }
    }
}

#[test]
fn a_rejected_count_in_tempo_preserves_the_queued_tap() {
    for input in [Input::Numeric, Input::Panel, Input::Commands] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(
            bus_project(tmp.path(), json!({"bpm":120})),
            &ctx,
            tmp.path(),
        );
        let mut clock = SteppedClock::connect(&mut app);
        start(&mut app, &ctx, 1);
        tap(&mut app, &ctx, 100.0);
        clock.step();
        let current = session(&app).stamp();
        let stale = ndms_session::Stamp {
            generation: current.generation.wrapping_sub(1),
            ..current
        };
        let replacement = if matches!(input, Input::Commands) {
            f64::NAN
        } else {
            140.0
        };
        change(&mut app, &ctx, input, replacement, stale);
        assert_eq!(session(&app).stamp(), current, "{input:?}");
        assert!(app.recording.tapped_tempo.is_some(), "{input:?}");
        let callback = finish_count_in(&mut app, &mut clock);
        tick(&mut app, &ctx);
        assert_tempo_step(session(&app), callback.session_beat);
        stop(&mut app, &ctx);
    }
}

#[derive(Clone, Copy, Debug)]
enum BoundaryInput {
    Manual(Input),
    Undo,
    Redo,
}

fn completion_pending(
    app: &mut Desktop,
    clock: &mut SteppedClock,
    bars: u8,
    check: impl FnOnce(&mut Desktop),
) {
    if bars == 1 {
        while_arrangement_completion_pending(app, clock, check);
        return;
    }
    finish_count_in(app, clock);
    app.playback
        .recording_preview_control()
        .unwrap()
        .play_after_count_in(1, Box::new(|_, _| {}))
        .unwrap();
    check(app);
    app.playback.recording_preview_control().unwrap().play();
}

fn completing_start(bars: u8, input: BoundaryInput) {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let original = if matches!(input, BoundaryInput::Undo) {
        130
    } else {
        120
    };
    let mut app = open(
        bus_project(tmp.path(), json!({"bpm":original})),
        &ctx,
        tmp.path(),
    );
    let mut clock = SteppedClock::connect(&mut app);
    if matches!(input, BoundaryInput::Undo | BoundaryInput::Redo) {
        let bpm = if matches!(input, BoundaryInput::Undo) {
            120.0
        } else {
            130.0
        };
        accepted(
            &mut app,
            &ctx,
            Action::Commands(vec![Command::SetTempo { bpm }]),
        );
        if matches!(input, BoundaryInput::Redo) {
            accepted(&mut app, &ctx, Action::Undo);
        }
        for _ in 0..3 {
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            clock.step();
        }
    }
    let before = bpm(&app);
    start(&mut app, &ctx, bars);
    let mut at = 0.0;
    completion_pending(&mut app, &mut clock, bars, |app| {
        let snapshot = app.playback.recording_test_snapshot();
        at = snapshot.session_beat;
        assert!(snapshot.playing && app.playback.slot_count_pending());
        assert_eq!(snapshot.position, if bars == 0 { 512 } else { 256 });
        assert!(capture(app).count_in_waiting());
        let stamp = session(app).stamp();
        let depth = session(app).history_depth();
        match input {
            BoundaryInput::Manual(input) => change(app, &ctx, input, 100.0, stamp),
            BoundaryInput::Undo => app.dispatch(Action::Undo, &ctx),
            BoundaryInput::Redo => app.dispatch(Action::Redo, &ctx),
        }
        tick(app, &ctx);
        eprintln!(
            "{bars} bars, {input:?}, pos={}, playing={}, pending={}, base={} -> {}, history={depth:?} -> {:?}",
            snapshot.position,
            snapshot.playing,
            app.playback.slot_count_pending(),
            before,
            bpm(app),
            session(app).history_depth()
        );
        assert_eq!(session(app).stamp(), stamp, "{bars} bars, {input:?}");
        assert_eq!(session(app).history_depth(), depth);
        assert_eq!(bpm(app), before);
        assert_eq!(
            app.recording.tapped_tempo.is_some(),
            matches!(input, BoundaryInput::Manual(Input::Tap))
        );
    });
    assert!(!app.playback.slot_count_pending());
    tick(&mut app, &ctx);
    assert_eq!(bpm(&app), before);
    if matches!(input, BoundaryInput::Manual(Input::Tap)) {
        assert_tempo_step(session(&app), at);
    } else {
        assert!(!session(&app).playback_tempo().unwrap().has_tempo_lane());
    }
    assert!(app.recording.tapped_tempo.is_none());
    stop(&mut app, &ctx);
}

#[test]
fn arrangement_start_completion_defers_taps_and_blocks_other_tempo_inputs() {
    let mut failures = Vec::new();
    for bars in [0, 1] {
        for input in [
            BoundaryInput::Manual(Input::Controller),
            BoundaryInput::Manual(Input::Numeric),
            BoundaryInput::Manual(Input::Drag),
            BoundaryInput::Manual(Input::Commands),
            BoundaryInput::Manual(Input::Panel),
            BoundaryInput::Undo,
            BoundaryInput::Redo,
            BoundaryInput::Manual(Input::Tap),
        ] {
            if std::panic::catch_unwind(|| completing_start(bars, input)).is_err() {
                failures.push((bars, input));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

fn at_unimported_start(
    check: impl Fn(&mut Desktop, &Context, ndms_session::Stamp, ndms_session::Stamp, f64),
) {
    for bars in [0, 1] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(
            bus_project(tmp.path(), json!({"bpm":120})),
            &ctx,
            tmp.path(),
        );
        let mut clock = SteppedClock::connect(&mut app);
        let stale = session(&app).stamp();
        let source = track(&app, 0);
        accepted(
            &mut app,
            &ctx,
            Action::Commands(vec![Command::SetVolume {
                track: source,
                value: 0.5,
            }]),
        );
        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        clock.step();
        tick(&mut app, &ctx);
        let before = session(&app).stamp();
        assert_ne!(stale, before);
        start(&mut app, &ctx, bars);
        tap(&mut app, &ctx, 100.0);
        let at = finish_count_in(&mut app, &mut clock).session_beat;
        check(&mut app, &ctx, stale, before, at);
        stop(&mut app, &ctx);
    }
}

#[test]
fn panel_keeps_a_stale_stamp_when_importing_the_queued_tap() {
    for use_stale in [true, false] {
        at_unimported_start(|app, ctx, stale, before, beat| {
            let supplied = if use_stale { stale } else { before };
            let mut action =
                Action::PanelCommands(supplied, vec![Command::SetTempo { bpm: 140.0 }]);
            app.sync_take_tempo_edit(&mut action, ctx);
            let after = session(app).stamp();
            let Action::PanelCommands(processed, _) = &action else {
                unreachable!()
            };
            assert_ne!(after, before);
            assert_tempo_step(session(app), beat);
            eprintln!("Panel supplied={supplied:?} processed={processed:?} after={after:?}");
            assert_eq!(*processed, if use_stale { stale } else { after });
            app.notice = None;
            app.dispatch(action, ctx);
            let notice = app.notice.as_ref().expect("the panel edit was refused");
            assert_eq!(notice.error, use_stale, "{}", notice.message);
            assert_eq!(session(app).stamp(), after);
            assert_tempo_step(session(app), beat);
        });
    }
}

#[test]
fn gesture_keeps_a_stale_stamp_when_importing_the_queued_tap() {
    for use_stale in [true, false] {
        at_unimported_start(|app, ctx, stale, before, beat| {
            let supplied = if use_stale { stale } else { before };
            let accepted = app.tempo_gesture(supplied, Some(Gesture::Set(140.0)), ctx);
            let after = session(app).stamp();
            let tempo = session(app).playback_tempo().unwrap();
            eprintln!("Gesture supplied={supplied:?} after={after:?} accepted={accepted}");
            assert_eq!(accepted, !use_stale);
            assert_eq!(after.generation, before.generation);
            assert_eq!(bpm(app), 120.0);
            assert_eq!(tempo.clock_bpm(beat), if use_stale { 100.0 } else { 140.0 });
            assert!(app.recording.tapped_tempo.is_none());
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum CountInEdit {
    Redo(bool),
    Undo,
    Numeric,
    VolumeBeforeTap,
    VolumeThenNumeric,
    NumericThenVolume,
}

#[derive(Debug, PartialEq)]
struct HistoryState {
    bpm: f64,
    volume: Value,
    depth: (usize, usize),
    audio_clips: usize,
    midi_clips: Vec<Value>,
}

fn history_state(session: &ProjectSession) -> HistoryState {
    let document = session.document().manifest();
    HistoryState {
        bpm: document["transport"]["bpm"].as_f64().unwrap_or(120.0),
        volume: document["tracks"][0]["volume"].clone(),
        depth: session.history_depth(),
        audio_clips: document["tracks"][1]["audioClips"]
            .as_array()
            .map_or(0, Vec::len),
        midi_clips: document["tracks"][0]["midiClips"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    }
}

#[derive(Debug, PartialEq)]
struct CountInRun {
    after_input: HistoryState,
    first_block: Option<(u64, f64, f64)>,
    landed: HistoryState,
    audio: Option<(usize, Vec<[f32; 2]>)>,
    undo: Vec<HistoryState>,
    redo: Vec<HistoryState>,
}

fn count_in_history_run(
    input: CountInEdit,
    tick_first: bool,
    finish: bool,
    midi: bool,
) -> CountInRun {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let opening = if matches!(input, CountInEdit::Undo) {
        140.0
    } else {
        120.0
    };
    let document = if midi {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e41",
                "transport":{"bpm":opening},
                "tracks":[{"type":1,"armed":true,"volume":1.0,"instrument":{"kind":0}}]
            }))
            .unwrap()
    } else {
        bus_project(tmp.path(), json!({"bpm":opening}))
    };
    let mut app = open(document, &ctx, tmp.path());
    let mut clock = SteppedClock::connect(&mut app);
    let volume = |app: &mut Desktop| {
        let track = track(app, 0);
        accepted(
            app,
            &ctx,
            Action::Commands(vec![Command::SetVolume { track, value: 0.5 }]),
        );
    };
    match input {
        CountInEdit::Redo(_) => {
            accepted(
                &mut app,
                &ctx,
                Action::Commands(vec![Command::SetTempo { bpm: 130.0 }]),
            );
            accepted(&mut app, &ctx, Action::Undo);
        }
        CountInEdit::Undo => {
            accepted(
                &mut app,
                &ctx,
                Action::Commands(vec![Command::SetTempo { bpm: 120.0 }]),
            );
        }
        CountInEdit::VolumeBeforeTap => volume(&mut app),
        _ => {}
    }
    let numeric = |app: &mut Desktop| {
        let stamp = session(app).stamp();
        change(app, &ctx, Input::Numeric, 140.0, stamp);
    };
    app.playback.wait_for_prepared_graph();
    tick(&mut app, &ctx);
    clock.step();
    tick(&mut app, &ctx);
    start(&mut app, &ctx, 1);
    if !matches!(input, CountInEdit::Redo(false)) {
        tap(&mut app, &ctx, 100.0);
    }
    clock.step();
    assert!(app.playback.slot_count_pending() && !app.playback.arrangement_callback_playing());
    if tick_first {
        tick(&mut app, &ctx);
    }
    match input {
        CountInEdit::Redo(_) => app.dispatch(Action::Redo, &ctx),
        CountInEdit::Undo => app.dispatch(Action::Undo, &ctx),
        CountInEdit::Numeric | CountInEdit::VolumeBeforeTap => numeric(&mut app),
        CountInEdit::VolumeThenNumeric => {
            volume(&mut app);
            numeric(&mut app);
        }
        CountInEdit::NumericThenVolume => {
            numeric(&mut app);
            volume(&mut app);
        }
    }
    let after_input = history_state(session(&app));
    let expected = match input {
        CountInEdit::Redo(true) => (100.0, (1, 0)),
        CountInEdit::Redo(false) => (130.0, (1, 0)),
        CountInEdit::Undo => (120.0, (1, 1)),
        CountInEdit::Numeric => (140.0, (2, 0)),
        _ => (140.0, (3, 0)),
    };
    assert_eq!(
        (after_input.bpm, after_input.depth),
        expected,
        "{input:?}, tick_first={tick_first}"
    );
    assert!(app.recording.tapped_tempo.is_none());
    let first_block = if finish {
        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        let snapshot = finish_count_in(&mut app, &mut clock);
        tick(&mut app, &ctx);
        for block in 0..6 {
            if midi && matches!(block, 1 | 4) {
                app.recording.record_virtual_midi(
                    super::super::stepped::host_time(),
                    crate::held_input::Input::KEYBOARD,
                    event(0, block == 4),
                );
            }
            capture(&app).wait_for_audio();
            clock.step();
            tick(&mut app, &ctx);
        }
        Some((
            snapshot.position,
            snapshot.session_beat,
            snapshot.session_bpm,
        ))
    } else {
        None
    };
    stop(&mut app, &ctx);
    let landed = history_state(session(&app));
    let audio = if finish {
        assert_landed(&app);
        if midi {
            assert_eq!(landed.midi_clips.len(), 1);
            assert_eq!(landed.midi_clips[0]["notes"][0]["pitch"], 61);
            None
        } else {
            Some(recorded(&app))
        }
    } else {
        assert!(landed.midi_clips.is_empty() && landed.audio_clips == 0);
        None
    };
    let path = tmp.path().join("history.nota");
    assert!(app.save_to(&ctx, &path, false));
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let reloaded = history_state(&reopened);
    assert_eq!(
        (
            &reloaded.bpm,
            &reloaded.volume,
            reloaded.audio_clips,
            &reloaded.midi_clips
        ),
        (
            &landed.bpm,
            &landed.volume,
            landed.audio_clips,
            &landed.midi_clips
        )
    );
    if let Some((_, pcm)) = &audio {
        let doc = reopened.document();
        let sample = doc.manifest()["tracks"][1]["audioClips"][0]["sample"]
            .as_str()
            .unwrap();
        assert_eq!(
            &Audio::read(&doc.resolve_sample(sample).unwrap())
                .unwrap()
                .frames,
            pcm
        );
    }

    let mut undo = Vec::new();
    while session(&app).can_undo() {
        accepted(&mut app, &ctx, Action::Undo);
        undo.push(history_state(session(&app)));
    }
    let mut redo = Vec::new();
    while session(&app).can_redo() {
        accepted(&mut app, &ctx, Action::Redo);
        redo.push(history_state(session(&app)));
    }
    if matches!(input, CountInEdit::Numeric) {
        let expected = if finish {
            vec![140.0, 100.0, 120.0]
        } else {
            vec![100.0, 120.0]
        };
        assert_eq!(
            undo.iter().map(|state| state.bpm).collect::<Vec<_>>(),
            expected
        );
    }
    CountInRun {
        after_input,
        first_block,
        landed,
        audio,
        undo,
        redo,
    }
}

#[test]
fn tap_precedes_history_during_the_count_in() {
    for input in [
        CountInEdit::Redo(true),
        CountInEdit::Redo(false),
        CountInEdit::Undo,
    ] {
        for finish in [false, true] {
            assert_eq!(
                count_in_history_run(input, false, finish, false),
                count_in_history_run(input, true, finish, false),
                "{input:?}, finish={finish}"
            );
        }
    }
}

#[test]
fn tap_and_independent_edits_keep_their_count_in_history_order() {
    for input in [
        CountInEdit::Numeric,
        CountInEdit::VolumeBeforeTap,
        CountInEdit::VolumeThenNumeric,
        CountInEdit::NumericThenVolume,
    ] {
        for (finish, midi) in [(false, false), (true, false), (true, true)] {
            assert_eq!(
                count_in_history_run(input, false, finish, midi),
                count_in_history_run(input, true, finish, midi),
                "{input:?}, finish={finish}, midi={midi}"
            );
        }
    }
}
