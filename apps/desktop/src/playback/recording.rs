// SPDX-License-Identifier: AGPL-3.0-only

use super::Playback;

impl Playback {
    pub(crate) fn capture_active_session_slots(&mut self) -> Result<(), String> {
        let stamp = self
            .graph_target
            .ok_or("The playback recording clock is unavailable.")?;
        let output = self
            .output
            .as_mut()
            .ok_or("The playback recording clock is unavailable.")?;
        output
            .control()
            .capture_active_slots(stamp)
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}
