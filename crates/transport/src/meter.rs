// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MeterMap.h and MeterGrid.cs at Nota ea4778c2.

use serde_json::Value;

use crate::TimeError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeterMarker {
    pub bar: u32,
    pub numerator: u32,
    pub denominator: u32,
    /// Zero uses one pulse per denominator note, with a strong downbeat.
    pub click_count: u8,
    /// Packed in two-bit values per subdivision: 0 muted, 1 normal, 2 strong.
    pub click_accents: u64,
    /// Zero uses the denominator subdivisions for the grid.
    pub grid_count: u8,
    pub grid_accents: u32,
}

impl MeterMarker {
    pub fn new(bar: u32, numerator: u32, denominator: u32) -> Self {
        Self {
            bar,
            numerator,
            denominator,
            click_count: 0,
            click_accents: 0,
            grid_count: 0,
            grid_accents: 0,
        }
    }

    /// The project's base signature. Nota applies it only when both numbers are
    /// positive and otherwise keeps 4/4 (ProjectService.cs 855-856).
    pub fn base(manifest: &Value) -> Self {
        let transport = &manifest["transport"];
        let read = |key: &str| match &transport[key] {
            Value::Null => Some(4),
            value => value
                .as_u64()
                .and_then(|value| i32::try_from(value).ok())
                .filter(|value| *value > 0)
                .map(|value| value as u32),
        };
        let (numerator, denominator) = read("timeSigNumerator")
            .zip(read("timeSigDenominator"))
            .unwrap_or((4, 4));
        Self::new(0, numerator, denominator)
    }

    pub fn beats_per_bar(self) -> f64 {
        4.0 * f64::from(self.numerator) / f64::from(self.denominator)
    }

    pub fn pulses_per_bar(self) -> u32 {
        if self.click_count == 0 {
            self.numerator
        } else {
            u32::from(self.click_count)
        }
    }

    pub fn click_accent(self, pulse: u64) -> ClickAccent {
        let subdivision = pulse % u64::from(self.pulses_per_bar().max(1));
        match self.click_count {
            0 if subdivision == 0 => ClickAccent::Strong,
            0 => ClickAccent::Normal,
            _ => match self
                .click_accents
                .checked_shr(2 * subdivision as u32)
                .unwrap_or(0)
                & 3
            {
                1 => ClickAccent::Normal,
                2 => ClickAccent::Strong,
                _ => ClickAccent::Muted,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickAccent {
    Muted,
    Normal,
    Strong,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterRegion {
    pub marker: MeterMarker,
    pub start_beat: f64,
    start_pulse: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridLine {
    pub beat: f64,
    pub downbeat: bool,
    pub accent: bool,
}

#[derive(Clone, Debug)]
pub struct MeterMap {
    regions: Vec<MeterRegion>,
    has_markers: bool,
}

impl Default for MeterMap {
    fn default() -> Self {
        Self::from_manifest(&Value::Null).expect("4/4 is a valid meter")
    }
}

impl MeterMap {
    pub fn new(markers: &[MeterMarker]) -> Result<Self, TimeError> {
        if markers.first().map(|marker| marker.bar) != Some(0) {
            return Err(TimeError::Meter);
        }
        let mut regions: Vec<MeterRegion> = Vec::with_capacity(markers.len());
        let (mut start_beat, mut start_pulse) = (0.0, 0);
        for &marker in markers {
            if marker.numerator == 0
                || marker.numerator > i32::MAX as u32
                || marker.denominator == 0
                || marker.denominator > i32::MAX as u32
                || marker.bar > i32::MAX as u32
                || marker.click_count > 32
                || marker.grid_count > 32
                || marker
                    .grid_accents
                    .checked_shr(u32::from(marker.grid_count))
                    .unwrap_or(0)
                    != 0
                || (0..marker.click_count)
                    .any(|index| (marker.click_accents >> (index * 2)) & 3 == 3)
            {
                return Err(TimeError::Meter);
            }
            if let Some(previous) = regions.last() {
                let bars = marker
                    .bar
                    .checked_sub(previous.marker.bar)
                    .filter(|&bars| bars > 0)
                    .ok_or(TimeError::Meter)?;
                start_beat += f64::from(bars) * previous.marker.beats_per_bar();
                if start_beat <= previous.start_beat {
                    return Err(TimeError::Meter);
                }
                start_pulse += u64::from(bars) * u64::from(previous.marker.pulses_per_bar());
            }
            regions.push(MeterRegion {
                marker,
                start_beat,
                start_pulse,
            });
        }
        Ok(Self {
            regions,
            has_markers: true,
        })
    }

    /// The map a loaded project plays with: its stored markers, or the base signature
    /// when it has none or Nota could not load them (ProjectService.cs 855-860).
    pub fn from_manifest(manifest: &Value) -> Result<Self, TimeError> {
        if let Ok(Some(map)) = Self::stored(manifest) {
            return Ok(map);
        }
        Ok(Self {
            has_markers: false,
            ..Self::new(&[MeterMarker::base(manifest)])?
        })
    }

    /// Nota's load warning for a marker list that [`Self::from_manifest`] skips.
    pub fn load_warning(manifest: &Value) -> Option<String> {
        Self::stored(manifest)
            .is_err()
            .then(|| "The project's time-signature markers could not be loaded.".into())
    }

    /// The markers saved in the project, or an error when the list is unreadable.
    pub fn stored(manifest: &Value) -> Result<Option<Self>, TimeError> {
        let markers = &manifest["transport"]["meterMarkers"];
        if markers.is_null() {
            return Ok(None);
        }
        let markers = markers.as_array().ok_or(TimeError::Meter)?;
        if markers.is_empty() {
            return Ok(None);
        }
        let markers = markers
            .iter()
            .map(|marker| {
                Ok(MeterMarker {
                    bar: read_unsigned(&marker["bar"], 0)?,
                    numerator: read_unsigned(&marker["numerator"], 0)?,
                    denominator: read_unsigned(&marker["denominator"], 0)?,
                    click_count: read_unsigned(&marker["clickCount"], 0)?,
                    click_accents: read_unsigned(&marker["clickAccents"], 0)?,
                    grid_count: read_unsigned(&marker["gridCount"], 0)?,
                    grid_accents: read_unsigned(&marker["gridAccents"], 0)?,
                })
            })
            .collect::<Result<Vec<_>, TimeError>>()?;
        Self::new(&markers).map(Some)
    }

    /// The bars that screens, export ranges and Session lengths count. Markers keep their
    /// own bars. Without them Nota counts the base numerator in quarter beats, whatever
    /// the denominator (Nota.App/Meter.cs), while the click and synced devices keep the
    /// written 4n/d bar of this map (Transport.h 146-158).
    pub fn screen_bars(&self) -> Self {
        if self.has_markers {
            return self.clone();
        }
        let numerator = self.regions[0].marker.numerator;
        Self {
            has_markers: false,
            ..Self::new(&[MeterMarker::new(0, numerator, 4)]).expect("validated numerator")
        }
    }

    /// False when the only region is the base signature.
    pub fn has_markers(&self) -> bool {
        self.has_markers
    }

    pub fn regions(&self) -> &[MeterRegion] {
        &self.regions
    }

    pub fn at_beat(&self, beat: f64) -> MeterRegion {
        let index = self
            .regions
            .partition_point(|region| region.start_beat <= beat)
            .saturating_sub(1);
        self.regions[index]
    }

    pub fn at_bar(&self, bar: u32) -> MeterRegion {
        let end = self
            .regions
            .partition_point(|region| region.marker.bar <= bar);
        self.regions[end - 1]
    }

    pub fn beat_at_bar(&self, bar: u32) -> f64 {
        let region = self.at_bar(bar);
        region.start_beat + f64::from(bar - region.marker.bar) * region.marker.beats_per_bar()
    }

    pub fn bar_at_beat(&self, beat: f64) -> u32 {
        let region = self.at_beat(beat);
        let local = (beat - region.start_beat) / region.marker.beats_per_bar();
        region.marker.bar.saturating_add(local.floor() as u32)
    }

    pub fn snap_beat_to_bar(&self, beat: f64) -> f64 {
        let region = self.at_beat(beat);
        let width = region.marker.beats_per_bar();
        region.start_beat + ((beat - region.start_beat).max(0.0) / width).round() * width
    }

    /// The grid of one bar, excluding the next bar's downbeat.
    pub fn grid_lines(&self, bar: u32) -> impl Iterator<Item = GridLine> {
        let marker = self.at_bar(bar).marker;
        let count = if marker.grid_count == 0 {
            marker.numerator
        } else {
            u32::from(marker.grid_count)
        };
        let width = marker.beats_per_bar();
        let start = self.beat_at_bar(bar);
        (0..count).map(move |slot| GridLine {
            beat: start + f64::from(slot) * width / f64::from(count),
            downbeat: slot == 0,
            accent: marker.grid_accents.checked_shr(slot).unwrap_or(0) & 1 == 1,
        })
    }

    pub(crate) fn clicks_from(&self, beat: f64) -> impl Iterator<Item = (f64, ClickAccent)> + '_ {
        let region = self.at_beat(beat);
        let local = (beat - region.start_beat).max(0.0) * f64::from(region.marker.pulses_per_bar())
            / region.marker.beats_per_bar();
        let first_pulse = region.start_pulse + local.floor() as u64;
        (first_pulse..).map(move |pulse| {
            let index = self
                .regions
                .partition_point(|region| region.start_pulse <= pulse);
            let region = self.regions[index - 1];
            let local = pulse - region.start_pulse;
            (
                region.start_beat
                    + local as f64 * region.marker.beats_per_bar()
                        / f64::from(region.marker.pulses_per_bar()),
                region.marker.click_accent(local),
            )
        })
    }
}

fn read_unsigned<T: TryFrom<u64>>(value: &Value, default: u64) -> Result<T, TimeError> {
    let integer = if value.is_null() {
        default
    } else {
        value.as_u64().ok_or(TimeError::Meter)?
    };
    T::try_from(integer).map_err(|_| TimeError::Meter)
}
