// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::browser::{BrowserState, BrowserTarget, device_drop};
use ndms_plugins::{PluginId, PluginState};

#[derive(Clone, Deserialize, Serialize)]
#[serde(try_from = "PluginFile", into = "PluginFile")]
pub(super) struct PortablePlugin {
    pub(super) name: String,
    state: Arc<PluginState>,
    pub(super) bytes: Arc<[u8]>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginFile {
    id: PluginId,
    name: String,
    state_base64: String,
}

impl TryFrom<PluginFile> for PortablePlugin {
    type Error = &'static str;

    fn try_from(file: PluginFile) -> Result<Self, Self::Error> {
        if file.state_base64.len() > (32 * 1024usize).div_ceil(3) * 4 {
            return Err("Plug-in preset exceeds the state size limit");
        }
        let bytes = STANDARD
            .decode(file.state_base64)
            .map_err(|_| "Invalid plug-in preset data")?;
        let state =
            PluginState::from_bytes(file.id, bytes).map_err(|_| "Invalid plug-in preset state")?;
        Ok(Self::new(file.name, state))
    }
}

impl PortablePlugin {
    fn new(name: String, state: PluginState) -> Self {
        Self {
            name,
            bytes: state.as_bytes().into(),
            state: Arc::new(state),
        }
    }

    /// The saved state of the hosted device that an MCP save request addresses.
    pub(super) fn in_project(
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
    ) -> Option<Self> {
        let device = session.device_id(save.track, save.kind, save.index)?;
        let id = session.plugin_id(device).ok()??;
        let (_, node) = session.hosted_device(save.track, device, id)?;
        let state =
            ndms_session::read_hosted_plugin_state(session.document(), id, node["state"].as_str()?)
                .ok()?;
        let name = node["pluginName"].as_str().unwrap_or("Plug-in");
        Some(Self::new(name.into(), state))
    }

    pub(super) fn preset(self, name: String, stage: DeviceKind) -> Option<Preset> {
        let family = match stage {
            DeviceKind::Audio => Family::Audio,
            DeviceKind::Instrument => Family::Instrument,
            DeviceKind::Midi => return None,
        };
        Some(Preset {
            file_id: Default::default(),
            identity: Arc::new(()),
            trash_position: None,
            name,
            family,
            kind: -1,
            params: vec![],
            aurora: None,
            twin: None,
            grain: None,
            sampler: None,
            rack: None,
            plugin: Some(self),
        })
    }
}

impl From<PortablePlugin> for PluginFile {
    fn from(plugin: PortablePlugin) -> Self {
        Self {
            id: plugin.state.plugin_id(),
            name: plugin.name,
            state_base64: STANDARD.encode(plugin.state.as_bytes()),
        }
    }
}

impl Preset {
    pub(super) fn plugin_state(&self) -> Option<&Arc<PluginState>> {
        let plugin = self.plugin.as_ref()?;
        (self.kind == -1
            && matches!(self.family, Family::Instrument | Family::Audio)
            && self.params.is_empty()
            && self.rack.is_none()
            && self.grain.is_none()
            && self.aurora.is_none()
            && preset::valid_preset_name(&self.name))
        .then_some(&plugin.state)
    }

    pub(super) fn plugin_source(&self, browser: &BrowserTarget<'_>) -> Option<device_drop::Source> {
        let state = self.plugin_state()?;
        let stage = self.family.kind();
        let id = state.plugin_id();
        let descriptor = browser.plugins.iter().find(|item| {
            item.id == id
                && browser.plugin_visibility.enabled(id)
                && crate::settings::plugin_visibility::plugin_stage(item) == Some(stage)
        })?;
        Some(device_drop::Source::PluginPreset {
            stage,
            plugin_name: descriptor.name.clone(),
            preset_name: self.name.clone(),
            state: state.clone(),
        })
    }
}

impl BrowserState {
    pub(crate) fn plugin_presets(
        &self,
        plugin: PluginId,
        stage: DeviceKind,
    ) -> impl Iterator<Item = (&str, &PluginState)> {
        self.preferences.presets.iter().filter_map(move |preset| {
            let state = preset.plugin_state()?;
            (state.plugin_id() == plugin && preset.family.kind() == stage)
                .then_some((preset.name(), state.as_ref()))
        })
    }

    pub(crate) fn save_plugin_preset(
        &mut self,
        name: &str,
        stage: DeviceKind,
        plugin_name: String,
        state: PluginState,
    ) -> Result<(), String> {
        let path = self
            .settings_path()
            .filter(|_| self.mcp_preset_store_available())
            .ok_or("Saved preset storage is unavailable.")?;
        let name = name.trim();
        if !preset::valid_preset_name(name) {
            return Err("Enter a valid preset name.".into());
        }
        let key = normalize(name);
        if self
            .preferences
            .presets
            .iter()
            .any(|preset| normalize(preset.name()) == key)
        {
            return Err("That preset name is already in use.".into());
        }
        state
            .validate_for(state.plugin_id())
            .map_err(|error| error.to_string())?;
        let preset = PortablePlugin::new(plugin_name, state)
            .preset(name.into(), stage)
            .ok_or("Not a hosted plug-in.")?;
        self.preferences.presets.push(preset);
        if let Err(error) = self.preferences.save(&path) {
            self.preferences.presets.pop();
            return Err(error);
        }
        self.dirty = false;
        self.presets.active = Some(self.preferences.presets.len() - 1);
        self.presets.reveal = self.presets.active;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1706_library_reopens_exact_state_rejects_conflicts_and_never_publishes_the_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = BrowserState::default();
        let mut stale = BrowserState::default();
        for browser in [&mut library, &mut stale] {
            browser.configure(Some(dir.path().to_owned()));
        }
        let id = PluginId::Vst2(0x4e444732);
        let stage = DeviceKind::Audio;
        let save = |library: &mut BrowserState, name: &str, value: u8| {
            library.save_plugin_preset(
                name,
                stage,
                "Gain".into(),
                PluginState::from_bytes(id, vec![0, value, 255]).unwrap(),
            )
        };
        save(&mut library, "Quiet", 7).unwrap();
        assert!(save(&mut library, "ＱＵＩＥＴ", 1).is_err());
        assert!(save(&mut library, "../invalid", 2).is_err());
        assert!(save(&mut stale, "Other", 3).is_err());
        assert_eq!(stale.plugin_presets(id, stage).count(), 0);
        let mut reopened = BrowserState::default();
        reopened.configure(Some(dir.path().to_owned()));
        let mut presets = reopened.plugin_presets(id, stage);
        let (name, state) = presets.next().unwrap();
        assert_eq!(name, "Quiet");
        assert_eq!(state.as_bytes(), [0, 7, 255]);
        assert!(presets.next().is_none());
        assert_eq!(
            reopened.plugin_presets(id, DeviceKind::Instrument).count(),
            0
        );
        assert_eq!(reopened.plugin_presets(PluginId::Vst2(1), stage).count(), 0);
        assert!(reopened.mcp_user_presets().is_empty());
        assert_eq!(reopened.palette_presets().count(), 0);
        let path = reopened.settings_path().unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("AAf/"));
        assert!(!text.contains("approved") && !text.contains("binaryPath"));
    }

    #[test]
    fn f1706_invalid_preset_state_and_embedded_paths_are_rejected_at_read() {
        let mut plugin = serde_json::json!({"id":PluginId::Vst2(123),"name":"Gain"});
        for invalid in ["".into(), "@".into(), STANDARD.encode(vec![0; 32769])] {
            plugin["stateBase64"] = Value::String(invalid);
            assert!(serde_json::from_value::<PortablePlugin>(plugin.clone()).is_err());
        }
        plugin["stateBase64"] = Value::String(STANDARD.encode([0, 1, 2]));
        plugin["binaryPath"] = Value::String("other.so".into());
        assert!(serde_json::from_value::<PortablePlugin>(plugin).is_err());
    }
}
