// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_session::{
    Command, CvDevice, CvEdit, CvInput, CvOwner, CvParameter, CvRouteRef, CvRouteSource,
    ProjectSession, TrackId,
};

use super::model::{CvLink, Graph, Jack, Node, NodeId, Port, Wire};
use super::{Language, Strip, StudioInput};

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

fn source_patch(from: Port) -> Option<Patch> {
    let (NodeId::Modulator(track, id), Jack::Cv) = from else {
        return None;
    };
    Some(Patch::From(CvRouteSource::Modulator {
        owner: owner(track),
        id,
    }))
}

pub(super) fn direct_parameter(
    graph: &Graph,
    session: &ProjectSession,
    from: Port,
    node: NodeId,
    parameter: usize,
) -> Option<Command> {
    let Patch::From(source) = source_patch(from)? else {
        return None;
    };
    let &device = graph.cv_devices.get(&node)?;
    session
        .cv_parameters(device)
        .any(|(index, _)| index == parameter)
        .then_some(Command::EditCv {
            edit: CvEdit::Connect {
                source,
                target: CvParameter { device, parameter },
            },
        })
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
    Source(Option<NodeId>),
    Target(Patch),
}

struct Picker {
    pick: Pick,
    devices: Vec<(CvDevice, Option<String>)>,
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
            devices: vec![(device, None)],
            title: title.to_owned(),
            query: String::new(),
            selected: 0,
            started: false,
        });
    }

    pub(super) fn drop_track(&mut self, graph: &Graph, from: Port, strip: &super::Strip<'_>) {
        let Some(patch) = source_patch(from) else {
            return;
        };
        let devices = graph
            .nodes
            .iter()
            .filter(|node| node.owner == Some(strip.id))
            .filter_map(|node| Some((*graph.cv_devices.get(&node.id)?, Some(node.title.clone()))))
            .collect();
        self.patch = None;
        self.picker = Some(Picker {
            pick: Pick::Target(patch),
            devices,
            title: strip.name.clone(),
            query: String::new(),
            selected: 0,
            started: false,
        });
    }

    pub(super) fn start(&mut self, graph: &Graph, node: &Node, from: Port) {
        if let Some(patch) = source_patch(from) {
            self.patch = Some(patch);
        } else if let Some(&device) = graph.cv_devices.get(&node.id) {
            self.pick(&node.title, device, Pick::Source(None));
        }
    }

    pub(super) fn accepts_drag(graph: &Graph, from: Port, to: Port) -> bool {
        source_patch(from).map_or_else(
            || {
                graph.cv_devices.contains_key(&from.0)
                    && to.1 == Jack::Cv
                    && graph.cv_devices.contains_key(&to.0)
            },
            |patch| patch.accepts(graph, to),
        )
    }

    pub(super) fn drop_drag(
        &mut self,
        graph: &Graph,
        session: &ProjectSession,
        from: Port,
        to: Port,
        input: &mut StudioInput,
    ) {
        if !Self::accepts_drag(graph, from, to) {
            return;
        }
        if let Some(patch) = source_patch(from) {
            self.drop(graph, session, patch, to, input);
        } else if let Some(node) = graph.nodes.iter().find(|node| node.id == from.0) {
            self.pick(
                &node.title,
                graph.cv_devices[&from.0],
                Pick::Source(Some(to.0)),
            );
        }
    }

    fn pick_target(&mut self, graph: &Graph, target: NodeId, patch: Patch) {
        if let Some(&device) = graph.cv_devices.get(&target)
            && let Some(node) = graph.nodes.iter().find(|node| node.id == target)
        {
            self.pick(&node.title, device, Pick::Target(patch));
        }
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
        } else {
            self.pick_target(graph, to.0, patch);
        }
    }

    pub(super) fn inspect_route(
        &mut self,
        ui: &mut Ui,
        language: Language,
        link: CvLink,
        reconnect: bool,
        input: &mut StudioInput,
    ) {
        let route = route(link);
        let [mode, add, multiply, replace, move_route, remove] = match language {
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
        let caption = ui.label(mode);
        crate::theme::menu::choices(ui, "cv-mode", modes[link.mode as usize], 160.0, |ui| {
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
        })
        .labelled_by(caption.id);
        ui.horizontal_wrapped(|ui| {
            if reconnect && ui.button(move_route).clicked() {
                self.patch = Some(Patch::Reconnect(route));
                ui.close();
            }
            if ui.button(remove).clicked() {
                push(input, CvEdit::Remove { route });
                ui.close();
            }
        });
    }

    /// One parameter route. Returns its source when the user asks to go there.
    pub(super) fn inspect_wire<'a>(
        &mut self,
        ui: &mut Ui,
        (graph, strips, wire): (&'a Graph, &[Strip<'_>], &Wire),
        reconnect: bool,
        language: Language,
        input: &mut StudioInput,
    ) -> Option<&'a Node> {
        let link = wire.cv?;
        let source = graph.nodes.iter().find(|node| node.id == wire.from.0)?;
        let name = match link.source {
            Some(parameter) => format!("{} · {parameter}", source.title),
            None => source.title.clone(),
        };
        let mut locate = false;
        ui.push_id((wire.from, link.index), |ui| {
            let caption = format!("{name} → {}", link.target);
            ui.label(&caption);
            if wire.from.0 != wire.to.0 {
                let owner = strips
                    .iter()
                    .find(|strip| Some(strip.id) == source.owner)
                    .map_or("Master", |strip| strip.name.as_str());
                let caption = match language {
                    Language::English => "Go to source",
                    Language::Japanese => "送信元へ移動",
                };
                if ui.button(format!("{caption} · {owner} / {name}")).clicked() {
                    locate = true;
                    ui.close();
                }
            }
            self.inspect_route(ui, language, link, reconnect, input);
            if let Some(depth) = crate::mixer::number(
                ui,
                link.depth,
                -1.0..=1.0,
                0.01,
                2,
                &format!("CV depth · {caption}"),
            ) {
                input.commands.push(Command::SetCvDepth {
                    owner: link.owner,
                    index: link.index,
                    expected: link.identity,
                    depth,
                });
            }
        });
        locate.then_some(source)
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
        graph: &Graph,
        session: &ProjectSession,
        language: Language,
        input: &mut StudioInput,
    ) {
        if (self.patch.is_some() || self.picker.is_some())
            && ui.ctx().memory(|m| m.top_modal_layer().is_none())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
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
            Pick::Source(_) => source,
            Pick::Target(_) => target,
        };
        let mut open = true;
        let mut chosen = None;
        egui::Window::new(title)
            .id(ui
                .id()
                .with(("cv-parameter-picker", title, session.stamp().revision)))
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
                let mut parameters = Vec::new();
                for (group, (device, _)) in picker.devices.iter().enumerate() {
                    let append = |(parameter, info): (usize, ndms_effects::ParameterInfo)| {
                        if query.is_empty() || info.name.to_lowercase().contains(&query) {
                            parameters.push((
                                group,
                                CvParameter {
                                    device: *device,
                                    parameter,
                                },
                                info.name,
                            ));
                        }
                    };
                    match picker.pick {
                        Pick::Source(_) => session.cv_source_parameters(*device).for_each(append),
                        Pick::Target(_) => session.cv_parameters(*device).for_each(append),
                    }
                }
                if parameters.is_empty() {
                    ui.label(match language {
                        Language::English => "No matching parameters",
                        Language::Japanese => "対象のパラメーターがありません",
                    });
                }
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
                    && let Some(&(_, parameter, _)) = parameters.get(picker.selected)
                {
                    chosen = Some(parameter);
                }
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let mut previous = None;
                        for (index, &(group, parameter, name)) in parameters.iter().enumerate() {
                            if previous.replace(group) != Some(group)
                                && let Some(title) = &picker.devices[group].1
                            {
                                ui.strong(title);
                            }
                            let response = ui
                                .push_id((group, parameter.parameter), |ui| {
                                    ui.selectable_label(index == picker.selected, name)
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
        if !open || chosen.is_some() {
            let picker = self.picker.take().expect("open CV picker");
            let Some(endpoint) = chosen.filter(|_| open) else {
                return;
            };
            match picker.pick {
                Pick::Source(target) => {
                    let patch = Patch::From(CvRouteSource::Parameter { endpoint });
                    if let Some(target) = target {
                        self.pick_target(graph, target, patch);
                        ui.ctx().request_repaint();
                    } else {
                        self.patch = Some(patch);
                    }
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
    }
}

fn route(link: CvLink) -> CvRouteRef {
    CvRouteRef {
        owner: link.owner,
        index: link.index,
        expected: link.identity,
    }
}

/// Removes a parameter route, or clears the math input at the end of the wire.
pub(super) fn remove(session: &ProjectSession, wire: &Wire, input: &mut StudioInput) {
    if let Some(link) = wire.cv {
        push(input, CvEdit::Remove { route: route(link) });
    } else {
        clear_input(session, wire.to, input);
    }
}

fn clear_input(session: &ProjectSession, to: Port, input: &mut StudioInput) {
    if let Some((owner, target, port)) = input_port(to)
        && let Some(Some(expected)) = session.cv_input(owner, target, port)
    {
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
    }
}

pub(super) fn inspect_input(
    ui: &mut Ui,
    session: &ProjectSession,
    graph: &Graph,
    (to, reconnect): (Port, bool),
    language: Language,
    input: &mut StudioInput,
) {
    let Some((owner, target, port)) = input_port(to) else {
        return;
    };
    let Some(expected @ Some(_)) = session.cv_input(owner, target, port) else {
        return;
    };
    let source = graph
        .wires
        .iter()
        .find(|wire| wire.to == to)
        .and_then(|wire| graph.nodes.iter().find(|node| node.id == wire.from.0));
    if reconnect {
        // Nota offers every other modulator of the track (ModularView.GlobalCv.cs 176-191).
        let caption = ui.label(language.text("CV source"));
        let current = source.map_or("", |node| node.title.as_str());
        crate::theme::menu::choices(ui, ("cv-source", to), current, 185.0, |ui| {
            for node in &graph.nodes {
                let NodeId::Modulator(track, id) = node.id else {
                    continue;
                };
                if self::owner(track) != owner || id == target {
                    continue;
                }
                let current = source.is_some_and(|source| source.id == node.id);
                if ui.selectable_label(current, &node.title).clicked() && !current {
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
                    ui.close();
                }
            }
        })
        .labelled_by(caption.id);
    } else if let Some(node) = source {
        ui.label(node.title.as_str());
    }
    let remove = match language {
        Language::English => "Remove CV",
        Language::Japanese => "CV を削除",
    };
    if ui.button(remove).clicked() {
        clear_input(session, to, input);
        ui.close();
    }
}

fn push(input: &mut StudioInput, edit: CvEdit) {
    input.commands.push(Command::EditCv { edit });
}
