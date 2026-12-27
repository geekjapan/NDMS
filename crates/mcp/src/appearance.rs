// SPDX-License-Identifier: AGPL-3.0-only
// Appearance DTOs follow Nota DAW at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::Stamp;
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

mod for_scripts;
pub use for_scripts::{ThemeReadPublication, ThemeReadSnapshot};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppearanceLook {
    New,
    Classic,
}

impl AppearanceLook {
    pub fn id(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Classic => "classic",
        }
    }

    pub fn theme_id(self) -> &'static str {
        match self {
            Self::New => "ndms-studio",
            Self::Classic => "ndms-classic",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::New => "NDMS Studio",
            Self::Classic => "NDMS Classic",
        }
    }

    pub fn from_classic(classic: bool) -> Self {
        if classic { Self::Classic } else { Self::New }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppearanceAction {
    SetLook(AppearanceLook),
    ApplyTheme(AppearanceLook),
}

impl AppearanceAction {
    pub fn look(self) -> AppearanceLook {
        match self {
            Self::SetLook(look) | Self::ApplyTheme(look) => look,
        }
    }

    pub(crate) fn parse(name: &str, args: &Value) -> Result<Self, String> {
        match name {
            "set_look" => match args["look"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "new" => Ok(Self::SetLook(AppearanceLook::New)),
                "classic" => Ok(Self::SetLook(AppearanceLook::Classic)),
                _ => Err("Look must be new or classic".into()),
            },
            "apply_theme" => match args["id"].as_str().unwrap_or_default() {
                "ndms-studio" => Ok(Self::ApplyTheme(AppearanceLook::New)),
                "ndms-classic" => Ok(Self::ApplyTheme(AppearanceLook::Classic)),
                _ => Err("Unknown built-in theme ID".into()),
            },
            _ => Err("Unknown appearance operation".into()),
        }
    }

    pub(crate) fn receipt(self, worn: AppearanceLook) -> Result<Value, String> {
        if worn != self.look() {
            return Err("The project owner returned a different appearance".into());
        }
        Ok(match self {
            Self::SetLook(_) => json!({"look":worn.id(),"worn":worn.theme_id()}),
            Self::ApplyTheme(_) => json!({"worn":worn.theme_id()}),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppearanceView {
    pub stored: AppearanceLook,
    pub worn: AppearanceLook,
}

impl AppearanceView {
    pub(crate) fn listing(
        self,
        preview: Option<&str>,
        templates: Option<&ThemeTemplates>,
    ) -> Value {
        let themes = [AppearanceLook::New, AppearanceLook::Classic].map(|look| {
            let warnings = templates
                .map(|templates| match look {
                    AppearanceLook::New => &templates.studio,
                    AppearanceLook::Classic => &templates.classic,
                })
                .and_then(|theme| theme.validation()["warnings"].as_array())
                .map_or(0, Vec::len);
            json!({
                "id":look.theme_id(),"name":look.label(),"kind":"dark","source":"built-in",
                "warnings":warnings,"fontMissing":false,"fontFamily":null,"roundness":1,
            })
        });
        let stored = self.stored.theme_id();
        json!({"themes":themes,"worn":preview.unwrap_or(self.worn.theme_id()),"tryOn":preview.is_some() || self.worn!=self.stored,
            "choice":{"followSystem":false,"single":stored,"dark":stored,"light":stored,"look":self.stored.id()},
            "problems":[]})
    }
}

impl HostRequest {
    /// Apply a just-approved appearance change on the owner thread.
    /// The callback updates the host preference and returns the appearance actually worn.
    pub fn commit_appearance(
        self,
        stamp: Stamp,
        apply: impl FnOnce(AppearanceLook) -> Result<AppearanceView, HostRequestError>,
    ) -> Result<(), HostRequestError> {
        let HostAction::Appearance(action) = self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        let mut publications = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let outcome = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || publications.host.version != self.version
            || !publications.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected)
        } else {
            apply(action.look()).and_then(|view| {
                let receipt = action
                    .receipt(view.worn)
                    .map_err(|_| HostRequestError::Failed)?;
                let host = &mut publications.host;
                host.set_theme_preview(None);
                if host.appearance_view.is_some() {
                    host.set_appearance_view(Some(view));
                }
                Ok(receipt)
            })
        };
        let response = outcome
            .as_ref()
            .cloned()
            .map_err(|error| error.message().to_owned());
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, response, Some(stamp)));
        outcome.map(|_| ())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeTemplates {
    pub studio: crate::ThemeDraft,
    pub classic: crate::ThemeDraft,
}

impl ThemeTemplates {
    fn by_look(&self, look: AppearanceLook) -> &crate::ThemeDraft {
        match look {
            AppearanceLook::New => &self.studio,
            AppearanceLook::Classic => &self.classic,
        }
    }

    pub(crate) fn file(&self, args: &Value) -> Result<Value, String> {
        let (selected, requested) = theme_selection(args)?;
        let selected = self.by_look(selected);
        let requested = self.by_look(requested);
        if selected.id() == requested.id() {
            return Ok(json!(selected.document_text()));
        }
        let mut data = requested.data().clone();
        data["id"] = selected.data()["id"].clone();
        data["name"] = selected.data()["name"].clone();
        crate::theme_template(data)
            .map(|draft| json!(draft.document_text()))
            .map_err(|_| "The owner-published built-in theme is invalid".into())
    }
}

fn theme_selection(args: &Value) -> Result<(AppearanceLook, AppearanceLook), String> {
    use AppearanceLook::{Classic, New};
    let selected = match args["id"].as_str() {
        Some("ndms-studio") => New,
        Some("ndms-classic") => Classic,
        _ => return Err("Unknown built-in theme ID".into()),
    };
    let requested = match args["look"]
        .as_str()
        .map(str::trim)
        .filter(|look| !look.is_empty())
    {
        Some(look) if look.eq_ignore_ascii_case("new") => New,
        Some(look) if look.eq_ignore_ascii_case("classic") => Classic,
        Some(_) => return Err("Look must be new or classic".into()),
        None => selected,
    };
    Ok((selected, requested))
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeAction {
    TryOn(crate::ThemeDraft),
    Revert,
    Save(crate::ThemeDraft),
    Render(crate::ThemePreview),
}

impl ThemeAction {
    pub(crate) fn from_call(name: &str, args: &Value) -> Result<Self, Value> {
        match name {
            "revert_try_on" => Ok(Self::Revert),
            "try_on_theme" => crate::ThemeDraft::parse(args["theme"].as_str().unwrap_or_default())
                .map(Self::TryOn)
                .map_err(|validation| json!({"validation":validation,"wearing":false})),
            "save_theme" => crate::ThemeDraft::parse(args["theme"].as_str().unwrap_or_default())
                .map_err(|validation| {
                    json!({"validation":validation,"saved":false,"file":null,
                    "reason":"the theme is not valid — see the problems"})
                })
                .and_then(|draft| {
                    if args["overwrite"] == true {
                        return Err(
                            json!({"validation":draft.validation(),"saved":false,"file":null,
                            "reason":"Choose a new destination for this theme in the desktop."}),
                        );
                    }
                    Ok(Self::Save(draft))
                }),
            _ => unreachable!("only theme mutations reach this parser"),
        }
    }
}

pub struct ThemeReceipt {
    pub preview: Option<String>,
    pub worn: AppearanceLook,
    pub saved: bool,
}

impl HostRequest {
    /// Finalize the exact owner-confirmed theme action on the owner thread.
    pub fn commit_theme(
        self,
        stamp: Stamp,
        apply: impl FnOnce(&ThemeAction) -> Result<ThemeReceipt, HostRequestError>,
    ) -> Result<(), HostRequestError> {
        let HostAction::Theme(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        if matches!(action, ThemeAction::Render(_)) {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        }
        let mut publications = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let outcome = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || publications.host.version != self.version
            || !publications.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected)
        } else {
            apply(action).map(|receipt| {
                publications.host.set_theme_preview(receipt.preview.clone());
                match action {
                    ThemeAction::TryOn(draft) => json!({"validation":draft.validation(),"wearing":receipt.preview.is_some()}),
                    ThemeAction::Revert => json!({"worn":receipt.worn.theme_id()}),
                    ThemeAction::Render(_) => unreachable!("render uses its own receipt"),
                    ThemeAction::Save(draft) => json!({"validation":draft.validation(),"saved":receipt.saved,
                        "file":receipt.saved.then(|| format!("{}.json",draft.id())),
                        "reason":(!receipt.saved).then_some("the desktop could not save a new theme file")}),
                }
            })
        };
        let response = outcome
            .as_ref()
            .cloned()
            .map_err(|error| error.message().to_owned());
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, response, Some(stamp)));
        outcome.map(|_| ())
    }
}
