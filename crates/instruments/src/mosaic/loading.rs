// SPDX-License-Identifier: AGPL-3.0-only
// Progress follows MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ndms_project::{ProjectDocument, RackGrainAddress};
use serde_json::Value;

use crate::{Instrument, InstrumentError, StateSource};

/// The position in the document snapshot being prepared.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MosaicAddress {
    Track(usize),
    Rack {
        track: usize,
        drum: Option<usize>,
        chain: usize,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MosaicProgress {
    pub files_total: usize,
    pub files_done: usize,
    pub disk_total: u64,
    pub disk_done: u64,
    pub pcm_bytes: u64,
}

impl MosaicProgress {
    pub fn fraction(self) -> f64 {
        if self.disk_total > 0 {
            self.disk_done as f64 / self.disk_total as f64
        } else {
            self.files_done as f64 / self.files_total.max(1) as f64
        }
        .clamp(0.0, 1.0)
    }

    pub fn estimated_pcm_bytes(self) -> u64 {
        let fraction = self.fraction();
        if fraction > 0.02 {
            (self.pcm_bytes as f64 / fraction) as u64
        } else {
            self.pcm_bytes
        }
    }
}

/// One cancellable graph build. Progress is reported only during preparation.
#[derive(Clone)]
pub struct MosaicLoader {
    cancel: Arc<AtomicBool>,
    pub(super) report: Arc<dyn Fn(MosaicAddress, MosaicProgress) + Send + Sync>,
}

impl MosaicLoader {
    pub fn new(
        cancel: Arc<AtomicBool>,
        report: impl Fn(MosaicAddress, MosaicProgress) + Send + Sync + 'static,
    ) -> Self {
        Self {
            cancel,
            report: Arc::new(report),
        }
    }

    pub(super) fn check(&self) -> Result<(), InstrumentError> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        Ok(())
    }

    pub fn prepare_track(
        &self,
        doc: &ProjectDocument,
        track: &Value,
        index: usize,
        rate: f64,
    ) -> Result<Instrument, InstrumentError> {
        self.check()?;
        Instrument::prepare_device(
            doc,
            &track["instrument"],
            StateSource::Bundle,
            rate,
            Some((self, MosaicAddress::Track(index))),
        )
    }

    pub fn prepare_chain(
        &self,
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        address: RackGrainAddress,
        rate: f64,
    ) -> Result<Instrument, InstrumentError> {
        self.check()?;
        let target = MosaicAddress::Rack {
            track: address.track,
            drum: address.drum,
            chain: address.chain,
        };
        Instrument::prepare_device(
            doc,
            instrument,
            StateSource::Inline(state),
            rate,
            Some((self, target)),
        )
    }
}
