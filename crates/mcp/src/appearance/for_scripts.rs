// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AppearanceLook, AppearanceView, ThemeTemplates, theme_selection};
use crate::{Toolsets, host_request::HostPublications, local_catalog::LocalCatalogs, tools};

impl HostPublications {
    pub(crate) fn set_appearance_view(&mut self, view: Option<AppearanceView>) {
        if view.is_none() {
            self.user_theme_view = None;
        }
        if self.appearance_view != view {
            self.appearance_view = view;
            self.appearance_lease = Arc::default();
        }
    }

    pub(crate) fn set_theme_preview(&mut self, preview: Option<String>) {
        if self.theme_preview != preview {
            self.theme_preview = preview;
            self.appearance_lease = Arc::default();
        }
    }

    pub(crate) fn set_theme_templates(&mut self, templates: Option<Arc<ThemeTemplates>>) {
        let unchanged = match (&self.theme_templates, &templates) {
            (Some(current), Some(next)) => Arc::ptr_eq(current, next),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.theme_templates = templates;
            self.appearance_lease = Arc::default();
        }
    }
}

/// A handle to one live, public appearance view from the desktop owner.
pub struct ThemeReadPublication {
    owner: Weak<Mutex<LocalCatalogs>>,
    lease: Weak<()>,
}

impl ThemeReadPublication {
    pub(crate) fn capture(owner: &Arc<Mutex<LocalCatalogs>>) -> Option<Self> {
        let state = owner.lock().expect("MCP catalog lock");
        state.host.appearance_view?;
        if state.host.theme_preview.is_some() {
            return None;
        }
        Some(Self {
            owner: Arc::downgrade(owner),
            lease: Arc::downgrade(&state.host.appearance_lease),
        })
    }

    pub fn is_current(&self) -> bool {
        self.owner.upgrade().is_some_and(|owner| {
            let state = owner.lock().expect("MCP catalog lock");
            std::ptr::eq(
                self.lease.as_ptr(),
                Arc::as_ptr(&state.host.appearance_lease),
            )
        })
    }

    /// Return only the built-in appearance listing and palette templates.
    pub fn snapshot(&self) -> Result<String, String> {
        let changed = "The desktop appearance is no longer shared";
        let owner = self.owner.upgrade().ok_or(changed)?;
        let (view, templates) = {
            let state = owner.lock().expect("MCP catalog lock");
            if !std::ptr::eq(
                self.lease.as_ptr(),
                Arc::as_ptr(&state.host.appearance_lease),
            ) {
                return Err(changed.into());
            }
            (
                state.host.appearance_view.ok_or(changed)?,
                state.host.theme_templates.clone(),
            )
        };
        let files = templates
            .as_ref()
            .map(|templates| {
                let variants = |look: AppearanceLook| -> Result<[Value; 2], String> {
                    let id = look.theme_id();
                    Ok([
                        templates.file(&json!({"id":id,"look":"new"}))?,
                        templates.file(&json!({"id":id,"look":"classic"}))?,
                    ])
                };
                Ok::<_, String>([
                    variants(AppearanceLook::New)?,
                    variants(AppearanceLook::Classic)?,
                ])
            })
            .transpose()?;
        let snapshot = ThemeReadSnapshot {
            listing: view.listing(None, templates.as_deref(), None, None),
            files,
        };
        serde_json::to_string(&snapshot).map_err(|_| "Invalid desktop appearance snapshot".into())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeReadSnapshot {
    listing: Value,
    files: Option<[[Value; 2]; 2]>,
}

impl ThemeReadSnapshot {
    pub fn has_templates(&self) -> bool {
        self.files.is_some()
    }

    pub fn query(&self, name: &str, mut args: Value) -> Result<&Value, String> {
        let toolsets = Toolsets::default();
        match name {
            "list_themes" | "get_theme" => tools::catalog(&toolsets)
                .find(|tool| tool.name == name)
                .expect("theme read tool")
                .bind(&mut args)?,
            _ => return Err("Unknown theme read operation".into()),
        }
        if name == "list_themes" {
            return Ok(&self.listing);
        }
        let files = self
            .files
            .as_ref()
            .ok_or("Theme templates are unavailable")?;
        let (selected, requested) = theme_selection(&args)?;
        Ok(&files[usize::from(selected == AppearanceLook::Classic)]
            [usize::from(requested == AppearanceLook::Classic)])
    }
}

#[cfg(test)]
mod script_theme_tests {
    use super::*;

    fn stock_theme(look: AppearanceLook, color: &str) -> crate::ThemeDraft {
        let catalogue = Toolsets::default()
            .bundled_reference("get_theme_catalogue", json!({}))
            .unwrap();
        let colors: serde_json::Map<_, _> = catalogue["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["name"].as_str().unwrap().to_owned(), json!(color)))
            .collect();
        crate::theme_template(json!({
            "formatVersion":1,"id":look.theme_id(),"name":look.label(),"kind":"dark","colors":colors,
        }))
        .unwrap()
    }

    #[test]
    fn script_theme_publication_expires_when_withdrawn_or_a_private_skin_is_worn() {
        use AppearanceLook::{Classic, New};

        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let templates = Arc::new(ThemeTemplates {
            studio: stock_theme(New, "#253040"),
            classic: stock_theme(Classic, "#405060"),
        });
        let appearance = Some(AppearanceView {
            stored: New,
            worn: Classic,
        });

        assert!(ThemeReadPublication::capture(&owner).is_none());
        owner.lock().unwrap().host.set_appearance_view(appearance);
        let without_templates = ThemeReadPublication::capture(&owner).unwrap();
        let view: ThemeReadSnapshot =
            serde_json::from_str(&without_templates.snapshot().unwrap()).unwrap();
        assert!(!view.has_templates());
        assert_eq!(view.query("list_themes", json!({})).unwrap()["tryOn"], true);

        owner
            .lock()
            .unwrap()
            .host
            .set_theme_templates(Some(templates.clone()));
        assert!(!without_templates.is_current());
        let publication = ThemeReadPublication::capture(&owner).unwrap();
        let view: ThemeReadSnapshot =
            serde_json::from_str(&publication.snapshot().unwrap()).unwrap();
        assert_eq!(
            view.query("list_themes", json!({})).unwrap()["worn"],
            "ndms-classic"
        );
        assert_eq!(
            view.query("get_theme", json!({"id":"ndms-studio"}))
                .unwrap(),
            templates.studio.document_text()
        );
        let classic_studio = view
            .query("get_theme", json!({"id":"ndms-studio","look":" CLASSIC "}))
            .unwrap();
        let parsed: Value = serde_json::from_str(classic_studio.as_str().unwrap()).unwrap();
        assert_eq!(parsed["id"], "ndms-studio");
        assert_eq!(parsed["name"], "NDMS Studio");
        assert_eq!(&parsed["colors"], &templates.classic.data()["colors"]);

        {
            let mut state = owner.lock().unwrap();
            state
                .host
                .set_theme_preview(Some("synthetic-private-skin".into()));
        }
        assert!(ThemeReadPublication::capture(&owner).is_none());
        assert!(!publication.is_current());
        assert!(publication.snapshot().is_err());
        let mut state = owner.lock().unwrap();
        state.host.set_theme_preview(None);
        drop(state);
        let republished = ThemeReadPublication::capture(&owner).unwrap();
        {
            let mut state = owner.lock().unwrap();
            state.host.set_appearance_view(None);
            state.host.set_appearance_view(appearance);
        }
        assert!(!republished.is_current());
        assert!(republished.snapshot().is_err());
        let current = ThemeReadPublication::capture(&owner).unwrap();
        drop(owner);
        assert!(!current.is_current());
    }
}
