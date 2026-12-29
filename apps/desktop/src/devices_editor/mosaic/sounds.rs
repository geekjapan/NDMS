// SPDX-License-Identifier: AGPL-3.0-only
// The sound list follows DeviceChainView.Instruments.cs:141-182 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{
    PreparedFactoryMosaicPreset,
    preset::{FactoryPreset, PresetState, PresetTarget, browser_factory_catalog},
};

use super::*;
use crate::devices_editor::window::controls::{self, Choice};

/// A sound that the card can load in place of its program.
#[derive(Clone, Copy)]
pub(super) struct Sound(&'static FactoryPreset);

impl Sound {
    fn all() -> impl Iterator<Item = Self> {
        // The factory Init keeps the program. The list has its own Init, which clears it.
        browser_factory_catalog()
            .filter(|preset| {
                preset.kind == DeviceKind::Instrument
                    && preset.builtin_kind == KIND
                    && preset.name() != "Init"
            })
            .map(Self)
    }

    pub(super) fn name(self) -> &'static str {
        self.0.name()
    }

    /// Whether a program with this name is this sound.
    fn holds(self, program: &str) -> bool {
        self.name() == program
    }

    pub(super) fn prepare(
        self,
        cancelled: impl Fn() -> bool,
    ) -> Result<PreparedFactoryMosaicPreset, String> {
        let preset = ndms_session::factory_mosaic_presets()
            .iter()
            .find(|preset| preset.name == self.name())
            .ok_or("This Mosaic sound is unavailable.")?;
        PreparedFactoryMosaicPreset::prepare(preset, cancelled).map_err(|error| error.to_string())
    }

    /// Every setting but the card size, for the program that was just loaded.
    pub(super) fn settings(self, target: Target) -> Option<Command> {
        let patch = self.0.patch(true)?;
        Some(match target {
            Target::Track { track, .. } => Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch,
                tag: Some((self.0.id.clone(), self.name().to_owned())),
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
        let sounds: Vec<_> = Sound::all().collect();
        let mut names: Vec<_> = sounds.iter().map(|sound| sound.name()).collect();
        let mut selected = sounds.iter().position(|sound| sound.holds(held));
        // A program that is no preset (an SFZ, dropped files) still names itself in the list.
        let own = selected.is_none() && !layout.name.is_empty();
        if own {
            names.insert(0, held);
            selected = Some(0);
        }
        let caption = match held {
            "" => "Init".to_owned(),
            held if tag.modified => format!("{held} *"),
            held => held.to_owned(),
        };
        match controls::picker(ui, language, &names, selected, true, compact, &caption) {
            Some(Choice::Init) => commands.push(target.command(MosaicEdit::ResetCard)),
            Some(Choice::Preset(0)) if own => {}
            Some(Choice::Preset(index)) => {
                let sound = sounds[index - usize::from(own)];
                self.import = Some(import::Import::sound(ui.ctx(), key, sound));
                ui.ctx().request_repaint();
            }
            None => {}
        }
    }
}
