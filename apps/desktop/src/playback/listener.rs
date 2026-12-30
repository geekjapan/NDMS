// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use serde_json::Value;

/// Only controls that change the prepared renderer. Volume and pan stay on the
/// fader path so a gesture can take precedence without rebuilding the graph.
#[derive(Clone, Default)]
pub(crate) struct ListenerGraph {
    tracks: Vec<(usize, &'static str, Value)>,
    pub(super) transport: Vec<(&'static str, Value)>,
    /// A drag that is written into the Tempo lane leads over it from its first point.
    written: bool,
    /// Where the device states that `tracks` names are kept.
    devices: Option<Box<ProjectDocument>>,
}

impl PartialEq for ListenerGraph {
    fn eq(&self, other: &Self) -> bool {
        // The names of device states come from their content.
        self.tracks == other.tracks
            && self.transport == other.transport
            && self.written == other.written
    }
}

impl ListenerGraph {
    pub(crate) fn changes(
        session: &ProjectSession,
        preview: &ProjectDocument,
        tempo: Option<f64>,
    ) -> Self {
        let before = session.document().manifest();
        let after = preview.manifest();
        let mut graph = Self::default();
        for (i, track) in array(&after["tracks"]).iter().enumerate() {
            for key in ["mute", "solo", "sends"] {
                if track[key] != before["tracks"][i][key] {
                    graph.tracks.push((i, key, track[key].clone()));
                }
            }
            for key in ["instrument", "devices", "midiEffects"] {
                if track[key] != before["tracks"][i][key] {
                    graph.tracks.push((i, key, track[key].clone()));
                    graph
                        .devices
                        .get_or_insert_with(|| Box::new(preview.clone()));
                }
            }
        }
        if let Some(bpm) = tempo {
            graph.transport.push(("bpm", Value::from(bpm)));
        }
        for key in ["loopOn", "loopStart", "loopEnd"] {
            if after["transport"][key] != before["transport"][key] {
                graph.transport.push((key, after["transport"][key].clone()));
            }
        }
        graph
    }

    /// These controls with the tempo of a BPM drag.
    pub(crate) fn with_tempo(mut self, bpm: f64, written: bool) -> Self {
        self.transport.retain(|(key, _)| *key != "bpm");
        self.transport.push(("bpm", Value::from(bpm)));
        self.written = written;
        self
    }

    fn has_tempo(&self) -> bool {
        self.transport.iter().any(|(key, _)| *key == "bpm")
    }

    /// The previewed tempo, and whether it leads over a Tempo lane.
    pub(super) fn tempo(&self, session: &ProjectSession) -> Option<(TempoMap, bool)> {
        let (_, bpm) = self.transport.iter().find(|(key, _)| *key == "bpm")?;
        let tempo = TempoMap::constant(bpm.as_f64()?).ok()?;
        Some((
            tempo,
            self.written || session.tempo_automated() || session.tempo_overridden(),
        ))
    }

    pub(super) fn apply(
        &self,
        session: &ProjectSession,
        mut document: ProjectDocument,
    ) -> Result<ProjectDocument, String> {
        if self.tracks.is_empty() && self.transport.is_empty() {
            return Ok(document);
        }
        if let Some((tempo, leads_lane)) = self.tempo(session) {
            document = ndms_session::at_hand_tempo(document, tempo.clock_bpm(0.0), leads_lane)
                .map_err(|error| error.to_string())?;
        }
        let mut data = document.manifest().clone();
        for (i, key, value) in &self.tracks {
            data["tracks"][*i][*key] = value.clone();
        }
        for (key, value) in self.transport.iter().filter(|(key, _)| *key != "bpm") {
            data["transport"][*key] = value.clone();
        }
        self.devices
            .as_deref()
            .unwrap_or(&document)
            .with_manifest(data)
            .map_err(|error| error.to_string())
    }
}

impl Playback {
    pub(crate) fn listener_restore_pending(&mut self) -> bool {
        self.listener_graph != ListenerGraph::default()
            || self
                .output
                .as_mut()
                .is_some_and(|output| output.control().listener_preview_pending())
    }

    pub(super) fn follow_listener_tempo(&mut self, session: &ProjectSession, next: &ListenerGraph) {
        let Ok(project) = session.playback_tempo() else {
            return;
        };
        let project = (project, session.tempo_overridden());
        let before = self.listener_graph.tempo(session);
        let (before, was_held) = before.unwrap_or_else(|| project.clone());
        let (after, held) = next.tempo(session).unwrap_or(project);
        self.move_playhead(&before, &after, held || was_held);
    }

    pub(crate) fn sync_listener_graph(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        preview: Option<&ListenerGraph>,
    ) {
        let empty = ListenerGraph::default();
        let desired = preview.unwrap_or(&empty);
        if let Some(job) = &self.pending {
            let GraphDestination::Listener { preview, .. } = &job.destination else {
                return;
            };
            // A drag moves faster than graphs are prepared. Let each one be heard.
            let dragged = preview.has_tempo() && desired.has_tempo();
            if job.target == stamp(session) && (preview == desired || dragged) {
                self.poll_graph(ctx, session, tempo, false);
                return;
            }
            self.pending = None;
            self.preparing = false;
        }
        if self.listener_graph == *desired
            || self.hosted_install.is_some()
            || self.graph_target != Some(stamp(session))
            || !self.studio_ready(session)
        {
            return;
        }
        if self
            .output
            .as_mut()
            .is_some_and(|output| output.control().listener_preview_pending())
        {
            ctx.request_repaint_after(Duration::from_millis(10));
            return;
        }
        let change = if self.listener_graph.transport == desired.transport {
            GraphChange::Edit
        } else {
            GraphChange::Tempo
        };
        let destination = GraphDestination::Listener {
            beat: self.beat,
            change,
            preview: desired.clone(),
        };
        match self.prepare_live_change(ctx, session, destination) {
            Ok(job) => {
                self.pending = Some(job);
                self.preparing = true;
                ctx.request_repaint();
            }
            Err(error) => self.setup_failed(error),
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
impl Playback {
    /// Resume on the connected software output without negotiating a hardware route.
    pub(crate) fn start_listener_test_clock(&mut self, tempo: &TempoMap) {
        self.start_playing(tempo, self.beat);
    }
}
