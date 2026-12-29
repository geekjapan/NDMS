// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SessionGridNav.cs at ea4778c2, copyright (c) 2026 Nota DAW Team and contributors.

use super::{Action, Context, Desktop, Shortcut, TrackId, View};
use crate::studio::{SessionSelection, scene_count};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionStep {
    Track(i8),
    Scene(i16),
}

impl SessionStep {
    pub(crate) const ALL: [(Self, Shortcut, &'static str, &'static str); 4] = [
        (
            Self::Scene(-1),
            Shortcut::SessionSelectUp,
            "Select previous scene",
            "session.selectUp previous scene up",
        ),
        (
            Self::Scene(1),
            Shortcut::SessionSelectDown,
            "Select next scene",
            "session.selectDown next scene down",
        ),
        (
            Self::Track(-1),
            Shortcut::SessionSelectLeft,
            "Select previous track",
            "session.selectLeft previous track left",
        ),
        (
            Self::Track(1),
            Shortcut::SessionSelectRight,
            "Select next track",
            "session.selectRight next track right",
        ),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Scene,
    Track(TrackId),
    Bus(Option<TrackId>),
}

impl Desktop {
    pub(crate) fn move_session_selection(&mut self, step: SessionStep, ctx: &Context) {
        if self.view != View::Session || self.recording.busy() || self.after_export.is_some() {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        let Some(last) = scene_count(session).checked_sub(1) else {
            return;
        };
        let stamp = session.stamp();
        self.studio.follow_clip_revision(session);
        let tracks = self.studio.controller_track_order(ctx, session);
        let mut columns = vec![Column::Scene];
        columns.extend(tracks.iter().copied().map(Column::Track));
        columns.extend(
            workspace
                .song
                .tracks
                .iter()
                .filter(|track| track.kind == "Return")
                .map(|track| Column::Bus(Some(track.id))),
        );
        columns.push(Column::Bus(None));

        let (at, scene) = match self.studio.session_selection(session) {
            Some(SessionSelection::Scene(scene)) => (Column::Scene, scene),
            Some(SessionSelection::Slot { track, scene }) => (Column::Track(track), scene),
            None => {
                let selected = workspace.selected_track();
                let column = if workspace.arrangement.master_selected
                    || columns.contains(&Column::Bus(selected)) && selected.is_some()
                {
                    Column::Bus(selected)
                } else {
                    selected
                        .or_else(|| tracks.first().copied())
                        .map_or(Column::Scene, Column::Track)
                };
                let scene = self
                    .session_bus_scene
                    .filter(|(generation, _)| {
                        *generation == stamp.generation && matches!(column, Column::Bus(_))
                    })
                    .map_or(0, |(_, scene)| scene);
                (column, scene)
            }
        };
        let scene = scene.min(last);
        let index = columns
            .iter()
            .position(|&column| column == at)
            .unwrap_or(usize::from(!tracks.is_empty()));
        let (column, scene) = match step {
            SessionStep::Scene(_) if matches!(columns[index], Column::Bus(_)) => return,
            SessionStep::Scene(delta) => (
                columns[index],
                scene.saturating_add_signed(isize::from(delta)).min(last),
            ),
            SessionStep::Track(_) if index == 0 && tracks.is_empty() => return,
            SessionStep::Track(delta) => {
                let Some(&next) = columns.get(index.saturating_add_signed(isize::from(delta)))
                else {
                    return;
                };
                (next, scene)
            }
        };
        let target = match column {
            Column::Scene => SessionSelection::Scene(scene),
            Column::Track(track) => {
                if matches!(step, SessionStep::Track(_)) {
                    self.dispatch(Action::SelectTrack(track), ctx);
                    if let Some(workspace) = &mut self.workspace {
                        workspace.arrangement.reveal_track(track);
                    }
                }
                SessionSelection::Slot { track, scene }
            }
            Column::Bus(track) => {
                self.session_bus_scene = Some((stamp.generation, scene));
                self.dispatch(
                    track.map_or(
                        Action::SelectMixerMaster(stamp.generation),
                        Action::SelectTrack,
                    ),
                    ctx,
                );
                return;
            }
        };
        if let Some(workspace) = &self.workspace {
            self.studio
                .set_session_selection(&workspace.session, target);
        }
        ctx.request_repaint();
    }
}
