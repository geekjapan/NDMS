// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};

use ndms_plugins::{
    PluginDescriptor, PluginError, PluginId, RegisteredUnit, SidechainInput, UnitKey, UnitSource,
};

pub(crate) struct Component {
    pub descriptor: PluginDescriptor,
    pub factory: String,
}

#[derive(Default)]
pub(crate) struct Registry(Vec<Component>);

/// Core Audio lists units as "Maker: Product".
fn split_name(name: String) -> (Option<String>, String) {
    match name.split_once(':') {
        Some((vendor, product)) if !vendor.trim().is_empty() && !product.trim().is_empty() => {
            (Some(vendor.trim().to_owned()), product.trim().to_owned())
        }
        _ => (None, name),
    }
}

fn category(instrument: bool) -> Option<String> {
    Some(if instrument { "Synth" } else { "Effect" }.into())
}

/// One entry of the macOS list. Core Audio answers this without loading the unit.
pub(crate) struct Entry {
    /// Type, subtype and manufacturer.
    pub codes: [u32; 3],
    pub flags: u32,
    pub name: Option<String>,
    pub version: u32,
}

impl Entry {
    /// kAudioComponentFlag_IsV3AudioUnit
    pub const V3: u32 = 4;

    pub fn is_extension(&self) -> bool {
        self.flags & Self::V3 != 0
    }

    fn id(&self) -> Option<PluginId> {
        let [kind, subtype, manufacturer] = self.codes.map(u32::to_be_bytes);
        let text = |code: &[u8; 4]| Some(std::str::from_utf8(code).ok()?.to_owned());
        format!(
            "au:{}:{}:{}",
            text(&kind)?,
            text(&subtype)?,
            text(&manufacturer)?
        )
        .parse()
        .ok()
    }

    /// Whether this is the entry that the user approved.
    pub fn is(&self, key: UnitKey) -> bool {
        self.id() == Some(key.id)
            && self.version == key.version
            && self.is_extension() == key.extension
    }
}

/// The units that a `.component` bundle declares in its Info.plist.
pub(crate) struct Declared {
    pub bundle: PathBuf,
    pub ids: Vec<PluginId>,
}

impl Declared {
    fn is_system(&self) -> bool {
        self.bundle.starts_with("/System/Library")
    }
}

/// Turns the macOS list into the units that NDMS can host. The built-in Apple Lowpass is left
/// out, because it needs no approval and has its own entry.
pub(crate) fn listed(
    entries: impl IntoIterator<Item = Entry>,
    declared: &[Declared],
) -> Vec<RegisteredUnit> {
    let mut units: Vec<RegisteredUnit> = Vec::new();
    for entry in entries {
        let Some(id) = entry.id().filter(|id| *id != PluginId::AppleLowPass) else {
            continue;
        };
        let source = source(&entry, id, declared);
        let instrument = matches!(id, PluginId::AuInstrument { .. });
        let name = entry.name.filter(|name| !name.trim().is_empty());
        let (vendor, name) = name.map_or_else(|| (None, id.to_string()), split_name);
        let unit = RegisteredUnit {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument,
                id,
                name,
                vendor,
                category: category(instrument),
                version: entry.version,
            },
            source,
        };
        if !units.iter().any(|listed| listed.key() == unit.key()) {
            units.push(unit);
        }
    }
    units
}

fn source(entry: &Entry, id: PluginId, declared: &[Declared]) -> UnitSource {
    if entry.is_extension() {
        return UnitSource::Extension;
    }
    let mut bundles = declared.iter().filter(|bundle| bundle.ids.contains(&id));
    // A bundle that anyone can install may take the codes of a system unit. Its file then
    // needs the approval, whichever of the two macOS would open.
    if let Some(bundle) = bundles.clone().find(|bundle| !bundle.is_system()) {
        return UnitSource::Bundle(bundle.bundle.clone());
    }
    if bundles.next().is_some() {
        UnitSource::System
    } else {
        UnitSource::Unknown
    }
}

/// Finds the approved entry. An entry that needs a file approval never opens from the list.
pub(crate) fn select(
    entries: &[Entry],
    declared: &[Declared],
    key: UnitKey,
) -> Result<usize, PluginError> {
    let changed = || PluginError::Rejected("the approved Audio Unit is no longer listed".into());
    let mut found = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is(key));
    let (index, entry) = found.next().ok_or_else(changed)?;
    if found.next().is_some() {
        return Err(PluginError::Rejected(format!(
            "macOS lists more than one Audio Unit as {}",
            key.id
        )));
    }
    match source(entry, key.id, declared) {
        UnitSource::System | UnitSource::Extension => Ok(index),
        UnitSource::Bundle(_) | UnitSource::Unknown => Err(PluginError::Rejected(
            "this Audio Unit needs its bundle approved".into(),
        )),
    }
}

/// Where macOS looks for `.component` bundles.
pub(crate) fn component_folders(home: Option<&Path>) -> Vec<PathBuf> {
    const FOLDER: &str = "Library/Audio/Plug-Ins/Components";
    home.map(|home| home.join(FOLDER))
        .into_iter()
        .chain([
            Path::new("/").join(FOLDER),
            Path::new("/Network").join(FOLDER),
            "/System/Library/Components".into(),
        ])
        .collect()
}

impl Registry {
    pub fn add(
        &mut self,
        string: impl Fn(&str) -> Option<String>,
        version: Option<u32>,
    ) -> Result<(), PluginError> {
        let invalid = || PluginError::InvalidRequest("invalid AudioComponents metadata");
        let kind = string("type");
        let Some(kind @ ("aumu" | "aufx" | "aumf")) = kind.as_deref() else {
            return Ok(());
        };
        let subtype = string("subtype").ok_or_else(invalid)?;
        let manufacturer = string("manufacturer").ok_or_else(invalid)?;
        let id: PluginId = format!("au:{kind}:{subtype}:{manufacturer}").parse()?;
        if id == PluginId::AppleLowPass {
            return Ok(());
        }
        let instrument = matches!(id, PluginId::AuInstrument { .. });
        if self.0.iter().any(|component| component.descriptor.id == id) {
            return Err(invalid());
        }
        let name = string("name")
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(invalid)?;
        let factory = string("factoryFunction")
            .filter(|name| !name.is_empty() && !name.contains('\0'))
            .ok_or_else(invalid)?;
        let (vendor, name) = split_name(name);
        self.0.push(Component {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument,
                id,
                name,
                vendor,
                category: category(instrument),
                version: version.ok_or_else(invalid)?,
            },
            factory,
        });
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn ids(&self) -> impl Iterator<Item = PluginId> + '_ {
        self.0.iter().map(|component| component.descriptor.id)
    }

    pub fn select(self, id: PluginId) -> Result<Component, PluginError> {
        self.0
            .into_iter()
            .find(|component| component.descriptor.id == id)
            .ok_or_else(|| {
                PluginError::Rejected("Audio Unit bundle does not contain selected ID".into())
            })
    }

    pub fn scan(
        self,
        mut probe: impl FnMut(&Component) -> Result<Option<SidechainInput>, PluginError>,
    ) -> Result<Vec<PluginDescriptor>, PluginError> {
        let mut catalog = Vec::new();
        let mut first_error = None;
        for mut component in self.0 {
            match probe(&component) {
                Ok(sidechain) => {
                    component.descriptor.sidechain = sidechain;
                    catalog.push(component.descriptor);
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        if catalog.is_empty()
            && let Some(error) = first_error
        {
            return Err(error);
        }
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(registry: &mut Registry, id: &str, factory: &str) -> Result<(), PluginError> {
        let mut codes = id.split(':');
        let kind = codes.next().unwrap();
        let subtype = codes.next().unwrap();
        let manufacturer = codes.next().unwrap();
        registry.add(
            |key| {
                Some(
                    match key {
                        "type" => kind,
                        "subtype" => subtype,
                        "manufacturer" => manufacturer,
                        "factoryFunction" => factory,
                        "name" => " Demo: Test Unit ",
                        _ => return None,
                    }
                    .into(),
                )
            },
            Some(42),
        )
    }

    #[test]
    fn mixed_registry_probes_effects_and_synths_and_skips_unusable_classes() {
        let mut registry = Registry::default();
        for (id, factory) in [
            ("auou:OUT1:Demo", "Output"),
            ("aufx:lpas:appl", "StockImpostor"),
            ("aufx:GAIN:Demo", "Effect"),
            ("aufx:FAIL:Demo", "Broken"),
            ("aumu:GAIN:Demo", "Synth"),
            ("aumf:GAIN:Demo", "MusicEffect"),
        ] {
            add(&mut registry, id, factory).unwrap();
        }
        let mut calls = Vec::new();
        let catalog = registry
            .scan(|component| {
                calls.push(component.factory.clone());
                if component.factory == "Broken" {
                    return Err(PluginError::Rejected("missing render".into()));
                }
                Ok((component.factory == "Effect").then_some(SidechainInput::Stereo))
            })
            .unwrap();
        assert_eq!(calls, ["Effect", "Broken", "Synth", "MusicEffect"]);
        assert_eq!(catalog.len(), 3);
        for (entry, (id, instrument, category)) in catalog.iter().zip([
            ("au:aufx:GAIN:Demo", false, "Effect"),
            ("au:aumu:GAIN:Demo", true, "Synth"),
            ("au:aumf:GAIN:Demo", false, "Effect"),
        ]) {
            assert_eq!(entry.id.to_string(), id);
            assert_eq!(entry.instrument, instrument);
            assert_eq!(entry.name, "Test Unit");
            assert_eq!(entry.version, 42);
            assert_eq!(entry.vendor.as_deref(), Some("Demo"));
            assert_eq!(entry.category.as_deref(), Some(category));
        }
        assert_eq!(catalog[0].sidechain, Some(SidechainInput::Stereo));
        assert_eq!(catalog[1].sidechain, None);
    }

    fn entry(id: &str, flags: u32, name: &str, version: u32) -> Entry {
        let mut codes = id
            .split(':')
            .map(|code| u32::from_be_bytes(code.as_bytes().try_into().unwrap()));
        Entry {
            codes: std::array::from_fn(|_| codes.next().unwrap()),
            flags,
            name: (!name.is_empty()).then(|| name.into()),
            version,
        }
    }

    fn declared(bundle: &str, ids: &[&str]) -> Declared {
        Declared {
            bundle: bundle.into(),
            ids: ids.iter().map(|id| id.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn f0033_the_macos_list_names_every_hostable_unit_and_where_its_code_is() {
        let files = [
            declared(
                "/System/Library/Components/CoreAudio.component",
                &["au:aufx:dely:appl", "au:aumu:dls :appl"],
            ),
            declared(
                "/Library/Audio/Plug-Ins/Components/Gain.component",
                &["au:aufx:GAIN:Demo"],
            ),
        ];
        let units = listed(
            [
                entry("auou:def :appl", 0, "Apple: DefaultOutputUnit", 1),
                entry("aufx:lpas:appl", 0, "Apple: AULowpass", 1),
                entry("aufx:dely:appl", 2, "Apple: AUDelay", 7),
                entry("aumu:dls :appl", 0, "Apple: DLSMusicDevice", 8),
                entry("aufx:GAIN:Demo", 0, "Demo: Gain", 9),
                entry("aumf:WAVE:Demo", Entry::V3 | 8, "Demo: Wave: Fold", 10),
                entry("aumu:LOST:Demo", 0, "", 11),
                entry("aufx:GAIN:Demo", 0, "Demo: Gain", 9),
                entry("aufx:GAIN:Demo", Entry::V3, "Demo: Gain", 9),
            ],
            &files,
        );
        let seen: Vec<_> = units
            .iter()
            .map(|unit| {
                let plugin = &unit.descriptor;
                (
                    plugin.id.to_string(),
                    plugin.name.as_str(),
                    plugin.vendor.as_deref(),
                    plugin.instrument,
                    plugin.version,
                    unit.source.clone(),
                )
            })
            .collect();
        let gain = "/Library/Audio/Plug-Ins/Components/Gain.component";
        assert_eq!(
            seen,
            [
                (
                    "au:aufx:dely:appl",
                    "AUDelay",
                    Some("Apple"),
                    false,
                    7,
                    UnitSource::System
                ),
                (
                    "au:aumu:dls :appl",
                    "DLSMusicDevice",
                    Some("Apple"),
                    true,
                    8,
                    UnitSource::System
                ),
                (
                    "au:aufx:GAIN:Demo",
                    "Gain",
                    Some("Demo"),
                    false,
                    9,
                    UnitSource::Bundle(gain.into())
                ),
                (
                    "au:aumf:WAVE:Demo",
                    "Wave: Fold",
                    Some("Demo"),
                    false,
                    10,
                    UnitSource::Extension
                ),
                (
                    "au:aumu:LOST:Demo",
                    "au:aumu:LOST:Demo",
                    None,
                    true,
                    11,
                    UnitSource::Unknown
                ),
                (
                    "au:aufx:GAIN:Demo",
                    "Gain",
                    Some("Demo"),
                    false,
                    9,
                    UnitSource::Extension
                ),
            ]
            .map(|(id, name, vendor, instrument, version, source)| {
                (id.to_owned(), name, vendor, instrument, version, source)
            })
        );
    }

    #[test]
    fn f0033_only_the_approved_list_entry_opens_and_never_an_unchecked_file() {
        let system = declared(
            "/System/Library/Components/Audio.component",
            &["au:aufx:dely:appl"],
        );
        let own = |path: &str| declared(path, &["au:aufx:dely:appl"]);
        let delay = || entry("aufx:dely:appl", 0, "Apple: AUDelay", 7);
        let key = |version, extension| UnitKey {
            id: "au:aufx:dely:appl".parse().unwrap(),
            version,
            extension,
        };
        let entries = [entry("aufx:GAIN:Demo", 0, "Demo: Gain", 7), delay()];
        let files = std::slice::from_ref(&system);
        assert_eq!(select(&entries, files, key(7, false)).unwrap(), 1);
        for (reason, result) in [
            ("updated", select(&entries, files, key(6, false))),
            ("not an extension", select(&entries, files, key(7, true))),
            ("no file", select(&entries, &[], key(7, false))),
            ("removed", select(&entries[..1], files, key(7, false))),
            (
                "ambiguous",
                select(&[delay(), delay()], files, key(7, false)),
            ),
            (
                "another file takes the codes",
                select(
                    &entries,
                    &[
                        system,
                        own("/Users/me/Library/Audio/Plug-Ins/Components/Fake.component"),
                    ],
                    key(7, false),
                ),
            ),
        ] {
            assert!(matches!(result, Err(PluginError::Rejected(_))), "{reason}");
        }
        let extension = [entry("aufx:dely:appl", Entry::V3, "Apple: AUDelay", 7)];
        assert_eq!(select(&extension, &[], key(7, true)).unwrap(), 0);
    }

    #[test]
    fn f0033_component_folders_are_the_ones_macos_searches() {
        let folders = component_folders(Some(Path::new("/Users/me")));
        assert_eq!(folders.len(), 4);
        assert_eq!(
            folders[0],
            Path::new("/Users/me/Library/Audio/Plug-Ins/Components")
        );
        assert_eq!(folders[3], Path::new("/System/Library/Components"));
        assert_eq!(component_folders(None), folders[1..]);
    }

    #[test]
    fn only_the_exact_bundle_class_can_be_selected() {
        let registry = || {
            let mut entries = Registry::default();
            add(&mut entries, "aufx:GAIN:Demo", "GainFactory").unwrap();
            entries
        };
        assert_eq!(
            registry()
                .select("au:aufx:GAIN:Demo".parse().unwrap())
                .unwrap()
                .factory,
            "GainFactory"
        );
        for id in [
            "au:aufx:lpas:appl",
            "au:aumu:GAIN:Demo",
            "au:aumf:GAIN:Demo",
            "au:aufx:GAIN:Else",
            "au:aufx:GAIN:demo",
        ] {
            assert!(registry().select(id.parse().unwrap()).is_err());
        }
        assert!(add(&mut registry(), "aufx:GAIN:Demo", "Other").is_err());
        assert!(add(&mut registry(), "aufx:BAD:Demo", "Bad").is_err());
        assert!(add(&mut registry(), "aufx:BAD1:Demo", "Bad\0Name").is_err());
        assert!(
            registry()
                .scan(|_| Err(PluginError::Rejected("missing factory".into())))
                .is_err()
        );
    }
}
