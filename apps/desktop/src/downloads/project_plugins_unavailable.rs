// SPDX-License-Identifier: AGPL-3.0-only

use super::{Context, Downloads, Store, Ui};
use crate::settings::loc;
use crate::{Desktop, devices_editor::DeviceEditor};
use ndms_session::{ProjectSession, Stamp};

pub(super) enum Ready {}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) ready: Option<Ready>,
}

impl Desktop {
    pub(crate) fn show_downloads(&mut self, ctx: &Context) -> bool {
        self.downloads.show(
            ctx,
            &mut self.downloads_visible,
            self.settings.preview().ui_language(),
            None,
        )
    }
}

impl Downloads {
    pub(super) fn check_project_review(&mut self, _: Option<Stamp>, _: bool) {}

    pub(super) fn show_project_plugins(
        &mut self,
        ui: &mut Ui,
        _: &Context,
        _: Store,
        _: &ProjectSession,
        _: &DeviceEditor,
    ) {
        ui.label(loc("VST3 scanning is unavailable on this platform."));
    }
}
