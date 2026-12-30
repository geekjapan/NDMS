// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    AppearanceLook, AppearanceView, BuiltInTheme, ThemeTemplates, UserThemeView,
    built_in_selection, theme_selection,
};
use crate::{Toolsets, host_request::HostPublications, local_catalog::LocalCatalogs, tools};

/// Bind just the six appearance operations offered to local scripts.
pub fn bind_script_theme_arguments(name: &str, args: &mut Value) -> Result<(), String> {
    if !matches!(
        name,
        "set_look"
            | "apply_theme"
            | "try_on_theme"
            | "revert_try_on"
            | "save_theme"
            | "preview_theme"
    ) {
        return Err("Unknown script appearance operation".into());
    }
    let toolsets = Toolsets::default();
    tools::catalog(&toolsets)
        .find(|tool| tool.name == name)
        .ok_or("Missing appearance tool")?
        .bind(args)?;
    if name == "save_theme" && args["overwrite"] == true {
        return Err("Choose a new destination for the theme".into());
    }
    Ok(())
}

/// Recheck worker arguments against the same typed requests as the desktop MCP host.
pub fn parse_script_theme_action(
    name: &str,
    args: &Value,
    user_themes: Option<&super::UserThemeView>,
) -> Result<crate::HostAction, String> {
    use super::{AppearanceAction, ThemeAction};
    use crate::HostAction;
    let mut args = args.clone();
    bind_script_theme_arguments(name, &mut args)?;
    match name {
        "set_look" | "apply_theme" => {
            AppearanceAction::parse(name, &args, user_themes).map(HostAction::Appearance)
        }
        "preview_theme" => crate::ThemePreview::parse(&args)?
            .map(|preview| HostAction::Theme(ThemeAction::Render(preview)))
            .map_err(|report| format!("Invalid theme preview {report}")),
        "try_on_theme" | "revert_try_on" | "save_theme" => ThemeAction::from_call(name, &args)
            .map(HostAction::Theme)
            .map_err(|report| format!("Invalid theme request {report}")),
        _ => Err("Unknown script appearance operation".into()),
    }
}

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
        let (view, templates, selection) = {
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
                state
                    .host
                    .user_theme_view
                    .as_ref()
                    .map(UserThemeView::built_in_only),
            )
        };
        let files = templates
            .as_ref()
            .map(|templates| {
                let variants = |id: &str| -> Result<[Value; 2], String> {
                    Ok([
                        templates.file(&json!({"id":id,"look":"new"}))?,
                        templates.file(&json!({"id":id,"look":"classic"}))?,
                    ])
                };
                let built_in = BuiltInTheme::ALL.iter().take(templates.built_in.len());
                [AppearanceLook::New, AppearanceLook::Classic]
                    .map(AppearanceLook::theme_id)
                    .into_iter()
                    .chain(built_in.map(|theme| theme.id()))
                    .map(variants)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let snapshot = ThemeReadSnapshot {
            listing: view.listing(None, selection.as_ref(), None),
            files,
        };
        serde_json::to_string(&snapshot).map_err(|_| "Invalid desktop appearance snapshot".into())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeReadSnapshot {
    listing: Value,
    /// The two NDMS ids, then each of `BuiltInTheme::ALL`, in the new look and the classic one.
    files: Option<Vec<[Value; 2]>>,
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
        let classic = |look| usize::from(look == AppearanceLook::Classic);
        let (index, look) = match built_in_selection(&args)? {
            Some((index, look)) => (2 + index, look),
            None => {
                let (selected, requested) = theme_selection(&args)?;
                (classic(selected), requested)
            }
        };
        let file = files.get(index).ok_or("Theme templates are unavailable")?;
        Ok(&file[classic(look)])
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
    fn script_theme_actions_bind_and_parse_only_the_reviewed_contracts() {
        use crate::{AppearanceAction, HostAction, ThemeAction};
        let parse =
            |operation: &str, args: Value| parse_script_theme_action(operation, &args, None);
        let draft = stock_theme(AppearanceLook::New, "#253040");
        let args = json!({"theme":draft.data().to_string()});
        assert_eq!(
            parse("set_look", json!({"look":"Classic"})).unwrap(),
            HostAction::Appearance(AppearanceAction::SetLook(AppearanceLook::Classic))
        );
        assert_eq!(
            parse("apply_theme", json!({"id":"ndms-studio"})).unwrap(),
            HostAction::Appearance(AppearanceAction::ApplyTheme(AppearanceLook::New))
        );
        assert!(matches!(
            parse("preview_theme", args.clone()),
            Ok(HostAction::Theme(ThemeAction::Render(_)))
        ));
        assert!(matches!(
            parse("try_on_theme", args.clone()),
            Ok(HostAction::Theme(ThemeAction::TryOn(_)))
        ));
        assert!(matches!(
            parse("save_theme", args.clone()),
            Ok(HostAction::Theme(ThemeAction::Save(_)))
        ));
        assert_eq!(
            parse("revert_try_on", json!({})).unwrap(),
            HostAction::Theme(ThemeAction::Revert)
        );
        for theme in BuiltInTheme::ALL {
            assert_eq!(
                parse("apply_theme", json!({"id":theme.id()})).unwrap(),
                HostAction::Appearance(AppearanceAction::ApplyBuiltIn(theme))
            );
        }
        for (name, args) in [
            ("apply_theme", json!({"id":"not-in-this-catalog"})),
            (
                "save_theme",
                json!({"theme":args["theme"],"overwrite":true}),
            ),
            ("try_on_theme", json!({"theme":"unreadable"})),
            ("set_look", json!({"look":"unknown"})),
            ("revert_try_on", json!({"theme":"extra"})),
            ("get_theme", json!({})),
        ] {
            assert!(parse(name, args).is_err(), "{name}");
        }
    }

    #[test]
    fn script_theme_publication_expires_when_withdrawn_or_a_private_skin_is_worn() {
        use AppearanceLook::{Classic, New};

        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let templates = Arc::new(ThemeTemplates {
            studio: stock_theme(New, "#253040"),
            classic: stock_theme(Classic, "#405060"),
            built_in: Vec::new(),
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

        // NotaColourTheme.cs:52 lists these four, and ThemeAccess.cs:42 gives the new look first.
        let listed = &view.query("list_themes", json!({})).unwrap()["themes"];
        let ids: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|theme| &theme["id"])
            .collect();
        assert_eq!(
            ids,
            [
                "studio-dark",
                "studio-light",
                "ember-graphite",
                "ember-paper"
            ]
        );
        let kinds: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|theme| &theme["kind"])
            .collect();
        assert_eq!(kinds, ["dark", "light", "dark", "light"]);
        assert!(
            view.query("get_theme", json!({"id":"studio-light"}))
                .is_err()
        );

        let mut with_built_in = (*templates).clone();
        with_built_in.built_in = BuiltInTheme::ALL
            .map(|theme| {
                ["#112233", "#445566"].map(|color| {
                    let mut file = stock_theme(New, color).data().clone();
                    file["id"] = json!(theme.id());
                    file["name"] = json!(theme.label());
                    crate::theme_template(file).unwrap()
                })
            })
            .into();
        owner
            .lock()
            .unwrap()
            .host
            .set_theme_templates(Some(Arc::new(with_built_in)));
        let publication = ThemeReadPublication::capture(&owner).unwrap();
        let view: ThemeReadSnapshot =
            serde_json::from_str(&publication.snapshot().unwrap()).unwrap();
        for (look, color) in [(json!(null), "#112233"), (json!("classic"), "#445566")] {
            let args = json!({"id":"ember-paper","look":look});
            let file = view.query("get_theme", args).unwrap().as_str().unwrap();
            let file: Value = serde_json::from_str(file).unwrap();
            assert_eq!(file["id"], "ember-paper");
            assert_eq!(file["colors"]["Panel"], color);
        }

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
