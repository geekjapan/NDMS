// SPDX-License-Identifier: AGPL-3.0-only
// Section remapping adapted from Nota ClipSectionOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod clips;
mod lanes;

pub use clips::Media as SessionMedia;
pub(crate) use clips::{ArrangementClip, AudioPlacement, audio_placement};
pub(crate) use lanes::{check_automation_overdub_start, overdub_automation};

use serde_json::{Value, json};

use crate::edit::{Candidate, validate_span};
use crate::{Command, SessionError};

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

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    let index = match *command {
        Command::MoveSectionWithContent { index, .. }
        | Command::DuplicateSectionWithContent { index }
        | Command::DeleteSectionWithContent { index } => index,
        _ => unreachable!(),
    };
    let mut sections = array(&edit.manifest["sections"], "sections")?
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
            Ok(((start, end), section.clone()))
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    sections.sort_by(|((left, _), _), ((right, _), _)| left.total_cmp(right));
    let spans = sections.iter().map(|(span, _)| *span).collect::<Vec<_>>();
    let &(a, b) = spans
        .get(index)
        .ok_or(SessionError::InvalidEdit("section index is out of range"))?;
    if spans
        .iter()
        .enumerate()
        .any(|(i, &(start, end))| i != index && b.min(end) - a.max(start) > EPSILON)
    {
        return Err(SessionError::InvalidEdit(
            "section overlaps another section",
        ));
    }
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
                || spans.iter().map(|span| span.1).fold(0., f64::max),
                |span| span.0,
            );
            if spans
                .iter()
                .any(|&(start, end)| destination > start + EPSILON && destination < end - EPSILON)
            {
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
        Command::DuplicateSectionWithContent { .. } => (
            b,
            END,
            vec![Region::copy(a, b, length), Region::new(b, END, length)],
        ),
        Command::DeleteSectionWithContent { .. } => (a, END, vec![Region::new(b, END, -length)]),
        _ => unreachable!(),
    };

    let remap = Remap { from, to, regions };
    let mut next = Vec::with_capacity(sections.len() + 1);
    for (i, ((start, end), mut section)) in sections.into_iter().enumerate() {
        if i == index && matches!(command, Command::DeleteSectionWithContent { .. }) {
            continue;
        }
        let position = remap
            .regions
            .iter()
            .find(|region| !region.copied && region.contains(start))
            .map_or(start, |region| start + region.shift);
        validate_span(position, end - start)?;
        if position + (end - start) <= position {
            return Err(SessionError::InvalidEdit(
                "remapped section length is not representable",
            ));
        }
        if position != start {
            section["start"] = json!(position);
        }
        if i == index && matches!(command, Command::DuplicateSectionWithContent { .. }) {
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
    lanes::apply(&mut edit.manifest, &remap)?;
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
