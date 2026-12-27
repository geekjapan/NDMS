// SPDX-License-Identifier: AGPL-3.0-only
// Factory kit tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{FactoryKitRecipe, ScriptRhythmPattern, TrackKind, rack_layout::RackLayout};

use crate::{arrangement::Arrangement, project_view::ProjectView, rack::RackChains, wire::Edit};

// Each recipe can render and stage up to sixteen backing samples.
const MAX_STAGED_KIT_PADS: usize = 32;

#[cfg(feature = "worker")]
pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("add_drum_kit_track", &["kitId"]),
    ("add_rhythm_kit_track", &["kitId"]),
];

pub(crate) struct KitTrack {
    pub recipe: FactoryKitRecipe,
    pub rhythm: bool,
}

impl KitTrack {
    pub(crate) fn from_edit(edit: &Edit) -> Result<Option<Self>, &'static str> {
        let (id, rhythm) = match edit {
            Edit::AddDrumKitTrack { kit_id } => (kit_id, false),
            Edit::AddRhythmKitTrack { kit_id } => (kit_id, true),
            _ => return Ok(None),
        };
        let recipe = FactoryKitRecipe::find(id).ok_or("unknown factory drum kit")?;
        Ok(Some(Self { recipe, rhythm }))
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

        let kind = if self.rhythm { 12 } else { 4 };
        project.add_track(track, TrackKind::Instrument, self.recipe.name(), Some(kind));
        arrangement.add_track(track, TrackKind::Instrument);
        if self.rhythm {
            let controls = self
                .recipe
                .rhythm_controls()
                .map_err(|_| "invalid factory Rhythm")?;
            if let Some(device) = &mut project
                .tracks
                .last_mut()
                .expect("staged track")
                .parameter_instrument
            {
                device.parameters = Some(
                    controls
                        .parameters()
                        .iter()
                        .copied()
                        .map(f64::from)
                        .collect(),
                );
            }
            if project.rhythms.contains_key(&track) {
                project.rhythms.insert(
                    track,
                    crate::rhythm::RhythmTrack::from(ScriptRhythmPattern::for_new_instrument())
                        .with_controls(Some(controls)),
                );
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
            project.rack_chains.insert(track, chains);
            project.rack_layouts.insert(track, RackLayout::from(&rack));
            Ok(rendered_pads)
        }
    }
}
