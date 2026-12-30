// SPDX-License-Identifier: AGPL-3.0-only

//! The Audio Units that macOS lists, next to the plug-in files in the scan folders
//! (JucePluginFormatBackend.cpp:131-137). Reading the list loads none of them.

use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use eframe::egui;
use ndms_plugins::{RegisteredUnit, UnitSource};

use super::Language;

const TIMEOUT: Duration = Duration::from_secs(30);
const FAILED: &str = "The Audio Units on this Mac could not be listed.";

/// Reads the list in the scanner process.
pub(super) fn installed() -> Result<Vec<RegisteredUnit>, String> {
    let worker = crate::playback::installed_worker("ndms-plugin-scan")?;
    ndms_plugins::registered_units(&worker, TIMEOUT).map_err(|error| error.to_string())
}

#[derive(Default)]
pub(super) struct List {
    pending: Option<Receiver<Result<Vec<RegisteredUnit>, String>>>,
    units: Option<Vec<RegisteredUnit>>,
    failed: bool,
    filter: String,
}

impl List {
    pub(super) fn search(
        &mut self,
        read: impl FnOnce() -> Result<Vec<RegisteredUnit>, String> + Send + 'static,
    ) {
        let (sender, receiver) = mpsc::channel();
        self.units = None;
        let started = std::thread::Builder::new()
            .name("ndms-audio-units".into())
            .spawn(move || {
                let _ = sender.send(read());
            });
        self.failed = started.is_err();
        self.pending = started.is_ok().then_some(receiver);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.pending else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(mut units)) => {
                units.sort_by_cached_key(|unit| {
                    let plugin = &unit.descriptor;
                    (plugin.name.to_lowercase(), plugin.id.to_string())
                });
                self.units = Some(units);
            }
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => self.failed = true,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
        }
        self.pending = None;
    }

    /// Returns the unit that the user wants to review.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        can_review: bool,
    ) -> Option<RegisteredUnit> {
        let tr = |label| lang.text(label);
        self.poll(ui.ctx());
        if self.pending.is_none() && self.units.is_none() && !self.failed {
            return None;
        }
        ui.strong(tr("Audio Units on this Mac"));
        if self.pending.is_some() {
            ui.spinner();
        }
        if self.failed {
            ui.weak(tr(FAILED));
        }
        let units = self.units.as_deref()?;
        if units.is_empty() {
            ui.weak(tr("No Audio Units found."));
            return None;
        }
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(tr("Find an Audio Unit")));
        let filter = self.filter.trim().to_lowercase();
        let found: Vec<_> = units
            .iter()
            .filter(|unit| {
                let plugin = &unit.descriptor;
                [Some(&plugin.name), plugin.vendor.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&filter))
            })
            .collect();
        ui.weak(format!("{} / {}", found.len(), units.len()));
        let mut selected = None;
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("registered-audio-units")
            .max_height(160.0)
            .show_rows(ui, row_height, found.len(), |ui, rows| {
                for unit in &found[rows] {
                    let key = unit.key();
                    ui.push_id((key.id, key.version, key.extension), |ui| {
                        if self::row(ui, lang, unit, can_review).clicked() {
                            selected = Some((*unit).clone());
                        }
                    });
                }
            });
        selected
    }
}

fn row(
    ui: &mut egui::Ui,
    lang: Language,
    unit: &RegisteredUnit,
    can_review: bool,
) -> egui::Response {
    let tr = |label| lang.text(label);
    let plugin = &unit.descriptor;
    let kind = if plugin.instrument {
        "Instrument"
    } else {
        "Effect"
    };
    let mut label = format!(
        "{} · {} · {} · {}",
        tr("Review Audio Unit"),
        plugin.name,
        plugin.vendor.as_deref().unwrap_or(tr("Unknown vendor")),
        tr(kind),
    );
    if unit.source == UnitSource::Extension {
        label.push_str(" · AUv3");
    }
    let known = unit.source != UnitSource::Unknown;
    let button = egui::Button::new(label).truncate();
    let hint = match &unit.source {
        UnitSource::Bundle(path) => path.display().to_string(),
        source => tr(origin(source)).to_owned(),
    };
    ui.add_enabled(can_review && known, button)
        .on_disabled_hover_text(tr(if known {
            "Open a project or wait for the current binary scan to finish."
        } else {
            origin(&unit.source)
        }))
        .on_hover_text(hint)
}

/// Says who answers for the code of a listed unit.
pub(crate) fn origin(source: &UnitSource) -> &'static str {
    match source {
        UnitSource::System => "macOS supplies this Audio Unit.",
        UnitSource::Extension => {
            "An installed app supplies this Audio Unit. macOS runs it in a separate process."
        }
        UnitSource::Bundle(_) => "This Audio Unit comes from a bundle that needs a review.",
        UnitSource::Unknown => {
            "NDMS could not find the bundle of this Audio Unit. Add its folder to the scan folders."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, TreeUpdate};
    use std::time::Instant;

    fn unit(name: &str, vendor: &str, code: &str, source: UnitSource) -> RegisteredUnit {
        RegisteredUnit {
            descriptor: ndms_plugins::PluginDescriptor {
                sidechain: None,
                instrument: code.starts_with("aumu"),
                id: format!("au:{code}:Demo").parse().unwrap(),
                name: name.into(),
                vendor: (!vendor.is_empty()).then(|| vendor.into()),
                category: None,
                version: 1,
            },
            source,
        }
    }

    struct Screen {
        ctx: egui::Context,
        list: List,
        can_review: bool,
        picked: Option<RegisteredUnit>,
    }

    impl Screen {
        fn frame(&mut self, event: Option<egui::Event>) -> TreeUpdate {
            let input = egui::RawInput {
                events: event.into_iter().collect(),
                ..Default::default()
            };
            self.ctx
                .run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        self.picked = self.list.show(ui, Language::English, self.can_review);
                    });
                })
                .platform_output
                .accesskit_update
                .unwrap()
        }

        fn rows(&mut self) -> Vec<(String, bool)> {
            let tree = self.frame(None);
            let mut rows: Vec<_> = tree
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let row = node.label()?.strip_prefix("Review Audio Unit · ")?;
                    let top = node.bounds().unwrap().y0;
                    Some((top, row.to_owned(), !node.is_disabled()))
                })
                .collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            rows.into_iter()
                .map(|(_, row, enabled)| (row, enabled))
                .collect()
        }

        fn click(&mut self, label: &str) -> Option<RegisteredUnit> {
            let tree = self.frame(None);
            let mut nodes = tree.nodes.iter();
            let target = nodes.find(|(_, node)| node.label().is_some_and(|l| l.contains(label)));
            let press = ActionRequest {
                action: Action::Click,
                target: target.unwrap().0,
                data: None,
            };
            self.frame(Some(egui::Event::AccessKitActionRequest(press)));
            self.picked.take()
        }

        fn finish(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(30);
            while self.list.pending.is_some() {
                assert!(Instant::now() < deadline);
                self.frame(None);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn f0033_the_settings_list_every_unit_and_offer_a_review_where_one_is_possible() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut screen = Screen {
            ctx,
            list: List::default(),
            can_review: true,
            picked: None,
        };
        assert_eq!(screen.rows(), [], "nothing shows before a search");

        let delay = unit("delay", "Apple", "aufx:dely", UnitSource::System);
        let gain = UnitSource::Bundle("/Library/Gain.component".into());
        let units = vec![
            unit("Wave", "Demo", "aumu:WAVE", UnitSource::Extension),
            delay.clone(),
            unit("Lost", "", "aufx:LOST", UnitSource::Unknown),
            unit("Gain", "Demo", "aufx:GAIN", gain.clone()),
        ];
        screen.list.search(move || Ok(units));
        screen.finish();
        let row = |text: &str, enabled| (text.to_owned(), enabled);
        assert_eq!(
            screen.rows(),
            [
                row("delay · Apple · Effect", true),
                row("Gain · Demo · Effect", true),
                row("Lost · Unknown vendor · Effect", false),
                row("Wave · Demo · Instrument · AUv3", true),
            ]
        );
        assert_eq!(screen.click("delay"), Some(delay));
        assert_eq!(screen.click("Gain").unwrap().source, gain);
        assert_eq!(screen.click("Lost"), None);

        screen.list.filter = " DEMO".into();
        let names: Vec<_> = screen.rows().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            ["Gain · Demo · Effect", "Wave · Demo · Instrument · AUv3"]
        );
        screen.can_review = false;
        assert!(screen.rows().iter().all(|(_, enabled)| !enabled));

        screen.list.search(|| Err("no scanner".into()));
        screen.finish();
        assert_eq!(screen.rows(), []);
        let tree = screen.frame(None);
        let mut nodes = tree.nodes.iter();
        assert!(nodes.any(|(_, node)| [node.label(), node.value()].contains(&Some(FAILED))));
    }
}
