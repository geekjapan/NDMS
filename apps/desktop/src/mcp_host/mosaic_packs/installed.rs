// SPDX-License-Identifier: AGPL-3.0-only

//! The instruments of the installed sample packs, for the browser. They are made in memory:
//! nothing here writes a file or changes what an MCP client can see.

use std::io;
use std::path::Path;
use std::sync::Arc;

use ndms_session::preset::PresetPatch;
use ndms_session::{DeviceKind, PreparedFactoryMosaicPreset};

use super::directory::Directory;
use super::library::{self, Entry};

pub(crate) struct Instrument {
    entry: Entry,
    samples: Arc<Path>,
}

pub(crate) fn list(samples: &Path, cancelled: impl Fn() -> bool) -> io::Result<Vec<Instrument>> {
    let entries = library::instruments(&Directory::open(samples)?, cancelled)?;
    let samples: Arc<Path> = samples.into();
    Ok(entries
        .into_iter()
        .map(|entry| Instrument {
            entry,
            samples: samples.clone(),
        })
        .collect())
}

impl Instrument {
    pub(crate) fn name(&self) -> &str {
        &self.entry.row.name
    }

    pub(crate) fn pack(&self) -> &str {
        &self.entry.row.folder
    }

    pub(crate) fn sfz(&self) -> bool {
        self.entry.row.kind == ndms_mcp::MosaicPresetKind::Sfz
    }

    pub(crate) fn controls(&self) -> Option<PresetPatch> {
        let named = self.entry.preset.plan().ok()?.overrides();
        let named = named.into_iter().map(|(id, value)| (id.into(), value));
        PresetPatch::factory(DeviceKind::Instrument, 17, &named.collect(), true)
    }

    pub(crate) fn prepare(
        &self,
        cancelled: impl Fn() -> bool,
    ) -> Result<PreparedFactoryMosaicPreset, String> {
        let plan = self.entry.preset.plan()?;
        let audio = Directory::open(&self.samples)
            .and_then(|samples| library::prepare_audio(Some(&samples), &plan, cancelled))
            .map_err(|error| format!("Could not read the samples of this pack: {error}"))?;
        // A sample that is gone or damaged leaves its zones out, as in the MCP path.
        let (plan, audio) = plan.with_readable(audio);
        let overrides = plan.overrides();
        let program = plan.program.ok_or("This pack preset has no samples.")?;
        PreparedFactoryMosaicPreset::from_import(program, audio, overrides)
            .map_err(|error| error.to_string())
    }
}
