// SPDX-License-Identifier: AGPL-3.0-only

//! Audio Units that macOS lists, read without loading their code.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{PluginDescriptor, PluginId};

/// Where the code of a listed Audio Unit comes from. It decides how the user approves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitSource {
    /// macOS supplies it from its sealed system volume.
    System,
    /// An AUv3 app extension. macOS checks its signature and runs it in a process of its own.
    Extension,
    /// A `.component` bundle. The user approves this file, like any other plug-in file.
    Bundle(PathBuf),
    /// No file was found, so nobody can check what would run.
    Unknown,
}

/// One entry of the macOS list of Audio Units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredUnit {
    pub descriptor: PluginDescriptor,
    pub source: UnitSource,
}

impl RegisteredUnit {
    /// True when the user can approve the listed entry itself. A bundle needs its file approved.
    pub fn can_approve(&self) -> bool {
        self.descriptor.id.binary_format() == Some(crate::BinaryFormat::Au)
            && matches!(self.source, UnitSource::System | UnitSource::Extension)
    }

    pub fn key(&self) -> UnitKey {
        UnitKey {
            id: self.descriptor.id,
            version: self.descriptor.version,
            extension: self.source == UnitSource::Extension,
        }
    }
}

/// The exact list entry that an approval covers. An update changes its version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitKey {
    pub id: PluginId,
    pub version: u32,
    pub extension: bool,
}
