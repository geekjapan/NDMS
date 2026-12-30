// SPDX-License-Identifier: AGPL-3.0-only
//! Devices that play only the readable part of their saved state.

use ndms_mixer::NodeId;
use ndms_project::ProjectDocument;
use ndms_racks::DamagedKind;
use serde_json::Value;

use crate::TrackSource;
use crate::effects::Effects;
use crate::rack::TrackInstrument;

#[derive(Clone, Copy)]
enum Loss {
    Unreadable,
    /// The song names a state file that its folder does not have.
    MissingFile,
}

/// One sentence per device, with the names that the owner knows it by.
pub(crate) fn notices(
    doc: &ProjectDocument,
    tracks: &[TrackSource],
    effects: &Effects,
) -> Vec<String> {
    let mut notices = Vec::new();
    let manifest = doc.manifest();
    for (index, track) in tracks.iter().enumerate() {
        let row = &manifest["tracks"][index];
        let owner = track_label(row, index);
        if let TrackSource::Instrument(source) = track {
            match &source.instrument {
                TrackInstrument::Leaf(instrument) if instrument.state_was_damaged() => {
                    let kind = row["instrument"]["kind"].as_i64().unwrap_or_default();
                    let device = DamagedKind::Instrument(i32::try_from(kind).unwrap_or(-1));
                    let loss = if lacks_file(doc, &row["instrument"]) {
                        Loss::MissingFile
                    } else {
                        Loss::Unreadable
                    };
                    notices.push(notice(&owner, device, loss));
                }
                TrackInstrument::Rack(rack, _) => {
                    notices.extend(rack.damaged_devices().iter().map(|found| {
                        let place = format!("{owner}, {}", found.chain);
                        notice(&place, found.device, Loss::Unreadable)
                    }));
                }
                _ => {}
            }
        }
        strip(
            doc,
            effects,
            NodeId::Track(index),
            &owner,
            row,
            &mut notices,
        );
    }
    let master = &manifest["master"];
    strip(doc, effects, NodeId::Master, "Master", master, &mut notices);
    notices
}

fn strip(
    doc: &ProjectDocument,
    effects: &Effects,
    node: NodeId,
    owner: &str,
    row: &Value,
    notices: &mut Vec<String>,
) {
    for device in row["devices"].as_array().into_iter().flatten() {
        let kind = device["builtinKind"].as_u64();
        if let Some(kind) = kind.and_then(|kind| u32::try_from(kind).ok())
            && ndms_effects::builtin_reads_state(kind)
            && device["bypassed"].as_bool() != Some(true)
            && lacks_file(doc, device)
        {
            let device = DamagedKind::Effect(kind);
            notices.push(notice(owner, device, Loss::MissingFile));
        }
    }
    effects.damaged_devices(node, &mut |chain, device| {
        let place = chain.map_or_else(|| owner.to_owned(), |chain| format!("{owner}, {chain}"));
        notices.push(notice(&place, device, Loss::Unreadable));
    });
}

fn lacks_file(doc: &ProjectDocument, device: &Value) -> bool {
    device["state"]
        .as_str()
        .is_some_and(|reference| !reference.is_empty() && doc.lacks_state_file(reference))
}

/// The same labels as the project's own load warnings.
fn track_label(track: &Value, index: usize) -> String {
    match track["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
    {
        Some(name) => format!("Track {} {name:?}", index + 1),
        None => format!("Track {}", index + 1),
    }
}

fn notice(place: &str, device: DamagedKind, loss: Loss) -> String {
    let slug = match device {
        DamagedKind::Instrument(kind) => ndms_instruments::REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == kind)
            .map(|registration| registration.slug),
        DamagedKind::Effect(kind) => ndms_effects::builtin_id(kind),
    };
    let name = title(slug.unwrap_or("device"));
    let kept = "The song keeps the original data until you edit this device.";
    match (loss, device) {
        (Loss::Unreadable, DamagedKind::Instrument(_)) => format!(
            "{place}: some saved settings of {name} cannot be read and play at their defaults. \
             {kept}"
        ),
        (Loss::Unreadable, DamagedKind::Effect(_)) => format!(
            "{place}: part of the recorded sound in {name} cannot be read and is missing. {kept}"
        ),
        (Loss::MissingFile, DamagedKind::Instrument(_)) => format!(
            "{place}: the saved settings of {name} are not in the project folder. It plays at \
             its defaults."
        ),
        (Loss::MissingFile, DamagedKind::Effect(15 | 20)) => format!(
            "{place}: the recorded sound of {name} is not in the project folder and is missing."
        ),
        (Loss::MissingFile, DamagedKind::Effect(_)) => format!(
            "{place}: the saved settings of {name} are not in the project folder. It plays \
             without them."
        ),
    }
}

fn title(slug: &str) -> String {
    let mut letters = slug.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}
