// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Sf2PresetPicker.cs and MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;

use ndms_instruments::mosaic_sfz::{SfzSummary, convert_sfz};
use ndms_instruments::soundfont::{
    MAX_SF2_INPUT_BYTES, Sf2Preset, Sf2PresetSelector, prepare_mosaic_soundfont, soundfont_presets,
};
use ndms_mcp::SfzSamples;
use ndms_project::PreparedAudio;
use ndms_session::MosaicSample;

use super::*;

#[derive(Clone, Default)]
pub(super) enum Choice {
    #[default]
    Default,
    Preset(usize),
    Restore(Option<usize>, (u16, u16)),
    Articulation(BTreeMap<u8, u8>, Scope),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    SelectedFiles,
    Library,
}

impl Choice {
    pub fn library(path: &Path) -> Self {
        if extension(path, "sfz") {
            Self::Articulation(BTreeMap::new(), Scope::Library)
        } else {
            Self::Default
        }
    }
}

struct Controller {
    number: u8,
    value: u8,
    title: String,
    ranges: Vec<(u8, u8)>,
}

impl Controller {
    fn label(&self, (lo, hi): (u8, u8)) -> String {
        format!("{} {lo}–{hi}", self.title)
    }

    fn active_range(&self) -> Option<(u8, u8)> {
        self.ranges
            .iter()
            .copied()
            .filter(|&(lo, hi)| (lo..=hi).contains(&self.value))
            .min_by_key(|&(lo, hi)| (self.value - lo, hi - lo))
    }

    fn current(&self) -> String {
        self.active_range()
            .map(|range| self.label(range))
            .unwrap_or_else(|| format!("cc{}={}", self.number, self.value))
    }
}

enum Menu {
    SoundFont {
        presets: Vec<Sf2Preset>,
        current: usize,
    },
    Sfz {
        controllers: Vec<Controller>,
        values: BTreeMap<u8, u8>,
        scope: Scope,
    },
}

pub(super) struct Picker {
    pub paths: Vec<PathBuf>,
    id: u64,
    menu: Menu,
}

impl Picker {
    fn new(paths: &[PathBuf], menu: Menu) -> Arc<Self> {
        Arc::new(Self {
            paths: paths.to_vec(),
            id: RandomState::new().hash_one(paths),
            menu,
        })
    }

    pub fn add_dependencies(&self, ui: &mut Ui) -> Option<Vec<PathBuf>> {
        let source = self.paths.iter().find(|p| extension(p, "sfz"))?;
        if !ui.button("Add samples or includes…").clicked() {
            return None;
        }
        let mut paths = self.paths.clone();
        let files = crate::chooser::FileDialog::new()
            .set_directory(source.parent()?)
            .set_title("Choose SFZ dependencies")
            .pick_files()?;
        for file in files {
            if !paths.contains(&file) {
                paths.push(file);
            }
        }
        Some(paths)
    }

    pub fn choice(&self) -> Choice {
        match &self.menu {
            Menu::SoundFont { presets, current } => Choice::Preset(presets[*current].index),
            Menu::Sfz { values, scope, .. } => Choice::Articulation(values.clone(), *scope),
        }
    }

    fn label(&self) -> String {
        match &self.menu {
            Menu::SoundFont { presets, current } => presets[*current].label(),
            Menu::Sfz { controllers, .. } => controllers
                .iter()
                .map(Controller::current)
                .collect::<Vec<_>>()
                .join(" · "),
        }
    }

    pub fn show(&self, ui: &mut Ui, pending: Option<&Choice>) -> Option<Choice> {
        match &self.menu {
            Menu::SoundFont { presets, current } => {
                let current = match pending {
                    Some(Choice::Preset(index)) => presets
                        .iter()
                        .position(|p| p.index == *index)
                        .unwrap_or(*current),
                    _ => *current,
                };
                let label = presets[current].label();
                if presets.len() == 1 {
                    ui.add(egui::Label::new(label).truncate());
                    return None;
                }
                ui.horizontal_wrapped(|ui| {
                    let mut selected = current;
                    if ui
                        .small_button("‹")
                        .on_hover_text("Previous preset")
                        .clicked()
                    {
                        selected = (selected + presets.len() - 1) % presets.len();
                    }
                    let id = ui.make_persistent_id("sf2-search");
                    let popup = egui::ComboBox::from_id_salt("sf2-preset")
                        .selected_text(label)
                        .width((ui.available_width() - 28.).clamp(80., 230.))
                        .truncate()
                        .height(320.)
                        .show_ui(ui, |ui| {
                            let mut query = String::new();
                            let mut enter = false;
                            if presets.len() >= 17 {
                                query = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut query)
                                        .hint_text("Search presets")
                                        .desired_width(180.)
                                        .char_limit(100),
                                );
                                enter = response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                response.request_focus();
                                ui.data_mut(|d| d.insert_temp(id, query.clone()));
                            }
                            let filter = query.trim().to_lowercase();
                            let mut found = false;
                            for (i, preset) in presets.iter().enumerate() {
                                let text = preset.label();
                                if !filter.is_empty() && !text.to_lowercase().contains(&filter) {
                                    continue;
                                }
                                if (enter && !found)
                                    || ui.selectable_label(current == i, text).clicked()
                                {
                                    selected = i;
                                    ui.close();
                                    break;
                                }
                                found = true;
                            }
                            if !found && !enter {
                                ui.label("No matching presets");
                            }
                        });
                    if popup.inner.is_none() {
                        ui.data_mut(|d| d.remove::<String>(id));
                    }
                    if ui.small_button("›").on_hover_text("Next preset").clicked() {
                        selected = (selected + 1) % presets.len();
                    }
                    (selected != current).then(|| Choice::Preset(presets[selected].index))
                })
                .inner
            }
            Menu::Sfz {
                controllers,
                values,
                scope,
            } => {
                let mut choice = None;
                for cc in controllers {
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt(("sfz-articulation", cc.number))
                            .selected_text(cc.current())
                            .width((ui.available_width() - 72.).clamp(80., 230.))
                            .truncate()
                            .show_ui(ui, |ui| {
                                let selected = cc.active_range();
                                for &(lo, hi) in &cc.ranges {
                                    let active = selected == Some((lo, hi));
                                    if ui.selectable_label(active, cc.label((lo, hi))).clicked()
                                        && cc.value != lo
                                    {
                                        let mut next = values.clone();
                                        next.insert(cc.number, lo);
                                        choice = Some(Choice::Articulation(next, *scope));
                                    }
                                }
                            });
                        ui.small(format!("cc{}={}", cc.number, cc.value));
                    });
                }
                choice
            }
        }
    }

    pub fn remember(self: &Arc<Self>, ctx: &egui::Context, generation: u64) {
        ctx.data_mut(|d| {
            let recent = d.get_temp_mut_or_default::<VecDeque<(u64, Arc<Picker>)>>(egui::Id::new(
                "mosaic-catalogs",
            ));
            recent.push_front((generation, self.clone()));
            recent.truncate(16);
        });
    }

    pub fn recall(ctx: &egui::Context, generation: u64, id: u64) -> Option<Arc<Self>> {
        ctx.data_mut(|d| {
            let recent = d.get_temp_mut_or_default::<VecDeque<(u64, Arc<Picker>)>>(egui::Id::new(
                "mosaic-catalogs",
            ));
            recent
                .iter()
                .find(|(g, picker)| *g == generation && picker.id == id)
                .map(|(_, picker)| picker.clone())
        })
    }

    fn stage(
        &self,
        mut program: String,
        samples: Vec<impl Into<MosaicSample>>,
        parameters: Vec<(&'static str, f32)>,
        skipped: usize,
        missing: &[String],
    ) -> Result<Prepared, String> {
        if let Some(end) = program
            .find("\nreport ")
            .and_then(|start| program[start + 1..].find('\n').map(|n| start + 1 + n))
        {
            let label = self
                .label()
                .replace('%', "%25")
                .replace(' ', "%20")
                .replace('\n', "%0A")
                .replace('\r', "%0D")
                .replace('\t', "%09");
            program.insert_str(end, &format!(" catalog={} label={label}", self.id));
        }
        let layout = MosaicLayout::read(&program).map_err(|e| e.to_string())?;
        let mut summary = format!("Ready · {} zones · {skipped} skipped", layout.zones.len());
        if !missing.is_empty() {
            const SHOWN: usize = 8;
            write!(
                summary,
                "\nMissing · {} · {}{}",
                missing.len(),
                missing[..missing.len().min(SHOWN)].join(", "),
                if missing.len() > SHOWN { ", …" } else { "" }
            )
            .unwrap();
        }
        if let Some(info) = layout.import
            && !info.ignored.is_empty()
        {
            summary.push_str("\nIgnored · ");
            summary.push_str(&ignored(&info.ignored));
        }
        let preset = PreparedFactoryMosaicPreset::from_import(program, samples, parameters)
            .map_err(|e| e.to_string())?;
        Ok((preset, summary))
    }
}

pub(super) fn ignored(items: &[(String, usize)]) -> String {
    items
        .iter()
        .take(16)
        .map(|(name, count)| format!("{name} ({count})"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn read_file(file: File, limit: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > limit {
        return Err("Mosaic input exceeds the file size limit.".into());
    }
    Ok(data)
}

pub(super) fn prepare(
    paths: &[PathBuf],
    source: &Path,
    choice: Choice,
    cancelled: impl Fn() -> bool,
    mut update: impl FnMut(Update),
) -> Result<Prepared, String> {
    let file = open(source).map_err(|e| e.to_string())?;
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid Mosaic file name")?;
    let check = || {
        if cancelled() {
            Err("Mosaic import cancelled")
        } else {
            Ok(())
        }
    };
    if extension(source, "sf2") {
        if paths.len() != 1 {
            return Err("Select one SoundFont at a time.".into());
        }
        let bytes = read_file(file, MAX_SF2_INPUT_BYTES)?;
        check()?;
        let presets = soundfont_presets(std::io::Cursor::new(&bytes)).map_err(|e| e.to_string())?;
        let current = match choice {
            Choice::Default => 0,
            Choice::Preset(index) => presets
                .iter()
                .position(|p| p.index == index)
                .ok_or("The selected preset no longer exists.")?,
            Choice::Restore(index, address) => index
                .and_then(|index| presets.iter().position(|p| p.index == index))
                .or_else(|| presets.iter().position(|p| (p.bank, p.program) == address))
                .ok_or("The saved preset no longer exists.")?,
            _ => return Err("Choose an SFZ for this articulation.".into()),
        };
        let index = presets[current].index;
        let picker = Picker::new(paths, Menu::SoundFont { presets, current });
        update(Update::Picker(picker.clone()));
        update(Update::Read(1, bytes.len() as u64));
        check()?;
        let import = prepare_mosaic_soundfont(&bytes, name, Sf2PresetSelector::Index(index))
            .map_err(|e| e.to_string())?;
        let mut samples = Vec::new();
        for audio in import.samples {
            check()?;
            samples.push(PreparedAudio::stage(Arc::new(audio), 1).map_err(|e| e.to_string())?);
        }
        return picker.stage(
            import.program,
            samples,
            import.parameter_overrides,
            import.report.missing,
            &[],
        );
    }
    let (controllers, scope) = match choice {
        Choice::Default => (BTreeMap::new(), Scope::SelectedFiles),
        Choice::Articulation(values, scope) => (values, scope),
        _ => return Err("Choose a SoundFont for this preset.".into()),
    };
    let root = source.parent().ok_or("Invalid instrument path")?;
    let mut dependencies = BTreeMap::new();
    let mut unique_names = BTreeMap::new();
    for path in paths.iter().filter(|p| *p != source) {
        let name = path
            .strip_prefix(root)
            .ok()
            .and_then(|p| p.to_str())
            .ok_or("Choose the SFZ and its dependencies from the same folder.")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        unique_names
            .entry(name.to_lowercase())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(path));
        dependencies.insert(name, path);
    }
    let mut opened = BTreeSet::new();
    let mut bytes = file.metadata().map_err(|e| e.to_string())?.len();
    let mut absent = Vec::new();
    // Nota counts what it cannot find and imports the rest (SfzImporter.cs 180).
    let mut dependency = |name: &str,
                          absent: &mut Vec<String>,
                          update: &mut dyn FnMut(Update)|
     -> Result<Option<File>, String> {
        check()?;
        let found = dependencies
            .get(name)
            .copied()
            .or_else(|| unique_names.get(&name.to_lowercase()).copied().flatten())
            .cloned()
            .or_else(|| {
                let path = Path::new(name);
                (scope == Scope::Library
                    && ["inc", "sfz", "wav", "flac", "mp3"]
                        .iter()
                        .any(|ext| extension(path, ext))
                    && path
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_))))
                .then(|| root.join(path))
            })
            .and_then(|path| Some((open(&path).ok()?, path)));
        let Some((file, path)) = found else {
            absent.push(name.to_owned());
            return Ok(None);
        };
        if opened.insert(path) {
            bytes = bytes.saturating_add(file.metadata().map_err(|e| e.to_string())?.len());
            update(Update::Read(opened.len() + 1, bytes));
        }
        Ok(Some(file))
    };
    let mut remaining = 4 * 1024 * 1024;
    let mut read_text = |file| -> Result<String, String> {
        let data = read_file(file, remaining)?;
        remaining -= data.len();
        let text = String::from_utf8(data).map_err(|_| "SFZ source must use UTF-8 text.")?;
        Ok(text.trim_start_matches('\u{feff}').to_owned())
    };
    let text = read_text(file)?;
    update(Update::Read(1, text.len() as u64));
    let mut error = None;
    let mut includes = BTreeMap::new();
    let import = convert_sfz(
        name,
        &text,
        &controllers,
        |path| {
            let body = match dependency(path, &mut absent, &mut update) {
                Ok(Some(file)) => read_text(file).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            };
            let body = body.unwrap_or_else(|e| {
                error = Some(e);
                None
            });
            includes.insert(path.to_owned(), body.clone());
            body
        },
        |name| Some(name.to_owned()),
    )
    .map_err(|e| e.to_string())?;
    let SfzSummary {
        cc_state,
        cc_labels,
        cc_ranges,
        ..
    } = import.summary;
    let selected = controllers;
    let controllers = cc_ranges
        .into_iter()
        .filter(|(_, ranges)| ranges.len() > 1)
        .map(|(number, ranges)| Controller {
            number,
            value: cc_state[&number],
            title: cc_labels
                .get(&number)
                .cloned()
                .unwrap_or_else(|| format!("cc{number}")),
            ranges: ranges.into_iter().collect(),
        })
        .collect();
    let picker = Picker::new(
        paths,
        Menu::Sfz {
            controllers,
            values: cc_state,
            scope,
        },
    );
    update(Update::Picker(picker.clone()));
    if let Some(e) = error {
        return Err(e);
    }
    update(Update::Remaining(import.sample_paths.len()));
    let mut samples = SfzSamples::default();
    let import = convert_sfz(
        name,
        &text,
        &selected,
        |path| includes.get(path).cloned().flatten(),
        |path| {
            if error.is_some() {
                return None;
            }
            let added = match dependency(path, &mut absent, &mut update) {
                Ok(Some(file)) => samples
                    .add(file, &cancelled)
                    .map_err(str::to_owned)
                    .inspect(|&readable| {
                        if !readable {
                            absent.push(path.to_owned());
                        }
                    }),
                Ok(None) => Ok(false),
                Err(e) => Err(e),
            };
            added
                .unwrap_or_else(|e| {
                    error = Some(e);
                    false
                })
                .then(|| path.to_owned())
        },
    )
    .map_err(|e| e.to_string())?;
    if let Some(e) = error {
        return Err(e);
    }
    check()?;
    if import.summary.imported == 0
        && let Some(name) = absent.first()
    {
        return Err(format!("Select the referenced file · {name}"));
    }
    picker.stage(
        import.program,
        samples.into_files(),
        import.parameter_overrides,
        import.summary.missing + import.summary.generators,
        &absent,
    )
}
