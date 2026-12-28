// SPDX-License-Identifier: AGPL-3.0-only
// Factory kit tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{
    FactoryKitRecipe, TrackKind,
    rack_layout::{ChainLayout, RackLayout},
};

use crate::{arrangement::Arrangement, project_view::ProjectView, rack::RackChains, wire::Edit};

// Each recipe can render and stage up to sixteen backing samples.
const MAX_STAGED_KIT_PADS: usize = 32;

#[cfg(feature = "worker")]
pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("add_drum_kit_track", &["kitId"]),
    ("add_rhythm_kit_track", &["kitId"]),
    ("load_drum_kit", &["trackId", "kitId"]),
];

pub(crate) enum Destination {
    New { rhythm: bool },
    Existing(u32),
}

pub(crate) struct KitTrack {
    pub recipe: FactoryKitRecipe,
    pub destination: Destination,
}

impl KitTrack {
    pub(crate) fn from_edit(edit: &Edit) -> Option<Result<Self, Destination>> {
        let (id, destination) = match edit {
            Edit::AddDrumKitTrack { kit_id } => (kit_id, Destination::New { rhythm: false }),
            Edit::AddRhythmKitTrack { kit_id } => (kit_id, Destination::New { rhythm: true }),
            Edit::LoadDrumKit { track_id, kit_id } => (kit_id, Destination::Existing(*track_id)),
            _ => return None,
        };
        Some(match FactoryKitRecipe::find(id) {
            Some(recipe) => Ok(Self {
                recipe,
                destination,
            }),
            None => Err(destination),
        })
    }

    pub(crate) fn stage(
        &self,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        track: u32,
        staged_pads: &mut usize,
    ) -> Result<usize, &'static str> {
        let rendered_pads = self.recipe.pad_count();
        *staged_pads += rendered_pads;
        if *staged_pads > MAX_STAGED_KIT_PADS {
            return Err("factory kit sample preparation exceeds its limit");
        }

        let rhythm = match self.destination {
            Destination::New { rhythm } => {
                let kind = if rhythm { 12 } else { 4 };
                project.add_track(track, TrackKind::Instrument, self.recipe.name(), Some(kind));
                arrangement.add_track(track, TrackKind::Instrument);
                rhythm
            }
            Destination::Existing(_) => existing_rhythm(project, track)?,
        };
        if rhythm {
            let controls = if let Some(pattern) = project.rhythms.get_mut(&track) {
                pattern.replace_kit(self.recipe)?
            } else {
                self.recipe
                    .rhythm_controls(None)
                    .map_err(|_| "invalid factory Rhythm")?
                    .parameters()
                    .iter()
                    .copied()
                    .map(f64::from)
                    .collect()
            };
            if let Some(device) = project
                .tracks
                .iter_mut()
                .find(|row| row.id == track)
                .and_then(|row| row.parameter_instrument.as_mut())
                .filter(|device| device.parameters.is_some())
            {
                device.parameters = Some(controls);
            }
            Ok(self.recipe.rhythm_voice_count())
        } else {
            let rack = self
                .recipe
                .drum_rack_state()
                .map_err(|_| "invalid factory Drum Rack")?;
            let mut chain_budget = crate::rack::MAX_PROJECT_CHAIN_ROWS;
            let mut macro_budget = crate::instrument_macros::MAX_MACRO_SNAPSHOT_BYTES;
            let chains = RackChains::capture(&rack, &mut chain_budget, &mut macro_budget)
                .ok_or("factory Drum Rack exceeds its layout limit")?;
            match self.destination {
                Destination::New { .. } => {
                    project.rack_layouts.insert(track, RackLayout::from(&rack));
                }
                Destination::Existing(_) => {
                    let layout = project.rack_layouts.get_mut(&track).ok_or(
                        "Drum Rack layout is unavailable within the script snapshot limit",
                    )?;
                    layout.chains = rack.chains.iter().map(ChainLayout::from).collect();
                }
            }
            project.rack_chains.insert(track, chains);
            Ok(rendered_pads)
        }
    }
}

fn existing_rhythm(project: &ProjectView, track: u32) -> Result<bool, &'static str> {
    let target = project
        .tracks
        .iter()
        .find(|target| target.id == track)
        .ok_or("unknown trackId")?;
    match target.instrument_kind {
        4 if project.racks.get(&track) == Some(&crate::rack::RackKind::Drum) => Ok(false),
        12 if project.rhythms.contains_key(&track) => Ok(true),
        _ => Err("factory kits require an accessible native Drum Rack or Rhythm"),
    }
}

#[cfg(feature = "worker")]
pub(crate) fn unknown_kit_reply(
    project: &ProjectView,
    track: u32,
) -> Result<serde_json::Value, &'static str> {
    existing_rhythm(project, track)?;
    Ok(serde_json::json!({"trackId":-1,"pads":0,"warning":"Unknown drum kit."}))
}
