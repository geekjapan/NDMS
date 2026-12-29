// SPDX-License-Identifier: AGPL-3.0-only

use super::{BrowserState, Tab};

impl BrowserState {
    /// Copy the displayed library without the player's voice, workers or storage handles.
    pub(crate) fn theme_preview(&self) -> Self {
        let mut view = Self {
            tab: self.tab,
            side: self.side,
            in_modular: self.in_modular,
            ..Self::default()
        };
        let settings = &mut view.preferences;
        match self.tab {
            Tab::Files => {
                view.query.clone_from(&self.query);
                view.selected.clone_from(&self.selected);
                view.library.clone_from(&self.library);
                view.index = self.index.theme_preview();
                view.files = self.files.clone();
                view.files.key = None;
                view.files.focus_path = false;
                view.files.focus_list = false;
                settings.tags.clone_from(&self.preferences.tags);
                settings.favorites.clone_from(&self.preferences.favorites);
                settings.favorites_only = self.preferences.favorites_only;
                settings
                    .folder_labels
                    .clone_from(&self.preferences.folder_labels);
                settings.sample_player = self.preferences.sample_player;
            }
            Tab::Presets => {
                settings.presets.clone_from(&self.preferences.presets);
                view.presets = self.presets.theme_preview();
            }
            Tab::Projects => {
                settings
                    .projects_folder
                    .clone_from(&self.preferences.projects_folder);
                settings.projects_sort = self.preferences.projects_sort;
                view.projects = self.projects.theme_preview();
            }
            Tab::Settings => {
                settings.roots.clone_from(&self.preferences.roots);
                settings
                    .folder_labels
                    .clone_from(&self.preferences.folder_labels);
                settings
                    .default_folder
                    .clone_from(&self.preferences.default_folder);
                settings.match_key = self.preferences.match_key;
                settings.warp_loops = self.preferences.warp_loops;
            }
            Tab::Instruments | Tab::AudioEffects | Tab::MidiEffects => {
                view.devices = self.devices.theme_preview();
                settings.devices = self.preferences.devices.clone();
            }
            _ => {}
        }
        view
    }
}
