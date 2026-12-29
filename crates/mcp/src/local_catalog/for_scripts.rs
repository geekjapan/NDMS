// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ApprovedSample, ApprovedSampleCatalog, LocalCatalogs, SampleKind, Timbre};

/// A handle to one live library publication. It cannot publish or resolve sample files.
#[derive(Clone)]
pub struct SamplePublication {
    owner: Weak<Mutex<LocalCatalogs>>,
    catalog: Weak<ApprovedSampleCatalog>,
}

impl SamplePublication {
    pub(crate) fn capture(owner: &Arc<Mutex<LocalCatalogs>>) -> Option<Self> {
        let state = owner.lock().expect("MCP catalog lock");
        let catalog = state.samples.as_ref()?;
        if catalog.folders.is_some() {
            return None;
        }
        Some(Self {
            owner: Arc::downgrade(owner),
            catalog: Arc::downgrade(catalog),
        })
    }

    pub fn is_current(&self) -> bool {
        self.catalog().is_some()
    }

    /// Return the exact collection approved for sample-loading requests in this project.
    pub fn multisample_references(&self, stamp: ndms_session::Stamp) -> Option<(u64, Vec<String>)> {
        let owner = self.owner.upgrade()?;
        let state = owner.lock().expect("MCP catalog lock");
        let current = state.samples.as_ref()?;
        let host = &state.host;
        if !std::ptr::eq(self.catalog.as_ptr(), Arc::as_ptr(current))
            || host.sample_generation != Some(stamp.generation)
            || host.sample_loads.is_empty()
        {
            return None;
        }
        Some((
            host.sample_loads_revision,
            host.sample_loads.keys().cloned().collect(),
        ))
    }

    pub fn catalog(&self) -> Option<Arc<ApprovedSampleCatalog>> {
        let owner = self.owner.upgrade()?;
        let state = owner.lock().expect("MCP catalog lock");
        let current = state.samples.as_ref()?;
        std::ptr::eq(self.catalog.as_ptr(), Arc::as_ptr(current)).then(|| Arc::clone(current))
    }
}

impl ApprovedSampleCatalog {
    /// A private worker payload containing metadata and timbre profiles, without paths or audio.
    pub fn encode_script_snapshot(&self) -> Result<String, serde_json::Error> {
        let rows = self.samples.values().collect::<Vec<_>>();
        serde_json::to_string(&(rows, self.still_analysing))
    }

    pub fn decode_script_snapshot(snapshot: &str) -> Result<Self, &'static str> {
        let (rows, pending): (Vec<ApprovedSample>, usize) =
            serde_json::from_str(snapshot).map_err(|_| "Invalid sample catalog snapshot")?;
        Self::new(rows, pending).map_err(|_| "Invalid sample catalog snapshot")
    }

    pub fn query_script_snapshot(&self, name: &str, mut args: Value) -> Result<Value, String> {
        if name != "find_similar_samples" {
            return self.query_metadata(name, args);
        }
        crate::tools::catalog(&crate::Toolsets::default())
            .find(|tool| tool.name == name)
            .ok_or("Unknown sample metadata operation")?
            .bind(&mut args)?;
        self.similar(&args)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "SampleKind")]
pub(super) enum Kind {
    Unknown,
    Loop,
    OneShot,
}

pub(super) mod timbre {
    use super::*;
    use serde::de::Error;

    pub fn serialize<S: serde::Serializer>(
        timbre: &Option<Timbre>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        timbre.as_ref().map(Timbre::values).serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timbre>, D::Error> {
        Option::deserialize(deserializer)?
            .map(Timbre::from_values)
            .transpose()
            .map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_sample_publication_expires_on_replacement_withdrawal_and_owner_drop() {
        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let publish = || Arc::new(ApprovedSampleCatalog::new(Vec::new(), 0).unwrap());
        assert!(SamplePublication::capture(&owner).is_none());
        owner.lock().unwrap().samples = Some(publish());
        let first = SamplePublication::capture(&owner).unwrap();
        let held = first.catalog().unwrap();
        owner.lock().unwrap().samples = Some(publish());
        assert!(first.catalog().is_none());
        assert!(!first.is_current());
        assert!(!Arc::ptr_eq(
            &held,
            &owner.lock().unwrap().samples.clone().unwrap()
        ));
        let second = SamplePublication::capture(&owner).unwrap();
        owner.lock().unwrap().samples = None;
        assert!(!second.is_current());
        owner.lock().unwrap().samples = Some(publish());
        let third = SamplePublication::capture(&owner).unwrap();
        drop(owner);
        assert!(!third.is_current());
    }
}
