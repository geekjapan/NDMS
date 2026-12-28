// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_session::{
    Command, CvDevice, CvEdit, CvInput, CvOwner, CvParameter, CvRouteRef, CvRouteSource,
    ProjectSession, TrackId,
};

use super::model::{CvLink, Graph, Jack, Node, NodeId, Port};
use super::{Language, StudioInput};

#[derive(Clone, Copy)]
pub(super) enum Patch {
    From(CvRouteSource),
    Reconnect(CvRouteRef),
}

impl Patch {
    pub(super) fn accepts(self, graph: &Graph, to: Port) -> bool {
        if to.1 == Jack::Cv {
            return graph.cv_devices.contains_key(&to.0);
        }
        let (
            Some((owner, target, _)),
            Self::From(CvRouteSource::Modulator {
                owner: source_owner,
                id,
            }),
        ) = (input_port(to), self)
        else {
            return false;
        };
        source_owner == owner && target != id
    }
}

pub(super) fn source_patch(from: Port) -> Option<Patch> {
    let (NodeId::Modulator(track, id), Jack::Cv) = from else {
        return None;
    };
    Some(Patch::From(CvRouteSource::Modulator {
        owner: owner(track),
        id,
    }))
}

fn owner(track: Option<TrackId>) -> CvOwner {
    track.map_or(CvOwner::Master, |track| CvOwner::Track { track })
}

fn input_port((node, jack): Port) -> Option<(CvOwner, i32, CvInput)> {
    let NodeId::Modulator(track, id) = node else {
        return None;
    };
    let port = match jack {
        Jack::CvA => CvInput::A,
        Jack::CvB => CvInput::B,
        _ => return None,
    };
    Some((owner(track), id, port))
}

#[derive(Clone, Copy)]
enum Pick {
    Source,
    Target(Patch),
}

struct Picker {
    pick: Pick,
    device: CvDevice,
    title: String,
    query: String,
    selected: usize,
    started: bool,
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) patch: Option<Patch>,
    picker: Option<Picker>,
}

impl Editor {
    pub(super) fn accepts(&self, graph: &Graph, to: Port) -> bool {
        self.patch.is_some_and(|patch| patch.accepts(graph, to))
    }

    fn pick(&mut self, title: &str, device: CvDevice, pick: Pick) {
        self.patch = None;
        self.picker = Some(Picker {
            pick,
            device,
            title: title.to_owned(),
            query: String::new(),
            selected: 0,
            started: false,
        });
    }

    pub(super) fn pick_source(&mut self, node: &Node, device: CvDevice) {
        self.pick(&node.title, device, Pick::Source);
    }

    pub(super) fn drop(
        &mut self,
        graph: &Graph,
        session: &ProjectSession,
        patch: Patch,
        to: Port,
        input: &mut StudioInput,
    ) {
        self.patch = None;
        if !patch.accepts(graph, to) {
            return;
        }
        if let Some((owner, target, port)) = input_port(to)
            && let Patch::From(CvRouteSource::Modulator { id, .. }) = patch
            && let Some(expected) = session.cv_input(owner, target, port)
        {
            push(
                input,
                CvEdit::SetInput {
                    owner,
                    target,
                    port,
                    expected,
                    source: Some(id),
                },
            );
        } else if let Some(&device) = graph.cv_devices.get(&to.0)
            && let Some(node) = graph.nodes.iter().find(|node| node.id == to.0)
        {
            self.pick(&node.title, device, Pick::Target(patch));
        }
    }

    pub(super) fn inspect_route(
        &mut self,
        ui: &mut Ui,
        language: Language,
        link: CvLink,
        input: &mut StudioInput,
    ) {
        let route = CvRouteRef {
            owner: link.owner,
            index: link.index,
            expected: link.identity,
        };
        let [mode, add, multiply, replace, reconnect, remove] = match language {
            Language::English => [
                "CV mode",
                "Add",
                "Multiply",
                "Override",
                "Reconnect CV",
                "Remove CV",
            ],
            Language::Japanese => [
                "CV モード",
                "加算",
                "乗算",
                "上書き",
                "CV を再接続",
                "CV を削除",
            ],
        };
        let modes = [add, multiply, replace];
        egui::ComboBox::from_id_salt("cv-mode")
            .selected_text(modes[link.mode as usize])
            .show_ui(ui, |ui| {
                ui.label(mode);
                for (index, mode) in modes.into_iter().enumerate() {
                    if ui
                        .selectable_label(index == link.mode as usize, mode)
                        .clicked()
                    {
                        push(
                            input,
                            CvEdit::SetMode {
                                route,
                                mode: index as u8,
                            },
                        );
                    }
                }
            });
        ui.horizontal_wrapped(|ui| {
            if ui.button(reconnect).clicked() {
                self.patch = Some(Patch::Reconnect(route));
                ui.close();
            }
            if ui.button(remove).clicked() {
                push(input, CvEdit::Remove { route });
                ui.close();
            }
        });
    }

    pub(super) fn show_status(&self, ui: &mut Ui, language: Language) {
        if let Some(patch) = self.patch {
            let label = match (language, patch) {
                (Language::English, Patch::From(_)) => "Choose a CV input",
                (Language::English, Patch::Reconnect(_)) => "Choose a new CV parameter input",
                (Language::Japanese, Patch::From(_)) => "CV 入力を選択",
                (Language::Japanese, Patch::Reconnect(_)) => "再接続先の CV 入力を選択",
            };
            ui.label(label);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        language: Language,
        input: &mut StudioInput,
    ) {
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape {
            self.patch = None;
            self.picker = None;
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        let [source, target, filter] = match language {
            Language::English => [
                "CV source parameter",
                "CV target parameter",
                "Filter parameters",
            ],
            Language::Japanese => [
                "CV 送信元パラメーター",
                "CV 接続先パラメーター",
                "パラメーターを絞り込む",
            ],
        };
        let title = match picker.pick {
            Pick::Source => source,
            Pick::Target(_) => target,
        };
        let mut open = true;
        let mut chosen = None;
        egui::Window::new(title)
            .id(ui.id().with("cv-parameter-picker"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(&picker.title);
                let label = ui.label(filter);
                let search = ui
                    .text_edit_singleline(&mut picker.query)
                    .labelled_by(label.id);
                if !picker.started {
                    search.request_focus();
                    picker.started = true;
                }
                if search.changed() {
                    picker.selected = 0;
                }
                let query = picker.query.trim().to_lowercase();
                let parameters = session
                    .cv_parameters(picker.device)
                    .filter(|(_, info)| info.name.to_lowercase().contains(&query))
                    .collect::<Vec<_>>();
                let move_selection = ui.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        1
                    } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                        -1
                    } else {
                        0
                    }
                });
                let previous_selection = picker.selected;
                picker.selected = picker
                    .selected
                    .saturating_add_signed(move_selection)
                    .min(parameters.len().saturating_sub(1));
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                    && let Some(&(parameter, _)) = parameters.get(picker.selected)
                {
                    chosen = Some(parameter);
                }
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (index, &(parameter, info)) in parameters.iter().enumerate() {
                            let response = ui
                                .push_id(parameter, |ui| {
                                    ui.selectable_label(index == picker.selected, info.name)
                                })
                                .inner;
                            if index == picker.selected && previous_selection != picker.selected {
                                response.scroll_to_me(None);
                            }
                            if response.clicked() {
                                chosen = Some(parameter);
                            }
                        }
                    });
            });
        if let Some(parameter) = chosen {
            let endpoint = CvParameter {
                device: picker.device,
                parameter,
            };
            match picker.pick {
                Pick::Source => {
                    self.patch = Some(Patch::From(CvRouteSource::Parameter { endpoint }))
                }
                Pick::Target(Patch::From(source)) => push(
                    input,
                    CvEdit::Connect {
                        source,
                        target: endpoint,
                    },
                ),
                Pick::Target(Patch::Reconnect(route)) => push(
                    input,
                    CvEdit::Reconnect {
                        route,
                        target: endpoint,
                    },
                ),
            }
        }
        if !open || chosen.is_some() {
            self.picker = None;
        }
    }
}

pub(super) fn inspect_input(
    ui: &mut Ui,
    session: &ProjectSession,
    graph: &Graph,
    to: Port,
    language: Language,
    input: &mut StudioInput,
) {
    let Some((owner, target, port)) = input_port(to) else {
        return;
    };
    let Some(Some(expected)) = session.cv_input(owner, target, port) else {
        return;
    };
    if let Some(wire) = graph.wires.iter().find(|wire| wire.to == to)
        && let Some(node) = graph.nodes.iter().find(|node| node.id == wire.from.0)
    {
        ui.label(node.title.as_str());
    }
    let remove = match language {
        Language::English => "Remove CV",
        Language::Japanese => "CV を削除",
    };
    if ui.button(remove).clicked() {
        push(
            input,
            CvEdit::SetInput {
                owner,
                target,
                port,
                expected: Some(expected),
                source: None,
            },
        );
        ui.close();
    }
}

fn push(input: &mut StudioInput, edit: CvEdit) {
    input.commands.push(Command::EditCv { edit });
}
