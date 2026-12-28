// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Weak};

use ndms_scripts::{SharedCustomDeviceSource, SharedCustomDeviceState};
use ndms_session::{DeviceId, DeviceKind, ProjectSession};
use serde_json::Value;

use super::{Approvals, Consent, DISABLED_FIELD, GrantKey, Target, resolve};

pub(crate) struct ReviewedAudioSource<'a> {
    grant: &'a Consent,
    device: DeviceId,
    row: &'a Value,
}

impl Approvals {
    pub(crate) fn reviewed_audio_source<'a>(
        &'a self,
        session: &'a ProjectSession,
        device: DeviceId,
    ) -> Option<ReviewedAudioSource<'a>> {
        let grant = self.active.get(&GrantKey::Track(device))?;
        let Target::Track(track_device) = grant.review.target else {
            return None;
        };
        if grant.source_stamp != session.stamp()
            || track_device.stage != DeviceKind::Audio
            || grant.review.source.len() > 64 * 1024
        {
            return None;
        }
        let (_, row) = resolve(session, grant.review.target)?;
        if !row["pluginId"].is_null() || row[DISABLED_FIELD].as_bool() == Some(true) {
            return None;
        }
        Some(ReviewedAudioSource { grant, device, row })
    }
}

impl ReviewedAudioSource<'_> {
    pub(crate) fn snapshot(self) -> (SharedCustomDeviceSource, Weak<()>) {
        let grant = self.grant;
        let state = match grant.telemetry.fault().0 {
            0 => SharedCustomDeviceState::Running,
            3 => SharedCustomDeviceState::Untrusted,
            4 => SharedCustomDeviceState::NoProgram,
            _ => SharedCustomDeviceState::Faulted,
        };
        let visible = !matches!(state, SharedCustomDeviceState::Untrusted);
        let params = grant
            .program
            .parameters()
            .iter()
            .map(|parameter| {
                let normalized = self.row["params"][usize::from(parameter.slot)]
                    .as_f64()
                    .unwrap_or_else(|| grant.review.normalized(parameter));
                format!(
                    "{} = {}",
                    parameter.name,
                    format_parameter(parameter, normalized)
                )
            })
            .collect();
        (
            SharedCustomDeviceSource {
                device: self.device,
                source: visible.then(|| grant.review.source.clone()),
                state,
                params,
            },
            Arc::downgrade(&grant.source_lease),
        )
    }
}

// CustomDeviceService.Format in Nota DAW, copyright 2026 Nota DAW Team and contributors.
fn format_parameter(parameter: &ndms_custom::Parameter, normalized: f64) -> String {
    use ndms_custom::Curve;
    let value = parameter.display(normalized);
    if !parameter.choices.is_empty() {
        let index = (value.round_ties_even() as usize).min(parameter.choices.len() - 1);
        return parameter.choices[index].clone();
    }
    let mut unit = parameter.unit.as_str();
    let mut text = match unit {
        "%" => format!("{:.0}", value * 100.0),
        "Hz" if value >= 1000.0 => {
            unit = "kHz";
            format!("{:.1}", value / 1000.0)
        }
        "Hz" | "ms" if value >= 100.0 => format!("{value:.0}"),
        "Hz" | "ms" | "dB" => format!("{value:.1}"),
        "ct" => format!("{value:.0}"),
        _ if parameter.curve == Curve::Toggle => if value >= 0.5 { "On" } else { "Off" }.to_owned(),
        _ if parameter.curve == Curve::Stepped => format!("{value:.0}"),
        _ => format!("{value:.2}"),
    };
    if !unit.is_empty() {
        text.push('\u{2009}');
        text.push_str(unit);
    }
    text.replace('-', "\u{2212}")
}
