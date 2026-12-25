// SPDX-License-Identifier: AGPL-3.0-only
// Session performance span behavior follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use serde_json::{Value, json};

use super::NotaPassSpan;
use crate::NotaResult;

const EPS: f64 = 1e-9;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub(super) wire: NotaPassSpan,
    pub(super) gain: f32,
}

pub(super) fn begin(spans: &mut Vec<Span>, span: Span) {
    close_matching(spans, span.wire.start_beat, |previous| {
        previous.track_id == span.wire.track_id
    });
    spans.push(span);
}

pub(super) fn close_matching(
    spans: &mut Vec<Span>,
    beat: f64,
    mut matches: impl FnMut(&NotaPassSpan) -> bool,
) {
    for span in spans
        .iter_mut()
        .filter(|span| span.wire.open != 0 && matches(&span.wire))
    {
        span.wire.end_beat = beat.max(span.wire.start_beat);
        span.wire.open = 0;
    }
    spans.retain(|span| span.wire.open != 0 || span.wire.end_beat - span.wire.start_beat > EPS);
}

pub(super) fn close_all(spans: &mut Vec<Span>, beat: f64) {
    close_matching(spans, beat, |_| true);
}

pub(super) fn rollover(spans: &mut Vec<Span>, loop_start: f64, loop_end: f64) {
    let previous = spans.len();
    for index in 0..previous {
        let mut continued = spans[index];
        if continued.wire.open == 0 {
            continue;
        }
        spans[index].wire.end_beat = loop_end.max(continued.wire.start_beat);
        spans[index].wire.open = 0;
        continued.wire.slot_pos += (loop_end - continued.wire.start_beat).max(0.0);
        continued.wire.start_beat = loop_start;
        continued.wire.end_beat = loop_start;
        spans.push(continued);
    }
    spans.retain(|span| span.wire.open != 0 || span.wire.end_beat - span.wire.start_beat > EPS);
}

pub(super) fn repetitions(
    wire: NotaPassSpan,
    length: f64,
    loops: bool,
) -> Result<Vec<f64>, NotaResult> {
    ndms_recording::repetitions(source(wire, 1.0), length, loops)
        .map_err(|_| NotaResult::InvalidArg)
}

pub(super) fn unroll_midi(
    slot: &Value,
    span: Span,
    length: f64,
    loops: bool,
) -> Result<Value, NotaResult> {
    ndms_recording::unroll_midi(slot, source(span.wire, span.gain), length, loops)
        .map_err(|_| NotaResult::InvalidArg)
}

fn source(wire: NotaPassSpan, gain: f32) -> ndms_recording::SessionSpan {
    ndms_recording::SessionSpan {
        start_beat: wire.start_beat,
        end_beat: wire.end_beat,
        phase: wire.slot_pos,
        gain,
    }
}

fn selftest() -> i32 {
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let open = |track_id, slot, start_beat, slot_pos, gain| Span {
        wire: NotaPassSpan {
            track_id,
            slot,
            start_beat,
            end_beat: start_beat,
            slot_pos,
            open: 1,
            warped: 0,
        },
        gain,
    };
    let mut spans = Vec::new();
    begin(&mut spans, open(1, 0, 0.0, 0.0, 1.0));
    begin(&mut spans, open(2, 3, 4.0, 0.0, 1.0));
    begin(&mut spans, open(1, 1, 8.0, 0.0, 1.0));
    close_matching(&mut spans, 12.0, |span| span.track_id == 2);
    begin(&mut spans, open(2, 2, 12.0, 0.0, 1.0));
    close_matching(&mut spans, 12.0, |span| span.track_id == 2);
    close_all(&mut spans, 16.0);
    if spans.len() != 3 {
        return 1;
    }
    let [first, second, third] = [spans[0].wire, spans[1].wire, spans[2].wire];
    if first.track_id != 1 || !near(first.end_beat, 8.0) {
        return 2;
    }
    if second.track_id != 2
        || second.slot != 3
        || !near(second.start_beat, 4.0)
        || !near(second.end_beat, 12.0)
    {
        return 3;
    }
    if third.slot != 1 || !near(third.end_beat, 16.0) {
        return 4;
    }
    spans.clear();
    begin(&mut spans, open(1, 0, 2.0, 0.0, 1.0));
    rollover(&mut spans, 0.0, 8.0);
    close_all(&mut spans, 3.0);
    if spans.len() != 2 {
        return 5;
    }
    let [first, second] = [spans[0].wire, spans[1].wire];
    if !near(first.end_beat, 8.0)
        || !near(second.start_beat, 0.0)
        || !near(second.slot_pos, 6.0)
        || !near(second.end_beat, 3.0)
    {
        return 6;
    }

    let number = |value: &Value| value.as_f64().unwrap_or(f64::NAN);
    let count = |clip: &Value| clip["notes"].as_array().map_or(0, Vec::len);
    let mut span = open(1, 0, 10.0, 1.0, 2.0);
    span.wire.open = 0;
    span.wire.end_beat = 14.0;
    let slot = json!({"notes":[
        {"pitch":60,"start":0.0,"length":0.5,"velocity":0.5},
        {"pitch":62,"start":1.0,"length":3.0,"velocity":0.5}
    ]});
    let Ok(clip) = unroll_midi(&slot, span, 2.0, true) else {
        return 7;
    };
    if count(&clip) != 4 || !near(number(&clip["lengthBeats"]), 4.0) {
        return 7;
    }
    let notes = &clip["notes"];
    if notes[0]["pitch"] != 62 || !near(number(&notes[0]["length"]), 3.0) {
        return 8;
    }
    if notes[2]["pitch"] != 62 || !near(number(&notes[2]["length"]), 2.0) {
        return 9;
    }
    if !near(number(&notes[1]["velocity"]), 1.0) {
        return 10;
    }
    if !unroll_midi(&slot, span, 2.0, false).is_ok_and(|clip| count(&clip) == 1) {
        return 11;
    }
    let mut late = span;
    late.wire.slot_pos = 3.0;
    if !unroll_midi(&slot, late, 2.0, false).is_ok_and(|clip| count(&clip) == 0) {
        return 12;
    }
    let held = json!({"notes":[{"pitch":55,"start":0.0,"length":3.0,"velocity":0.5}]});
    let Ok(clip) = unroll_midi(&held, span, 4.0, true) else {
        return 13;
    };
    let notes = &clip["notes"];
    if notes[0]["pitch"] != 55
        || !near(number(&notes[0]["start"]), 0.0)
        || !near(number(&notes[0]["length"]), 2.0)
    {
        return 13;
    }
    if count(&clip) != 2 || !near(number(&notes[1]["start"]), 3.0) {
        return 14;
    }

    let ctrl = json!({"controllers":[{"ctl":1,"beats":[0.0,2.0],"values":[0.0,1.0]}]});
    let mut span = open(1, 0, 0.0, 0.0, 1.0);
    span.wire.open = 0;
    span.wire.end_beat = 3.0;
    let Ok(clip) = unroll_midi(&ctrl, span, 2.0, true) else {
        return 15;
    };
    let run = &clip["controllers"][0];
    let value = |beat| ndms_recording::controller_value_at(run, beat).unwrap_or(f64::NAN);
    let close = |a: f64, b: f64| (a - b).abs() < 1e-3;
    if !close(value(1.0), 0.5) || value(1.999) < 0.99 {
        return 16;
    }
    if !close(value(2.0), 0.0) || !close(value(2.5), 0.25) {
        return 17;
    }
    if !close(value(3.0), 0.5) {
        return 18;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_session_pass_selftest(engine: *mut crate::NotaEngine) -> i32 {
    crate::access(engine, -1, -1, |_| selftest())
}
