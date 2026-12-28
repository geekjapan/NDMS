// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use eframe::egui;
use ndms_catalog::{Error, Installed, Store};
use ndms_mcp::ThemeDraft;

use super::{BUILT_IN_IDS, UserThemes, is_light};

#[derive(PartialEq)]
pub(crate) struct CatalogTheme {
    pub(crate) selector: String,
    pub(crate) draft: ThemeDraft,
    pub(crate) receipt: Installed,
}

#[derive(Default)]
pub(crate) struct CatalogThemes {
    store: Option<Store>,
    choices: Vec<CatalogTheme>,
    worker: Option<Receiver<Result<Vec<CatalogTheme>, Error>>>,
    reload: bool,
}

impl CatalogThemes {
    pub(crate) fn new(root: Option<&Path>) -> Self {
        Self {
            store: root.map(|root| Store::new(root.join("catalog"))),
            ..Self::default()
        }
    }

    pub(crate) fn refresh(&mut self, ctx: &egui::Context) {
        let Some(store) = self.store.clone() else {
            return;
        };
        if self.worker.is_some() {
            self.reload = true;
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        self.worker = Some(receiver);
        if thread::Builder::new()
            .name("ndms-appearance-catalog".into())
            .spawn(move || {
                let _ = sender.send(read_snapshot(&store));
                repaint.request_repaint();
            })
            .is_err()
        {
            ctx.request_repaint();
        }
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let choices = match worker.try_recv() {
            Ok(Ok(choices)) => choices,
            Ok(Err(Error::Busy)) => {
                self.worker = None;
                self.reload = false;
                self.refresh(ctx);
                return false;
            }
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => Vec::new(),
            Err(TryRecvError::Empty) => return false,
        };
        self.worker = None;
        if std::mem::take(&mut self.reload) {
            self.refresh(ctx);
            return false;
        }
        if choices == self.choices {
            return false;
        }
        self.choices = choices;
        true
    }

    pub(crate) fn visible<'a>(
        &'a self,
        manual: &'a UserThemes,
    ) -> impl Iterator<Item = &'a CatalogTheme> {
        self.choices.iter().filter(|theme| {
            !manual
                .choices
                .iter()
                .any(|local| local.id() == theme.draft.id())
        })
    }

    pub(crate) fn find<'a>(
        &'a self,
        manual: &'a UserThemes,
        selector: &str,
        light: bool,
    ) -> Option<&'a ThemeDraft> {
        self.visible(manual)
            .find(|theme| theme.selector == selector && is_light(&theme.draft) == light)
            .map(|theme| &theme.draft)
    }
}

fn read_snapshot(store: &Store) -> Result<Vec<CatalogTheme>, Error> {
    // Store bounds the receipt count and the size of each verified theme.
    let mut choices = Vec::new();
    for (receipt, text) in store.theme_snapshot()? {
        let id = receipt.key.id.as_str();
        if BUILT_IN_IDS.contains(&id)
            || receipt.author.trim().is_empty()
            || receipt.publisher_source.trim().is_empty()
            || [
                &receipt.author,
                &receipt.publisher_source,
                &receipt.attribution,
            ]
            .into_iter()
            .any(|field| field.len() > 4096)
        {
            continue;
        }
        let Ok(draft) = ThemeDraft::parse(&text) else {
            continue;
        };
        if draft.id() == id && draft.data()["name"].as_str() == Some(receipt.name.as_str()) {
            // Manifest IDs cannot contain a colon, so local files cannot claim this selection.
            choices.push(CatalogTheme {
                selector: format!("catalog:{id}"),
                draft,
                receipt,
            });
        }
    }
    choices.sort_unstable_by(|a, b| a.selector.cmp(&b.selector));
    Ok(choices)
}
