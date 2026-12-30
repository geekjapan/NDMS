// SPDX-License-Identifier: AGPL-3.0-only
// The items follow Nota ModularView.cs:1253-1325 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! What the menu of a parameter adds on a card in the track diagram: modulate it, edit its
//! cable or remove that cable. An instrument's menu has none of these (ModularView.cs:919).

use std::sync::Arc;

use eframe::egui::{self, Id, RichText, Ui};
use ndms_session::{
    AutomationTarget, CvDevice, CvParameter, CvRouteSource, DeviceId, ProjectSession, TrackId,
};

use super::model::{Graph, Jack, NodeId};
use super::{Strip, cv};
use crate::studio::cv::CvPort;
use crate::{settings::Language, theme};

/// What the menus name. The graph keeps it until the song changes.
#[derive(Default)]
pub(super) struct Names {
    modulators: Vec<(Option<TrackId>, i32, String)>,
    links: Vec<(CvParameter, Option<TrackId>, String)>,
    /// The channels with an effect whose parameters a cable can start from.
    parameters: Vec<Option<TrackId>>,
    tracks: Vec<(Option<TrackId>, String)>,
}

impl Names {
    pub(super) fn of(graph: &Graph, strips: &[Strip<'_>]) -> Self {
        let mut names = Self {
            tracks: strips
                .iter()
                .map(|strip| (Some(strip.id), strip.name.clone()))
                .chain([(None, "Master".to_owned())])
                .collect(),
            ..Self::default()
        };
        for node in &graph.nodes {
            match node.id {
                NodeId::Modulator(track, id) => {
                    names.modulators.push((track, id, node.title.clone()));
                }
                NodeId::Device(_) | NodeId::MasterDevice(_)
                    if node.outputs.contains(&Jack::Cv)
                        && !names.parameters.contains(&node.owner) =>
                {
                    names.parameters.push(node.owner);
                }
                _ => {}
            }
        }
        for wire in &graph.wires {
            if let Some(link) = &wire.cv
                && let Some(node) = graph.nodes.iter().find(|node| node.id == wire.from.0)
            {
                let source = link.source_name(node);
                names
                    .links
                    .push((link.identity.target(), node.owner, source));
            }
        }
        names
    }

    fn track(&self, track: Option<TrackId>) -> &str {
        self.tracks
            .iter()
            .find(|(id, _)| *id == track)
            .map_or("", |(_, name)| name)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Choice {
    Connect(CvRouteSource),
    FromParameter,
    Edit,
    Remove,
}

/// The card that is being drawn. The menus of its controls find it in the memory of egui.
#[derive(Clone)]
pub(super) struct Card {
    pub(super) names: Arc<Names>,
    pub(super) track: TrackId,
    pub(super) id: DeviceId,
    pub(super) device: CvDevice,
    /// What a running plug-in offers.
    pub(super) ports: Option<Arc<[CvPort]>>,
    pub(super) language: Language,
}

type Open = (Card, Option<(usize, Choice)>);

fn open(ui: &Ui) -> Option<Card> {
    let open = ui.data(|data| data.get_temp::<Option<Open>>(key()).flatten());
    open.map(|(card, _)| card)
}

impl Card {
    fn link(&self, parameter: usize) -> Option<&(CvParameter, Option<TrackId>, String)> {
        let target = CvParameter {
            device: self.device,
            parameter,
        };
        self.names.links.iter().find(|(to, ..)| *to == target)
    }
}

fn key() -> Id {
    Id::new("modular-modulate-menu")
}

/// Draws a card. Returns the parameter and what the user chose for it.
pub(super) fn around<R>(
    ui: &mut Ui,
    card: Option<Card>,
    draw: impl FnOnce(&mut Ui) -> R,
) -> (R, Option<(usize, Choice)>) {
    let open: Option<Open> = card.map(|card| (card, None));
    ui.data_mut(|data| data.insert_temp(key(), open));
    let drawn = draw(ui);
    let open = ui.data_mut(|data| data.remove_temp::<Option<Open>>(key()).flatten());
    (drawn, open.and_then(|(_, choice)| choice))
}

/// The card and the parameter behind a built-in or Custom control, if CV can reach it.
fn find(ui: &Ui, session: &ProjectSession, target: AutomationTarget) -> Option<(Card, usize)> {
    let card = open(ui)?;
    let parameter = match (target, card.device) {
        (AutomationTarget::Device { device, param }, _) if device == card.id => param,
        (AutomationTarget::MasterDevice { index, param }, CvDevice::Master { index: slot, .. })
            if index == slot =>
        {
            param
        }
        _ => return None,
    };
    let offered = card.link(parameter).is_some()
        || session
            .cv_parameters(card.device)
            .any(|(index, _)| index == parameter);
    offered.then_some((card, parameter))
}

pub(crate) fn offers(ui: &Ui, session: &ProjectSession, target: AutomationTarget) -> bool {
    find(ui, session, target).is_some()
}

/// The items of a built-in or Custom control. Elsewhere than on such a card there are none.
pub(crate) fn items(ui: &mut Ui, session: &ProjectSession, target: AutomationTarget) {
    if let Some((card, parameter)) = find(ui, session, target) {
        show(ui, &card, parameter);
    }
}

/// The items of a control that a running plug-in offers at `parameter`.
pub(crate) fn plugin_items(ui: &mut Ui, device: DeviceId, parameter: usize) {
    if let Some(card) = open(ui)
        && device == card.id
        && (card.link(parameter).is_some()
            || (card.ports.iter().flat_map(|ports| ports.iter()))
                .any(|port| port.index == parameter))
    {
        show(ui, &card, parameter);
    }
}

fn show(ui: &mut Ui, card: &Card, parameter: usize) {
    let names = &card.names;
    let here = (card.track != TrackId::MASTER).then_some(card.track);
    let japanese = card.language == Language::Japanese;
    let choice = if let Some((_, owner, source)) = card.link(parameter) {
        ui.separator();
        let source = if *owner == here {
            source.clone()
        } else {
            format!("{source} ({})", names.track(*owner))
        };
        let [edit, remove] = if japanese {
            ["変調を編集", "変調を外す"]
        } else {
            ["Edit modulation", "Remove modulation"]
        };
        let edit = ui.button(format!("{edit} · {source}…")).clicked();
        ui.separator();
        let remove = RichText::new(remove).color(theme::color(theme::DANGER));
        if ui.button(remove).clicked() {
            Some(Choice::Remove)
        } else {
            edit.then_some(Choice::Edit)
        }
    } else {
        ui.separator();
        sources(ui, names, here, japanese)
    };
    if let Some(choice) = choice {
        ui.data_mut(|data| {
            data.insert_temp::<Option<Open>>(key(), Some((card.clone(), Some((parameter, choice)))))
        });
        ui.close();
    }
}

fn sources(ui: &mut Ui, names: &Names, here: Option<TrackId>, japanese: bool) -> Option<Choice> {
    let with = |title: &str| {
        if japanese {
            format!("{title} で変調")
        } else {
            format!("Modulate with {title}")
        }
    };
    let connect = |track, id| {
        Choice::Connect(CvRouteSource::Modulator {
            owner: cv::owner(track),
            id,
        })
    };
    let mut choice = None;
    let mut empty = true;
    for (track, id, title) in &names.modulators {
        if *track == here {
            empty = false;
            if ui.button(with(title)).clicked() {
                choice = Some(connect(*track, *id));
            }
        }
    }
    if names.parameters.contains(&here) {
        empty = false;
        let label = if japanese {
            "パラメーターで変調…"
        } else {
            "Modulate from a parameter…"
        };
        if ui.button(label).clicked() {
            choice = Some(Choice::FromParameter);
        }
    }
    if names.modulators.iter().any(|(track, ..)| *track != here) {
        empty = false;
        let label = if japanese {
            "別のトラックから変調"
        } else {
            "Modulate from another track"
        };
        let other = ui.menu_button(label, |ui| {
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    let mut choice = None;
                    let mut group = None;
                    for (track, id, title) in &names.modulators {
                        if *track == here {
                            continue;
                        }
                        if group.replace(*track) != Some(*track) {
                            ui.strong(names.track(*track));
                        }
                        ui.push_id((track, id), |ui| {
                            if ui.button(title).clicked() {
                                choice = Some(connect(*track, *id));
                            }
                        });
                    }
                    choice
                })
                .inner
        });
        choice = other.inner.flatten().or(choice);
    }
    if empty {
        let label = if japanese {
            "先に LFO を追加してください"
        } else {
            "Add an LFO first"
        };
        ui.add_enabled(false, egui::Button::new(label));
    }
    choice
}
