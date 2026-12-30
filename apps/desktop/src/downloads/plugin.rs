// SPDX-License-Identifier: AGPL-3.0-only

use super::{Downloads, Key, Kind, Store};
use crate::settings::loc;
use eframe::egui::{self, Context, Id};
use ndms_catalog::Error;
use ndms_plugins::{BinaryFormat, StagedBinary};
use std::{
    path::{Path, PathBuf},
    task::Poll,
};

pub(crate) enum PluginSource {
    File(PathBuf),
    Installed(Store, Key, String),
}

impl PluginSource {
    pub(crate) fn stage(self, format: BinaryFormat) -> Result<StagedBinary, String> {
        match self {
            Self::File(path) => {
                StagedBinary::stage(format, &path).map_err(|error| error.to_string())
            }
            Self::Installed(store, key, bundle) => {
                stage_installed(&store, &key, &bundle, None, format)
                    .map_err(|error| error.to_string())
            }
        }
    }
}

pub(super) fn stage_installed(
    store: &Store,
    key: &Key,
    bundle: &str,
    directory: Option<&Path>,
    format: BinaryFormat,
) -> Result<StagedBinary, Error> {
    let path = store
        .installed_plugin_bundle(key, bundle)?
        .filter(|path| directory.is_none_or(|dir| path.parent() == Some(dir)))
        .ok_or(Error::Changed)?;
    let staged = StagedBinary::stage(format, &path)
        .map_err(|error| Error::Io(std::io::Error::other(error)))?;
    // Bind the snapshot shown for approval to the same verified installation.
    if store.installed_plugin_bundle(key, bundle)?.as_ref() != Some(&path) {
        return Err(Error::Changed);
    }
    Ok(staged)
}

impl Downloads {
    pub(crate) fn pick_plugin(
        &self,
        ctx: &Context,
        format: BinaryFormat,
    ) -> Poll<Option<PluginSource>> {
        let browse = || crate::files::pick_plugin_binary(format).map(PluginSource::File);
        let mut plugins = self
            .installed
            .iter()
            .filter(|item| item.key.kind == Kind::Plugin)
            .peekable();
        if format != BinaryFormat::Vst3 || plugins.peek().is_none() {
            return Poll::Ready(browse());
        }
        let Some(store) = &self.store else {
            return Poll::Ready(browse());
        };
        let modal = egui::Modal::new(Id::new("installed-vst3-picker")).show(ctx, |ui| {
            ui.heading(loc("Select a VST3 bundle"));
            ui.label(loc(
                "Choose a bundle for review. Nothing will run until you approve the scan.",
            ));
            let selected = egui::ScrollArea::vertical()
                .max_height(256.0)
                .show(ui, |ui| {
                    let mut selected = None;
                    for (item, bundle) in
                        plugins.flat_map(|item| item.plugin_bundles().map(move |name| (item, name)))
                    {
                        let mut label =
                            format!("{} · {} · {}", item.name, item.version, item.key.id);
                        if item.plugin_bundles().count() > 1 {
                            label = format!("{label} · {bundle}");
                        }
                        if ui
                            .button(label)
                            .on_hover_text(&item.publisher_source)
                            .clicked()
                        {
                            selected = Some((item.key.clone(), bundle.to_owned()));
                        }
                    }
                    selected
                })
                .inner;
            if let Some((key, bundle)) = selected {
                Poll::Ready(Some(PluginSource::Installed(store.clone(), key, bundle)))
            } else if ui.button(loc("Choose another bundle…")).clicked() {
                Poll::Ready(browse())
            } else if ui.button(loc("Cancel")).clicked() {
                Poll::Ready(None)
            } else {
                Poll::Pending
            }
        });
        if modal.should_close() {
            Poll::Ready(None)
        } else {
            modal.inner
        }
    }
}

#[test]
fn installed_bundle_picker_requires_selection_and_only_stages_the_bundle() {
    use egui::{Event, accesskit};
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("catalog");
    let directory = ".package-0123456789ab";
    let bundle = catalog.join(directory).join("Local.vst3");
    let module =
        bundle
            .join("Contents")
            .join(match (std::env::consts::OS, std::env::consts::ARCH) {
                ("macos", _) => "MacOS/Local",
                ("linux", "x86_64") => "x86_64-linux/Local.so",
                ("linux", "aarch64") => "aarch64-linux/Local.so",
                ("windows", "x86_64") => "x86_64-win/Local.vst3",
                ("windows", "aarch64") => "arm64-win/Local.vst3",
                _ => panic!("unexpected plug-in target"),
            });
    fs::create_dir_all(module.parent().unwrap()).unwrap();
    fs::write(&module, b"not an executable").unwrap();
    let key = Key {
        kind: Kind::Plugin,
        id: "local-vst".into(),
    };
    let receipt = serde_json::json!({"installed": [{
        "key": key, "name": "Local", "version": "1.0",
        "license": "MIT", "author": "Test", "attribution": "",
        "publisherSource": "", "catalogSource": "", "assetSource": "",
        "sha256": "00".repeat(32), "catalogSha256": "00".repeat(32),
        "size": 17, "installedAt": 0, "directory": directory, "pluginBundle": "Local.vst3",
    }]});
    fs::write(catalog.join("installed.json"), receipt.to_string()).unwrap();
    let mut panel = Downloads::new(Some(root.path()));
    panel.set_installed(panel.store.as_ref().unwrap().installed().unwrap());
    assert_eq!(panel.installed.len(), 1);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let frame = |event: Option<Event>| {
        let input = egui::RawInput {
            events: event.into_iter().collect(),
            ..Default::default()
        };
        let mut result = Poll::Pending;
        let output = ctx.run(input, |ctx| {
            if result.is_pending() {
                result = panel.pick_plugin(ctx, BinaryFormat::Vst3);
            }
        });
        (output, result)
    };
    let choose = |label: &str| {
        let (output, pending) = frame(None);
        assert!(pending.is_pending());
        let (target, _) = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == accesskit::Role::Button && node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing {label}"));
        frame(Some(Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target,
                action: accesskit::Action::Click,
                data: None,
            },
        )))
        .1
    };
    assert!(matches!(choose("Cancel"), Poll::Ready(None)));
    let Poll::Ready(Some(selected)) = choose("Local · 1.0 · local-vst") else {
        panic!("expected a bundle")
    };
    let staged = selected.stage(BinaryFormat::Vst3).unwrap();
    assert_eq!(staged.source_path(), bundle.canonicalize().unwrap());
    let Poll::Ready(Some(stale)) = choose("Local · 1.0 · local-vst") else {
        panic!("expected a bundle")
    };
    fs::remove_file(module).unwrap();
    assert!(stale.stage(BinaryFormat::Vst3).is_err());
}
