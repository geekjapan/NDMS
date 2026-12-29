// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_effects::{Effect, Frame, ProcessContext};

pub(in crate::devices_editor::effect_panel) fn set(
    song: &mut ProjectSession,
    edits: &[(usize, f64)],
) {
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let commands: Vec<_> = edits
        .iter()
        .map(|&(index, value)| Command::SetDeviceParameter {
            device,
            index,
            value,
        })
        .collect();
    song.apply(song.stamp(), &commands).unwrap();
}

pub(in crate::devices_editor::effect_panel) fn params(song: &ProjectSession) -> &serde_json::Value {
    &song.document().manifest()["tracks"][0]["devices"][0]["params"]
}

pub(in crate::devices_editor::effect_panel) fn render(
    song: &ProjectSession,
    hz: f64,
) -> Vec<Frame> {
    render_tone(song, hz, 1.)
}

pub(in crate::devices_editor::effect_panel) fn render_side(
    song: &ProjectSession,
    hz: f64,
) -> Vec<Frame> {
    render_tone(song, hz, -1.)
}

fn render_tone(song: &ProjectSession, hz: f64, right_polarity: f32) -> Vec<Frame> {
    let device = &song.document().manifest()["tracks"][0]["devices"][0];
    let mut effect = Effect::prepare(device, 48_000, 128).unwrap();
    let mut pcm: Vec<_> = (0..12_000)
        .map(|i| {
            let phase = std::f64::consts::TAU * hz * f64::from(i) / 48_000.;
            let x = (phase.sin() * 0.25) as f32;
            [x, x * right_polarity]
        })
        .collect();
    for (i, samples) in pcm.chunks_mut(128).enumerate() {
        effect.process(
            samples,
            ProcessContext {
                start_frame: (i * 128) as u64,
                beat: (i * 128) as f64 / 24_000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    assert!(pcm.iter().flatten().all(|x| x.is_finite()));
    pcm
}

pub(in crate::devices_editor::effect_panel) fn gain(pcm: &[Frame], channel: usize) -> f64 {
    let tail = &pcm[pcm.len() - 4800..];
    let power: f64 = tail.iter().map(|x| f64::from(x[channel]).powi(2)).sum();
    10. * (power / (4800. * 0.25_f64.powi(2) * 0.5)).log10()
}
