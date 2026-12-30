// SPDX-License-Identifier: AGPL-3.0-only
// The trays around grouped headers follow Nota GroupTrayLayout.cs and GroupTrayLayer.cs at the
// pinned release.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const EDGE: f32 = 3.;
/// One level: a tray's edge and the gap before the next thing in.
const STEP: f32 = EDGE + 3.;
const DEEPEST: usize = 6;
const LEAST_CONTENT: f32 = 18.;
/// How far a member's card stops from the right, so that the tray shows.
const RIGHT: f32 = 4.;

/// The groups a header row belongs to.
pub(super) struct Tray {
    /// Track colours, outermost first. A group's row counts its own tray.
    colors: Vec<Color32>,
    heads: bool,
    /// The strips under the trays that end on this row, innermost first.
    strips: Vec<f32>,
}

impl Tray {
    pub(super) fn new(outline: &Outline, song: &Song, track: &Track, height: f32) -> Self {
        let (mut groups, closing) = outline.trays(song, track);
        let hidden = groups.len().saturating_sub(DEEPEST);
        groups.drain(..hidden);
        Self {
            strips: strips(closing.min(groups.len()), height),
            colors: groups
                .into_iter()
                .map(|index| track_color(song.tracks[index].color))
                .collect(),
            heads: track.kind == "Group",
        }
    }

    pub(super) fn band(&self) -> f32 {
        self.strips.iter().sum()
    }

    /// Where the row's own content starts. A group's tray edge stands in for its colour bar.
    pub(super) fn content(&self, header: Rect) -> Rect {
        let levels = self.colors.len() - usize::from(self.heads);
        let mut content = header;
        content.min.x += levels as f32 * STEP;
        content
    }

    pub(super) fn paint(&self, painter: &Painter, header: Rect, fill: Color32, own: Color32) {
        let content = self.content(header);
        let body = Rect::from_min_max(
            content.min,
            pos2(
                header.right() - if self.colors.is_empty() { 0. } else { RIGHT },
                header.bottom() - self.band(),
            ),
        );
        let member = !self.heads && !self.colors.is_empty();
        painter.rect_filled(header, 0., if member { themed(PANEL) } else { fill });
        for (level, &color) in self.colors.iter().enumerate() {
            let inside = self.colors.len() - 1 - level;
            let bottom = if inside < self.strips.len() {
                body.bottom() + self.strips[..=inside].iter().sum::<f32>()
            } else {
                header.bottom()
            };
            let left = header.left() + level as f32 * STEP;
            let wash = if self.heads && inside == 0 {
                0.16
            } else {
                0.08
            };
            let tray = Rect::from_min_max(pos2(left, header.top()), pos2(header.right(), bottom));
            painter.rect_filled(tray, 0., color.gamma_multiply(wash));
            painter.rect_filled(tray.with_max_x(left + EDGE), 0., color);
        }
        if member {
            painter.rect_filled(body, 0., fill);
        }
        if !self.heads {
            painter.rect_filled(
                Rect::from_min_max(
                    body.min + vec2(0., 5.),
                    pos2(body.left() + EDGE, body.bottom() - 5.),
                ),
                1.,
                own,
            );
        }
        let seam = if self.colors.is_empty() {
            header.bottom()
        } else {
            body.bottom()
        };
        if !self.heads {
            painter.hline(body.x_range(), seam - 0.5, Stroke::new(1., themed(LINE)));
        }
    }
}

/// 4 for the innermost tray and 2 for each further one, less where the row would keep under 18.
fn strips(closing: usize, height: f32) -> Vec<f32> {
    let mut strips: Vec<f32> = (0..closing)
        .map(|at| if at == 0 { 4. } else { 2. })
        .collect();
    let mut excess = strips.iter().sum::<f32>() - (height - LEAST_CONTENT).max(0.);
    for least in [1., 0.] {
        for strip in strips.iter_mut().rev() {
            let cut = excess.min(*strip - least).max(0.);
            *strip -= cut;
            excess -= cut;
        }
    }
    strips
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f0170_closing_strips_thin_from_the_outside_before_they_reach_the_keys() {
        // GroupTrayLayout.ClosingStrips.
        assert_eq!(strips(0, 26.), [0.; 0]);
        assert_eq!(strips(1, 54.), [4.]);
        assert_eq!(strips(3, 54.), [4., 2., 2.]);
        assert_eq!(strips(3, 26.), [4., 2., 2.]);
        assert_eq!(strips(4, 26.), [4., 2., 1., 1.]);
        assert_eq!(strips(3, 22.), [2., 1., 1.]);
        assert_eq!(strips(3, 20.), [1., 1., 0.]);
    }
}
