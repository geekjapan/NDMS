// SPDX-License-Identifier: AGPL-3.0-only
//! Devices that play only the readable part of their saved state.

use ndms_racks::DamagedKind;
use serde_json::Value;

use crate::TrackSource;
use crate::effects::Effects;
use crate::rack::TrackInstrument;

/// One sentence per device, with the names that the owner knows it by.
pub(crate) fn notices(manifest: &Value, tracks: &[TrackSource], effects: &Effects) -> Vec<String> {
    let mut notices = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let owner = track_label(&manifest["tracks"][index], index);
        if let TrackSource::Instrument(source) = track {
            match &source.instrument {
                TrackInstrument::Leaf(instrument) if instrument.state_was_damaged() => {
                    let kind = manifest["tracks"][index]["instrument"]["kind"]
                        .as_i64()
                        .and_then(|kind| i32::try_from(kind).ok())
                        .unwrap_or_default();
                    notices.push(notice(&owner, DamagedKind::Instrument(kind)));
                }
                TrackInstrument::Rack(rack, _) => {
                    notices.extend(in_rack(&owner, rack.damaged_devices()));
                }
                _ => {}
            }
        }
        effects.damaged_devices(ndms_mixer::NodeId::Track(index), &mut |chain, device| {
            notices.push(notice(&place(&owner, chain), device));
        });
    }
    effects.damaged_devices(ndms_mixer::NodeId::Master, &mut |chain, device| {
        notices.push(notice(&place("Master", chain), device));
    });
    notices
}

fn in_rack<'a>(
    owner: &'a str,
    devices: &'a [ndms_racks::DamagedDevice],
) -> impl Iterator<Item = String> + 'a {
    devices
        .iter()
        .map(move |found| notice(&place(owner, Some(&found.chain)), found.device))
}

/// The same labels as the project's own load warnings.
fn track_label(track: &Value, index: usize) -> String {
    match track["name"].as_str().filter(|name| !name.trim().is_empty()) {
        Some(name) => format!("Track {} {name:?}", index + 1),
        None => format!("Track {}", index + 1),
    }
}

fn place(owner: &str, chain: Option<&str>) -> String {
    chain.map_or_else(|| owner.to_owned(), |chain| format!("{owner}, {chain}"))
}

fn notice(place: &str, device: DamagedKind) -> String {
    let kept = "The song keeps the original data until you edit this device.";
    match device {
        DamagedKind::Instrument(kind) => {
            let slug = ndms_instruments::REGISTRATIONS
                .iter()
                .find(|registration| registration.kind == kind)
                .map_or("instrument", |registration| registration.slug);
            let name = title(slug);
            format!(
                "{place}: some saved settings of {name} cannot be read and play at their \
                 defaults. {kept}"
            )
        }
        DamagedKind::Effect(kind) => {
            let name = title(ndms_effects::builtin_id(kind).unwrap_or("effect"));
            format!(
                "{place}: part of the recorded sound in {name} cannot be read and is missing. \
                 {kept}"
            )
        }
    }
}

fn title(slug: &str) -> String {
    let mut letters = slug.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}
