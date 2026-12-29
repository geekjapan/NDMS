// SPDX-License-Identifier: AGPL-3.0-only
// The sound list follows DeviceChainView.Instruments.cs:141-182 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{
    PreparedFactoryMosaicPreset,
    preset::{FactoryPreset, PresetState, PresetTarget, browser_factory_catalog},
};

use super::*;
use crate::devices_editor::window::controls::{self, Choice};

/// What the browser lists under Packs.
#[derive(Default)]
pub(super) struct Packs {
    pub(super) presets: Vec<Arc<PackPreset>>,
    pub(super) shown: bool,
    /// Whether the frame that hands over the presets was asked for.
    pub(super) asked: bool,
}

/// A sound that the card can load in place of its program.
#[derive(Clone)]
pub(super) enum Sound {
    Factory(&'static FactoryPreset),
    Pack(Arc<PackPreset>),
}

impl Sound {
    fn all(packs: &Packs) -> impl Iterator<Item = Self> {
        // The factory Init keeps the program. The list has its own Init, which clears it.
        browser_factory_catalog()
            .filter(|preset| {
                preset.kind == DeviceKind::Instrument
                    && preset.builtin_kind == KIND
                    && preset.name() != "Init"
            })
            .map(Self::Factory)
            .chain(packs.presets.iter().cloned().map(Self::Pack))
    }

    pub(super) fn label(&self) -> String {
        match self {
            Self::Factory(preset) => preset.name().into(),
            Self::Pack(preset) => preset.label(),
        }
    }

    pub(super) fn prepare(
        &self,
        cancelled: impl Fn() -> bool,
    ) -> Result<PreparedFactoryMosaicPreset, String> {
        let row = match self {
            Self::Factory(row) => row,
            Self::Pack(preset) => return preset.prepare(&cancelled),
        };
        let preset = ndms_session::factory_mosaic_presets()
            .iter()
            .find(|preset| preset.name == row.name())
            .ok_or("This Mosaic sound is unavailable.")?;
        PreparedFactoryMosaicPreset::prepare(preset, cancelled).map_err(|error| error.to_string())
    }

    /// Every setting but the card size, for the program that was just loaded.
    pub(super) fn settings(&self, target: Target) -> Option<Command> {
        let (patch, tag) = match self {
            Self::Factory(preset) => (
                preset.patch(true)?,
                (preset.id.clone(), preset.name().to_owned()),
            ),
            Self::Pack(preset) => (preset.patch.clone(), (String::new(), preset.name.clone())),
        };
        Some(match target {
            Target::Track { track, .. } => Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch,
                tag: Some(tag),
            },
            Target::Rack {
                rack,
                outer_chain,
                chain,
            } => rack_command(
                rack,
                outer_chain,
                RackEdit::SetDeviceParameters {
                    chain,
                    kind: DeviceKind::Instrument,
                    slot: 0,
                    values: patch.rack_parameters()?,
                },
            ),
        })
    }
}

impl Editor {
    /// The sounds of the card at `target`, with the program that it holds now checked.
    pub(in crate::devices_editor) fn sounds(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        target: Target,
        (language, compact): (Language, bool),
        commands: &mut Vec<Command>,
    ) {
        self.packs.shown = true;
        if !std::mem::replace(&mut self.packs.asked, true) {
            ui.ctx().request_repaint();
        }
        let key = (session.stamp(), target);
        let Ok(layout) = self.layout(session, key) else {
            return;
        };
        let tag = match target {
            Target::Track { track, .. } => {
                ndms_session::preset::state(session, track, DeviceKind::Instrument, 0)
            }
            Target::Rack { .. } => PresetState::default(),
        };
        // The program names the sound. A tag names it when the program has no name.
        let held = match layout.name.as_str() {
            "" => tag.name.as_str(),
            name => name,
        };
        let sounds: Vec<_> = Sound::all(&self.packs).collect();
        let labels: Vec<_> = sounds.iter().map(Sound::label).collect();
        let mut names: Vec<_> = labels.iter().map(String::as_str).collect();
        // A pack preset keeps its own name, without the one of the pack.
        let mut selected = names.iter().position(|name| {
            *name == held || !held.is_empty() && name.ends_with(&format!(" / {held}"))
        });
        // A program that is no preset (an SFZ, dropped files) still names itself in the list.
        let own = selected.is_none() && !layout.name.is_empty();
        if own {
            names.insert(0, held);
            selected = Some(0);
        }
        let mut caption = match selected {
            Some(index) => names[index],
            None if held.is_empty() => "Init",
            None => held,
        }
        .to_owned();
        if tag.modified && !held.is_empty() {
            caption.push_str(" *");
        }
        match controls::picker(ui, language, &names, selected, true, compact, &caption) {
            Some(Choice::Init) => commands.push(target.command(MosaicEdit::ResetCard)),
            Some(Choice::Preset(0)) if own => {}
            Some(Choice::Preset(index)) => {
                let sound = sounds[index - usize::from(own)].clone();
                self.import = Some(import::Import::sound(ui.ctx(), key, sound));
                ui.ctx().request_repaint();
            }
            None => {}
        }
    }
}
