// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{PluginDescriptor, PluginError, PluginId};

pub(crate) struct Component {
    pub descriptor: PluginDescriptor,
    pub factory: String,
}

#[derive(Default)]
pub(crate) struct Registry(Vec<Component>);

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
        let (vendor, name) = match name.split_once(':') {
            Some((vendor, product)) if !vendor.trim().is_empty() && !product.trim().is_empty() => {
                (Some(vendor.trim().to_owned()), product.trim().to_owned())
            }
            _ => (None, name),
        };
        self.0.push(Component {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument,
                id,
                name,
                vendor,
                category: Some(if instrument { "Synth" } else { "Effect" }.into()),
                version: version.ok_or_else(invalid)?,
            },
            factory,
        });
        Ok(())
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
        mut probe: impl FnMut(&Component) -> Result<(), PluginError>,
    ) -> Result<Vec<PluginDescriptor>, PluginError> {
        let mut catalog = Vec::new();
        let mut first_error = None;
        for component in self.0 {
            match probe(&component) {
                Ok(()) => catalog.push(component.descriptor),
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
                Ok(())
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
