// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Controller diagnostics follow Nota's EngineAutomationClipMaster.cpp.

use ndms_midi::{MidiEvent, MidiEventKind, MidiPlayer, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{NotaEngine, access, guarded};

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_timed_events_selftest(handle: *mut NotaEngine) -> i32 {
    if !access(handle, false, false, |_| true) {
        return 0;
    }
    guarded(0, || {
        i32::from(ndms_engine::release_diagnostics::timed_events())
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_articulation_selftest(handle: *mut NotaEngine) -> i32 {
    if !access(handle, false, false, |_| true) {
        return -1;
    }
    guarded(-1, ndms_engine::release_diagnostics::articulation_cases)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_midi_ctl_selftest(handle: *mut NotaEngine) -> i32 {
    if !access(handle, false, false, |_| true) {
        return -1;
    }
    guarded(-1, || {
        let playback = controller_playback().err().unwrap_or_default();
        if playback != 0 {
            return playback;
        }
        crate::recording::controller_fold_selftest()
    })
}

fn verify(predicate: bool, code: i32) -> Result<(), i32> {
    predicate.then_some(()).ok_or(code)
}

fn timeline(controllers: &Value, rate: u32, length: f64) -> Option<MidiTimeline> {
    let empty = ProjectDocument::new();
    let mut manifest = empty.manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["session"] = json!({"launchQuant":0.0});
    manifest["tracks"] = json!([{
        "type": 1,
        "midiClips": [{"lengthBeats":length,"controllers":controllers}],
        "sessionSlots": [{"scene":0,"lengthBeats":length,"controllers":controllers}]
    }]);
    let document = empty.with_manifest(manifest).ok()?;
    MidiTimeline::prepare(&document, &TempoMap::constant(120.0).ok()?, rate).ok()
}

fn capture(
    player: &mut MidiPlayer,
    timeline: &MidiTimeline,
    frames: u32,
) -> Option<Vec<MidiEvent>> {
    let mut events = Vec::new();
    player
        .process(timeline, frames, |event| events.push(event))
        .ok()?;
    Some(events)
}

fn control(events: &[MidiEvent], sample: u32, cc: u8, value: f32) -> bool {
    events.iter().any(|event| {
        event.frame_offset == sample
            && matches!(event.kind.with_normalized_controller(),
                MidiEventKind::Controller { controller, value: actual, .. }
                    if controller == cc && actual == value)
    })
}

fn controller_playback() -> Result<(), i32> {
    let points = json!([
        {"ctl":64,"beats":[1.0,3.0],"values":[1.0,0.0]},
        {"ctl":1,"beats":[0.0,2.0],"values":[0.0,1.0]}
    ]);
    let full = timeline(&points, 48_000, 6.0).ok_or(1)?;
    let mut player = full.new_player();
    for (beat, value) in [(2.0, 1.0), (2.999, 1.0), (3.5, 0.0)] {
        player.seek((beat * 24_000.0_f64).round() as u64);
        verify(
            control(&capture(&mut player, &full, 1).ok_or(1)?, 0, 64, value),
            1,
        )?;
    }
    for (beat, value) in [(1.0, 0.5), (5.0, 1.0)] {
        player.seek((beat * 24_000.0_f64).round() as u64);
        verify(
            control(&capture(&mut player, &full, 1).ok_or(2)?, 0, 1, value),
            2,
        )?;
    }

    let mini = timeline(&points, 200, 4.0).ok_or(4)?;
    let mut events = Vec::new();
    mini.arrangement_events(0, 256, |event| events.push(event));
    verify(
        control(&events, 0, 1, 0.0)
            && control(&events, 100, 64, 1.0)
            && !control(&events, 0, 64, 1.0)
            && control(&events, 128, 1, 0.64),
        4,
    )?;
    for size in [32, 64, 128] {
        events.clear();
        mini.arrangement_events(64, size, |event| events.push(event));
        verify(control(&events, 0, 1, 0.32), 4)?;

        let mut session = mini.new_player();
        session.queue_slot(&mini, 0, 0).map_err(|_| 4)?;
        let _ = capture(&mut session, &mini, 64).ok_or(4)?;
        verify(
            control(&capture(&mut session, &mini, size).ok_or(4)?, 0, 1, 0.32),
            4,
        )?;
    }

    let mut player = mini.new_player();
    player.seek(250);
    let chased = capture(&mut player, &mini, 64).ok_or(5)?;
    verify(
        control(&chased, 0, 64, 1.0) && control(&chased, 0, 1, 1.0),
        5,
    )?;

    let reset = timeline(
        &json!([
            {"ctl":64,"beats":[0.0],"values":[1.0]},
            {"ctl":1,"beats":[0.0],"values":[0.7]}
        ]),
        200,
        2.0,
    )
    .ok_or(6)?;
    events.clear();
    reset.arrangement_events(150, 100, |event| events.push(event));
    verify(events.len() == 1 && control(&events, 50, 64, 0.0), 6)
}
