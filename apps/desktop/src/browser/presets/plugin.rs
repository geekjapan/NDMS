// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::browser::{BrowserState, BrowserTarget, device_drop};
use ndms_plugins::{PluginDescriptor, PluginId, PluginState};
use ndms_session::NotaPlugin;

#[derive(Clone, Deserialize, Serialize)]
#[serde(try_from = "PluginFile", into = "PluginFile")]
pub(super) struct PortablePlugin {
    pub(super) name: String,
    pub(super) link: Link,
    /// Without a state the plug-in starts with its own settings.
    bytes: Option<Arc<[u8]>>,
}

#[derive(Clone)]
pub(super) enum Link {
    Plugin(PluginId, Option<Arc<PluginState>>),
    /// The name that a Nota file gives a VST3 or an Audio Unit plug-in. The preset waits for an
    /// approved plug-in that matches it.
    Nota(String),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginFile {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state_base64: Option<String>,
}

const STATE_LIMIT: usize = 32 * 1024;

impl TryFrom<PluginFile> for PortablePlugin {
    type Error = String;

    fn try_from(file: PluginFile) -> Result<Self, Self::Error> {
        let bytes = match file.state_base64 {
            None => None,
            Some(state) if state.len() > STATE_LIMIT.div_ceil(3) * 4 => {
                return Err("Plug-in preset exceeds the state size limit".into());
            }
            Some(state) => {
                let bytes = STANDARD
                    .decode(state)
                    .map_err(|_| "Invalid plug-in preset data")?;
                if bytes.is_empty() {
                    return Err("Invalid plug-in preset state".into());
                }
                Some(bytes)
            }
        };
        Self::read(file.name, &file.id, bytes)
    }
}

impl PortablePlugin {
    fn new(name: String, state: PluginState) -> Self {
        Self {
            name,
            bytes: Some(state.as_bytes().into()),
            link: Link::Plugin(state.plugin_id(), Some(Arc::new(state))),
        }
    }

    fn read(name: String, identifier: &str, bytes: Option<Vec<u8>>) -> Result<Self, String> {
        if bytes
            .as_ref()
            .is_some_and(|bytes| bytes.len() > STATE_LIMIT)
        {
            return Err("The plug-in state in this preset is too large for NDMS.".into());
        }
        let link = match (identifier.parse(), NotaPlugin::parse(identifier)) {
            (Ok(id), _) | (_, Some(NotaPlugin::Vst2(id))) => Link::Plugin(id, None),
            (_, Some(_)) => Link::Nota(identifier.into()),
            _ => return Err(format!("NDMS does not know the plug-in “{identifier}”.")),
        };
        let mut plugin = Self {
            name,
            link,
            bytes: bytes.map(Into::into),
        };
        if let Link::Plugin(id, _) = plugin.link {
            plugin.set_plugin(id);
        }
        Ok(plugin)
    }

    fn set_plugin(&mut self, id: PluginId) {
        let state = self.bytes.as_deref().map(<[u8]>::to_vec);
        let state = state.and_then(|state| PluginState::from_bytes(id, state).ok());
        self.link = Link::Plugin(id, state.map(Arc::new));
    }

    /// A plug-in from a preset file. An empty state leaves the plug-in's own settings.
    pub(super) fn imported(name: String, id: &str, state: Vec<u8>) -> Result<Self, String> {
        Self::read(name, id, (!state.is_empty()).then_some(state))
    }

    pub(super) fn bytes(&self) -> Option<&Arc<[u8]>> {
        self.bytes.as_ref()
    }

    /// Whether this preset has yet to find its plug-in.
    pub(super) fn is_waiting(&self) -> bool {
        matches!(self.link, Link::Nota(_))
    }

    /// Take the approved plug-in that a Nota file named. It still needs its usual approval to run.
    pub(super) fn link(&mut self, stage: DeviceKind, approved: &[PluginDescriptor]) -> bool {
        let instrument = stage == DeviceKind::Instrument;
        let found = match &self.link {
            Link::Nota(name) => {
                NotaPlugin::parse(name).and_then(|plugin| plugin.find(approved, instrument))
            }
            Link::Plugin(..) => None,
        };
        if let Some(id) = found {
            self.set_plugin(id);
        }
        found.is_some()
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
        let mut preset = Preset::new(name, family, -1);
        preset.plugin = Some(self);
        Some(preset)
    }
}

impl From<PortablePlugin> for PluginFile {
    fn from(plugin: PortablePlugin) -> Self {
        Self {
            id: match plugin.link {
                Link::Plugin(id, _) => id.to_string(),
                Link::Nota(name) => name,
            },
            name: plugin.name,
            state_base64: plugin.bytes.map(|bytes| STANDARD.encode(bytes)),
        }
    }
}

impl Preset {
    pub(super) fn plugin_state(&self) -> Option<&Arc<PluginState>> {
        match &self.placeable_plugin()?.link {
            Link::Plugin(_, state) => state.as_ref(),
            Link::Nota(_) => None,
        }
    }

    fn placeable_plugin(&self) -> Option<&PortablePlugin> {
        let plugin = self.plugin.as_ref()?;
        (self.kind == -1
            && matches!(self.family, Family::Instrument | Family::Audio)
            && self.params.is_empty()
            && self.rack.is_none()
            && self.grain.is_none()
            && self.aurora.is_none()
            && preset::valid_preset_name(&self.name))
        .then_some(plugin)
    }

    pub(super) fn plugin_source(&self, browser: &BrowserTarget<'_>) -> Option<device_drop::Source> {
        let Link::Plugin(id, state) = &self.placeable_plugin()?.link else {
            return None;
        };
        let (id, stage) = (*id, self.family.kind());
        let descriptor = browser.plugins.iter().find(|item| {
            item.id == id
                && browser.plugin_visibility.enabled(id)
                && crate::settings::plugin_visibility::plugin_stage(item) == Some(stage)
        })?;
        let plugin_name = descriptor.name.clone();
        Some(match state {
            Some(state) => device_drop::Source::PluginPreset {
                stage,
                plugin_name,
                preset_name: self.name.clone(),
                state: state.clone(),
            },
            None => device_drop::Source::Plugin(stage, id, plugin_name),
        })
    }
}

impl Preset {
    pub(super) fn link_plugins(&mut self, approved: &[PluginDescriptor]) {
        let kind = self.family.kind();
        let mut linked = false;
        if let Some(plugin) = &mut self.plugin {
            linked = plugin.link(kind, approved);
        }
        if let Some(PortableRack(rack)) = &mut self.rack
            && let Ok(builtin) = i32::try_from(self.kind)
            && let Some(found) = rack.link_plugins(kind, builtin, approved)
        {
            *rack = Arc::new(found);
            linked = true;
        }
        if linked {
            self.find_missing_parts();
        }
    }
}

/// The approved plug-ins that the incomplete presets were last compared with.
#[derive(Default)]
pub(super) struct KnownPlugins {
    approved: Vec<PluginDescriptor>,
    version: u32,
}

impl BrowserState {
    /// Match the plug-ins that Nota files name with the approved ones. `approved` runs only while
    /// a preset is incomplete, and each preset is read once for each list of plug-ins.
    pub(crate) fn link_plugin_presets(&mut self, approved: impl FnOnce() -> Vec<PluginDescriptor>) {
        let presets = &mut self.preferences.presets;
        if !presets.iter().any(|preset| preset.partial) {
            return;
        }
        let approved = approved();
        let known = &mut self.presets.known_plugins;
        if known.version == 0 || known.approved != approved {
            known.approved = approved;
            known.version += 1;
        }
        for preset in presets {
            if preset.partial && preset.compared != known.version {
                preset.compared = known.version;
                preset.link_plugins(&known.approved);
            }
        }
    }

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
        let preset = plugin_preset(name, stage, plugin_name, state)?;
        if self.preset_named(name).is_some() {
            return Err("That preset name is already in use.".into());
        }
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

    /// The saved preset that keeps a plug-in preset from using this name.
    fn preset_named(&self, name: &str) -> Option<&Preset> {
        let key = normalize(name.trim());
        let mut presets = self.preferences.presets.iter();
        presets.rfind(|preset| normalize(preset.name()) == key)
    }

    pub(crate) fn has_preset(&self, name: &str) -> bool {
        self.preset_named(name).is_some()
    }

    /// Save after the user confirmed it. The preset that had the name moves to Preset Trash.
    pub(crate) fn replace_with_plugin_preset(
        &mut self,
        name: &str,
        stage: DeviceKind,
        plugin_name: String,
        state: PluginState,
    ) -> Result<(), String> {
        let preset = Box::new(plugin_preset(name, stage, plugin_name, state)?);
        let identity = self
            .preset_named(name)
            .ok_or("The saved preset changed. Select it again.")?
            .identity
            .clone();
        self.pump_preset_storage(StorageAction::Replace { identity, preset })
    }
}

fn plugin_preset(
    name: &str,
    stage: DeviceKind,
    plugin_name: String,
    state: PluginState,
) -> Result<Preset, String> {
    let name = name.trim();
    if !preset::valid_preset_name(name) {
        return Err("Enter a valid preset name.".into());
    }
    state
        .validate_for(state.plugin_id())
        .map_err(|error| error.to_string())?;
    PortablePlugin::new(plugin_name, state)
        .preset(name.into(), stage)
        .ok_or_else(|| "Not a hosted plug-in.".into())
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
