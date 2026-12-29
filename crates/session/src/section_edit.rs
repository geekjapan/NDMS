// SPDX-License-Identifier: AGPL-3.0-only
// Section remapping adapted from Nota ClipSectionOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod clips;
mod lanes;

pub use clips::Media as SessionMedia;
pub(crate) use clips::{ArrangementClip, AudioPlacement, audio_placement, shape_beats};
pub(crate) use lanes::{
    ClipEnvelope, ControllerMerge, check_automation_overdub_start, overdub_automation,
    slice_controllers, slice_envelope,
};

use serde_json::{Value, json};

use crate::edit::{Candidate, validate_span};
use crate::{Command, ProjectSession, Section, SessionError};

const EPSILON: f64 = 1e-6;
const END: f64 = f64::INFINITY;

#[derive(Clone, Copy)]
struct Region {
    start: f64,
    end: f64,
    shift: f64,
    copied: bool,
}

impl Region {
    const fn new(start: f64, end: f64, shift: f64) -> Self {
        Self {
            start,
            end,
            shift,
            copied: false,
        }
    }

    const fn copy(start: f64, end: f64, shift: f64) -> Self {
        Self {
            copied: true,
            ..Self::new(start, end, shift)
        }
    }

    fn contains(self, beat: f64) -> bool {
        beat >= self.start - EPSILON && beat < self.end - EPSILON
    }
}

struct Remap {
    from: f64,
    to: f64,
    // Destination order. These are shared by clip slicing, automation and takes.
    regions: Vec<Region>,
}

fn ordered(manifest: &Value) -> Result<Vec<(Section, &Value)>, SessionError> {
    let mut sections = array(&manifest["sections"], "sections")?
        .iter()
        .map(|section| {
            let start = number(section, "start", None)?;
            let length = number(section, "length", None)?;
            validate_span(start, length)?;
            let end = start + length;
            if end <= start {
                return Err(SessionError::InvalidEdit(
                    "section end must follow its start",
                ));
            }
            let name = match &section["name"] {
                Value::Null => String::new(),
                Value::String(name) => name.clone(),
                _ => return Err(SessionError::MalformedField("section name")),
            };
            Ok((
                Section {
                    start_beat: start,
                    length_beats: length,
                    automatic: name.trim().is_empty(),
                    name,
                },
                section,
            ))
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    sections.sort_by(|(left, _), (right, _)| left.start_beat.total_cmp(&right.start_beat));
    Ok(sections)
}

impl ProjectSession {
    pub fn arrangement_sections(&self) -> Result<Vec<Section>, SessionError> {
        Ok(ordered(self.document().manifest())?
            .into_iter()
            .map(|(s, _)| s)
            .collect())
    }
}

impl Section {
    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.length_beats
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.end_beat().min(other.end_beat()) - self.start_beat.max(other.start_beat) > EPSILON
    }

    /// Start beats in original index order, using the same regions as the content edit.
    pub fn preview_move(
        sections: &[Self],
        index: usize,
        to_boundary: usize,
    ) -> Result<Vec<f64>, SessionError> {
        let remap = plan(
            sections,
            index,
            &Command::MoveSectionWithContent { index, to_boundary },
        )?;
        Ok(sections
            .iter()
            .map(|s| remap.position(s.start_beat))
            .collect())
    }
}

impl Remap {
    fn position(&self, start: f64) -> f64 {
        self.regions
            .iter()
            .find(|region| !region.copied && region.contains(start))
            .map_or(start, |region| start + region.shift)
    }
}

fn plan(spans: &[Section], index: usize, command: &Command) -> Result<Remap, SessionError> {
    let current = spans
        .get(index)
        .ok_or(SessionError::InvalidEdit("section index is out of range"))?;
    if spans
        .iter()
        .enumerate()
        .any(|(i, other)| i != index && current.overlaps(other))
    {
        return Err(SessionError::InvalidEdit(
            "section overlaps another section",
        ));
    }
    let (a, b) = (current.start_beat, current.end_beat());
    let length = b - a;
    let (from, to, regions) = match *command {
        Command::MoveSectionWithContent { to_boundary, .. } => {
            if to_boundary > spans.len() {
                return Err(SessionError::InvalidEdit(
                    "section insertion boundary is out of range",
                ));
            }
            if to_boundary == index || to_boundary == index + 1 {
                return Err(SessionError::InvalidEdit(
                    "section is already at that boundary",
                ));
            }
            let destination = spans.get(to_boundary).map_or_else(
                || spans.iter().map(Section::end_beat).fold(0., f64::max),
                |span| span.start_beat,
            );
            if spans.iter().any(|s| {
                destination > s.start_beat + EPSILON && destination < s.end_beat() - EPSILON
            }) {
                return Err(SessionError::InvalidEdit(
                    "section insertion boundary cuts another section",
                ));
            }
            if destination <= a {
                (
                    destination,
                    b,
                    vec![
                        Region::new(a, b, destination - a),
                        Region::new(destination, a, length),
                    ],
                )
            } else {
                (
                    a,
                    destination,
                    vec![
                        Region::new(b, destination, -length),
                        Region::new(a, b, destination - b),
                    ],
                )
            }
        }
        Command::DuplicateEmptySection { .. } => (b, END, vec![Region::new(b, END, length)]),
        Command::DuplicateSectionWithContent { .. } => (
            b,
            END,
            vec![Region::copy(a, b, length), Region::new(b, END, length)],
        ),
        Command::DeleteSectionWithContent { .. } => (a, END, vec![Region::new(b, END, -length)]),
        _ => unreachable!(),
    };

    Ok(Remap { from, to, regions })
}

pub(crate) fn update_marker(
    edit: &mut Candidate<'_>,
    index: usize,
    section: &Section,
) -> Result<(), SessionError> {
    validate_span(section.start_beat, section.length_beats)?;
    if section.end_beat() <= section.start_beat || section.name.contains('\0') {
        return Err(SessionError::InvalidEdit("invalid section marker"));
    }
    let mut rows: Vec<_> = ordered(&edit.manifest)?
        .into_iter()
        .map(|(_, row)| row.clone())
        .collect();
    let row = rows
        .get_mut(index)
        .ok_or(SessionError::InvalidEdit("section index is out of range"))?;
    row["start"] = json!(section.start_beat);
    row["length"] = json!(section.length_beats);
    row["name"] = if section.automatic {
        json!("")
    } else {
        json!(section.name)
    };
    rows.sort_by(|a, b| {
        a["start"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["start"].as_f64().unwrap())
    });
    edit.manifest["sections"] = Value::Array(rows);
    Ok(())
}

pub(crate) fn delete_marker(edit: &mut Candidate<'_>, index: usize) -> Result<(), SessionError> {
    let mut rows = ordered(&edit.manifest)?;
    if index >= rows.len() {
        return Err(SessionError::InvalidEdit("section index is out of range"));
    }
    rows.remove(index);
    edit.manifest["sections"] =
        Value::Array(rows.into_iter().map(|(_, row)| row.clone()).collect());
    Ok(())
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    let index = match *command {
        Command::MoveSectionWithContent { index, .. }
        | Command::DuplicateEmptySection { index }
        | Command::DuplicateSectionWithContent { index }
        | Command::DeleteSectionWithContent { index } => index,
        _ => unreachable!(),
    };
    let (spans, sections): (Vec<_>, Vec<_>) = ordered(&edit.manifest)?.into_iter().unzip();
    let remap = plan(&spans, index, command)?;
    let (a, b) = (spans[index].start_beat, spans[index].end_beat());
    let length = b - a;
    let mut next = Vec::with_capacity(sections.len() + 1);
    for (i, (span, section)) in spans.iter().zip(sections).enumerate() {
        let (start, end) = (span.start_beat, span.end_beat());
        if i == index && matches!(command, Command::DeleteSectionWithContent { .. }) {
            continue;
        }
        let mut section = section.clone();
        let position = remap.position(start);
        validate_span(position, end - start)?;
        if position + (end - start) <= position {
            return Err(SessionError::InvalidEdit(
                "remapped section length is not representable",
            ));
        }
        if position != start {
            section["start"] = json!(position);
        }
        if i == index
            && matches!(
                command,
                Command::DuplicateSectionWithContent { .. } | Command::DuplicateEmptySection { .. }
            )
        {
            validate_span(b, length)?;
            if b + length <= b {
                return Err(SessionError::InvalidEdit(
                    "copied section length is not representable",
                ));
            }
            let mut copy = section.clone();
            copy["start"] = json!(b);
            next.push((b, copy));
        }
        next.push((position, section));
    }
    next.sort_by(|left, right| left.0.total_cmp(&right.0));

    clips::apply(edit, &remap, true)?;
    if matches!(command, Command::DuplicateEmptySection { .. }) {
        lanes::insert_time(&mut edit.manifest, b, length, false)?;
    } else {
        lanes::apply(&mut edit.manifest, &remap)?;
    }
    edit.manifest["sections"] =
        Value::Array(next.into_iter().map(|(_, section)| section).collect());
    Ok(())
}

pub(crate) fn insert_time(
    edit: &mut Candidate<'_>,
    at: f64,
    length: f64,
    duplicate: bool,
) -> Result<(), SessionError> {
    if !at.is_finite() || !length.is_finite() || length <= 1e-9 {
        return Err(SessionError::InvalidEdit("invalid inserted time span"));
    }
    let at = at.max(0.0);
    validate_span(at, length)?;
    let source = at - length;
    if duplicate && source < -1e-9 {
        return Err(SessionError::InvalidEdit(
            "duplicated time starts before beat zero",
        ));
    }
    let mut regions = Vec::with_capacity(2);
    if duplicate {
        regions.push(Region::copy(source, at, length));
    }
    regions.push(Region::new(at, END, length));
    let remap = Remap {
        from: at,
        to: END,
        regions,
    };
    clips::apply(edit, &remap, false)?;
    lanes::insert_time(&mut edit.manifest, at, length, duplicate)
}

fn array<'a>(value: &'a Value, field: &'static str) -> Result<&'a [Value], SessionError> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(values) => Ok(values),
        _ => Err(SessionError::MalformedField(field)),
    }
}

fn number(value: &Value, field: &'static str, default: Option<f64>) -> Result<f64, SessionError> {
    let value = &value[field];
    if value.is_null() {
        return default.ok_or(SessionError::MalformedField(field));
    }
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or(SessionError::MalformedField(field))
}
