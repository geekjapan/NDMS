// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_io::ExternalMidiSink;
use ndms_session::{ProjectSession, external_midi_route};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Output {
    permission: Option<(u64, i32)>,
    sink: Option<ExternalMidiSink>,
    pub(super) graph_dirty: bool,
}

impl Output {
    pub(super) fn allow(&mut self, permission: Option<(u64, i32)>) {
        if self.permission != permission {
            self.sink = None;
            self.permission = permission;
            self.graph_dirty = permission.is_some();
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.permission.is_some()
    }

    pub(super) fn failed(&self) -> bool {
        self.sink.as_ref().is_some_and(ExternalMidiSink::failed)
    }

    pub(super) fn playing(&self, playing: bool) {
        if let Some(sink) = &self.sink {
            sink.set_playing(playing);
        }
    }

    pub(super) fn attach(
        &mut self,
        session: &ProjectSession,
        renderer: &mut Renderer,
    ) -> std::io::Result<()> {
        self.sink = None;
        self.graph_dirty = false;
        if let Some((generation, id)) = self.permission
            && generation == session.stamp().generation
        {
            let routes = selected_routes(session.document().manifest(), id);
            self.sink = ExternalMidiSink::start(id, renderer, routes)?;
        }
        Ok(())
    }
}

fn selected_routes(manifest: &Value, id: i32) -> impl Iterator<Item = (usize, u8)> {
    let uid = id.to_string();
    manifest["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(move |(index, track)| {
            let instrument = &track["instrument"];
            if track["type"] != 1 || instrument["kind"] != 19 || instrument["bypassed"] == true {
                return None;
            }
            let settings = &instrument["externalMidi"];
            let route = external_midi_route(manifest, settings)?;
            let matches = route["outputUid"].as_str() == Some(uid.as_str());
            let channel = settings["channel"].as_u64().unwrap_or(1);
            (matches && channel <= 16).then_some((index, channel as u8))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_external_midi_routes_only_the_exact_selected_output() {
        let manifest = json!({
            "tracks": [
                {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"synth", "outputUid":"4","channel":0}}},
                {"type":1, "instrument":{"kind":19, "externalMidi":{"outputUid":"15", "channel":4}}},
                {"type":1, "instrument":{"kind":19, "externalMidi":{"outputUid":"4", "outputName":"Same name"}}},
                {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"missing", "outputUid":"15"}}},
                {"type":1, "instrument":{"kind":19, "bypassed":true, "externalMidi":{"outputUid":"15"}}},
                {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"duplicate", "outputUid":"15"}}}
            ],
            "midiOutputRoles":[{"id":"synth","outputUid":"15", "outputName":"Same name"},
                {"id":"duplicate","outputUid":"15"},{"id":"Duplicate","outputUid":"15"}],
        });
        assert_eq!(
            selected_routes(&manifest, 15).collect::<Vec<_>>(),
            [(0, 0), (1, 4)]
        );
    }
}
