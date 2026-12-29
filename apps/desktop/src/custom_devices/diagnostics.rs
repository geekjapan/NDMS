// SPDX-License-Identifier: AGPL-3.0-only

use super::CustomTelemetry;

pub(crate) struct FaultStatus {
    pub(crate) message: String,
    pub(crate) can_clear: bool,
    /// Approved, but no block has run yet. The device has not stopped.
    pub(crate) waiting: bool,
}

pub(crate) fn fault_status(telemetry: &CustomTelemetry) -> Option<FaultStatus> {
    let (code, beat, instruction) = telemetry.fault();
    describe(code, beat, instruction, telemetry.overrun_ms())
}

/// `bar:beat.tenth` in 4/4, as `CustomDeviceCard.BarBeat` in Nota DAW writes a fault position.
fn bar_beat(beat: f64) -> String {
    let beat = beat.max(0.0);
    let bar = (beat / 4.0).trunc();
    format!(
        "{}:{:.1}",
        bar + 1.0,
        ((beat - bar * 4.0 + 1.0) * 10.0).round() / 10.0
    )
}

fn describe(code: i32, beat: f64, instruction: i32, overrun_ms: f32) -> Option<FaultStatus> {
    let at = bar_beat(beat);
    let mut message = match code {
        0 => return None,
        1 => format!("Non-finite DSP output at {at}."),
        2 => {
            format!("Audio dropout at {at}. DSP exceeded the block duration by {overrun_ms:.1} ms.")
        }
        3 => "Program approval was revoked. Inspect the source before approving it again.".into(),
        4 => "Approved. Waiting for the first playback block.".into(),
        5 => format!("DSP processing budget exceeded at {at}."),
        _ => format!("DSP processing halted at {at}."),
    };
    if instruction >= 0 {
        message.push_str(&format!(" Instruction {instruction}."));
    }
    Some(FaultStatus {
        message,
        can_clear: matches!(code, 1 | 2 | 5 | 6),
        waiting: code == 4,
    })
}

#[test]
fn f2356_dsp_status_gives_the_reason_position_and_correct_recovery_action() {
    assert!(describe(0, 0.0, -1, 0.0).is_none());
    let dropout = describe(2, 4.5, -1, 1.48).unwrap();
    assert!(dropout.can_clear);
    // CustomDeviceCard.cs:161-167 reads a beat as bar:beat.tenth in 4/4.
    assert!(dropout.message.contains("dropout at 2:1.5"));
    assert!(dropout.message.contains("1.5 ms"));
    let exhausted = describe(5, 7.25, 9, 0.0).unwrap();
    assert!(exhausted.can_clear);
    // 7.25 is a tie, which .NET's "0.0" format rounds away from zero.
    assert!(exhausted.message.contains("budget exceeded at 2:4.3"));
    assert!(exhausted.message.contains("Instruction 9"));
    assert!(!exhausted.message.contains(" ms"));
    for state in [3, 4] {
        assert!(!describe(state, 0.0, -1, 0.0).unwrap().can_clear);
    }
}
