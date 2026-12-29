// SPDX-License-Identifier: AGPL-3.0-only
// Appearance DTOs follow Nota DAW at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::Arc;

use ndms_session::Stamp;
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

mod for_scripts;
pub use for_scripts::{
    ThemeReadPublication, ThemeReadSnapshot, bind_script_theme_arguments, parse_script_theme_action,
};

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

/// Nota's built-in themes in the order that Preferences lists them (NotaColourTheme.cs:52).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltInTheme {
    StudioDark,
    StudioLight,
    EmberGraphite,
    EmberPaper,
}

impl BuiltInTheme {
    pub const ALL: [Self; 4] = [
        Self::StudioDark,
        Self::StudioLight,
        Self::EmberGraphite,
        Self::EmberPaper,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::StudioDark => "studio-dark",
            Self::StudioLight => "studio-light",
            Self::EmberGraphite => "ember-graphite",
            Self::EmberPaper => "ember-paper",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StudioDark => "Studio Dark",
            Self::StudioLight => "Studio Light",
            Self::EmberGraphite => "Ember Graphite",
            Self::EmberPaper => "Ember Paper",
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::StudioLight | Self::EmberPaper)
    }

    fn kind(self) -> &'static str {
        if self.is_light() { "light" } else { "dark" }
    }

    fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.id() == id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppearanceAction {
    SetLook(AppearanceLook),
    /// Studio Dark in this look, under the ids that NDMS used before it listed Nota's themes.
    ApplyTheme(AppearanceLook),
    ApplyBuiltIn(BuiltInTheme),
    ApplyUserTheme(crate::ThemeDraft),
}

impl AppearanceAction {
    pub fn look(&self) -> Option<AppearanceLook> {
        match self {
            Self::SetLook(look) | Self::ApplyTheme(look) => Some(*look),
            Self::ApplyBuiltIn(_) | Self::ApplyUserTheme(_) => None,
        }
    }

    pub(crate) fn parse(
        name: &str,
        args: &Value,
        user_themes: Option<&UserThemeView>,
    ) -> Result<Self, String> {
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
                selector => BuiltInTheme::parse(selector)
                    .map(Self::ApplyBuiltIn)
                    .or_else(|| {
                        let theme = user_themes?.find(selector)?;
                        Some(Self::ApplyUserTheme(theme.clone()))
                    })
                    .ok_or_else(|| "Unknown theme ID. See list_themes.".into()),
            },
            _ => Err("Unknown appearance operation".into()),
        }
    }

    pub fn receipt(
        &self,
        look: AppearanceLook,
        themes: Option<&UserThemeView>,
    ) -> Result<Value, HostRequestError> {
        let worn = themes
            .and_then(UserThemeView::worn_selector)
            .unwrap_or(look.theme_id());
        match self {
            Self::SetLook(requested) if *requested == look => {
                Ok(json!({"look":look.id(),"worn":worn}))
            }
            Self::ApplyTheme(requested)
                if requested.theme_id() == worn
                    || (*requested == look && worn == BuiltInTheme::StudioDark.id()) =>
            {
                Ok(json!({"worn":worn}))
            }
            Self::ApplyBuiltIn(theme) if theme.id() == worn => Ok(json!({"worn":worn})),
            Self::ApplyUserTheme(theme) if UserThemeView::selector(theme.id()) == worn => {
                Ok(json!({"worn":worn}))
            }
            _ => Err(HostRequestError::Failed),
        }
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
        user_themes: Option<&UserThemeView>,
        system_fonts: Option<&[String]>,
    ) -> Value {
        let stock = BuiltInTheme::ALL.map(|theme| {
            json!({
                "id":theme.id(),"name":theme.label(),"kind":theme.kind(),"source":"built-in",
                "warnings":0,"fontMissing":false,"fontFamily":null,"roundness":1,
            })
        });
        let mut themes = Vec::from(stock);
        let stored = self.stored.theme_id();
        let mut choice = json!({"followSystem":false,"single":stored,"dark":stored,"light":stored,"look":self.stored.id()});
        let mut worn = self.worn.theme_id();
        let mut try_on = self.worn != self.stored;
        let mut problems = Vec::new();
        if let Some(user) = user_themes {
            let mut users: Vec<_> = user.themes.iter().collect();
            users.sort_by_cached_key(|theme| {
                (
                    theme.data()["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase(),
                    theme.id(),
                )
            });
            themes.extend(users.into_iter().map(|theme| {
                let data = theme.data();
                let missing_fonts = ["family", "values"]
                    .into_iter()
                    .filter_map(|role| data["font"][role].as_str())
                    .filter(|family| system_fonts.is_some_and(|fonts| {
                        !fonts.iter().any(|name| name.eq_ignore_ascii_case(family.trim()))
                    }))
                    .count();
                let warnings = theme.validation()["warnings"].as_array().map_or(0, Vec::len);
                json!({
                    "id":UserThemeView::selector(theme.id()),"name":data["name"],"kind":data["kind"],"source":"user",
                    "warnings":warnings + missing_fonts,"fontMissing":missing_fonts != 0,
                    "fontFamily":data["font"]["family"],"roundness":data["radius"]["scale"].as_f64().unwrap_or(1.0),
                })
            }));
            let valid = |choice: Option<&str>, kind: &str| {
                user.themes
                    .iter()
                    .find(|theme| Some(theme.id()) == choice && theme.data()["kind"] == kind)
                    .map(|theme| UserThemeView::selector(theme.id()))
                    .or_else(|| {
                        let theme = BuiltInTheme::parse(choice?)?;
                        (theme.kind() == kind).then_some(theme.id())
                    })
                    .unwrap_or(stored)
            };
            let dark = valid(user.stored_dark.as_deref(), "dark");
            let light = valid(user.stored_light.as_deref(), "light");
            choice = json!({
                "followSystem":user.follow_system,
                "single":if user.light_mode { light } else { dark },
                "dark":dark,"light":light,"look":self.stored.id(),
            });
            worn = user.worn_selector().unwrap_or(worn);
            try_on |= user.try_on;
            problems.extend(user.problems.iter().map(|reason| json!({"reason":reason})));
        }
        json!({"themes":themes,"worn":preview.unwrap_or(worn),"tryOn":preview.is_some() || try_on,
            "choice":choice,"problems":problems})
    }
}

/// Already loaded desktop themes and public selection metadata. The stored and worn ids name one
/// of these themes or a built-in.
#[derive(Clone)]
pub struct UserThemeView {
    pub themes: Arc<[crate::ThemeDraft]>,
    pub problems: Arc<[&'static str]>,
    pub stored_dark: Option<String>,
    pub stored_light: Option<String>,
    pub worn: Option<String>,
    pub follow_system: bool,
    pub light_mode: bool,
    pub try_on: bool,
}

impl UserThemeView {
    fn selector(id: &str) -> &str {
        // Colons are excluded from manifest IDs, so these selectors cannot collide with another skin.
        match id {
            "ndms-studio" => "user:ndms-studio",
            "ndms-classic" => "user:ndms-classic",
            _ => id,
        }
    }

    fn worn_selector(&self) -> Option<&str> {
        self.worn.as_deref().map(Self::selector)
    }

    fn find(&self, selector: &str) -> Option<&crate::ThemeDraft> {
        self.themes
            .iter()
            .find(|theme| Self::selector(theme.id()) == selector)
    }

    /// The selection without the themes that the user made.
    pub(crate) fn built_in_only(&self) -> Self {
        let built_in =
            |id: &Option<String>| id.clone().filter(|id| BuiltInTheme::parse(id).is_some());
        Self {
            themes: Arc::default(),
            problems: Arc::default(),
            stored_dark: built_in(&self.stored_dark),
            stored_light: built_in(&self.stored_light),
            worn: built_in(&self.worn),
            ..self.clone()
        }
    }

    pub(crate) fn file(&self, args: &Value) -> Option<Result<Value, String>> {
        let theme = self.find(args["id"].as_str()?)?;
        Some(requested_look(args).and_then(|_| {
            crate::theme_template(theme.data().clone())
                .map(|file| json!(file.document_text()))
                .map_err(|_| "The owner-published user theme is invalid".into())
        }))
    }
}

impl HostRequest {
    /// Apply a just-approved built-in appearance change on the owner thread.
    pub fn commit_appearance(
        self,
        stamp: Stamp,
        apply: impl FnOnce(AppearanceLook) -> Result<AppearanceView, HostRequestError>,
    ) -> Result<(), HostRequestError> {
        self.commit_desktop_appearance(stamp, |action| {
            let look = action.look().ok_or(HostRequestError::Unavailable)?;
            apply(look).map(|view| (view, None))
        })
    }

    /// Apply a just-approved desktop appearance and publish its worn theme atomically.
    pub fn commit_desktop_appearance(
        self,
        stamp: Stamp,
        apply: impl FnOnce(
            &AppearanceAction,
        ) -> Result<(AppearanceView, Option<UserThemeView>), HostRequestError>,
    ) -> Result<(), HostRequestError> {
        let HostAction::Appearance(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        let mut publications = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let host = &mut publications.host;
        let outcome = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || host.version != self.version
            || !host.enabled(self.tool)
            || matches!(action, AppearanceAction::ApplyUserTheme(theme) if
                host.user_theme_view
                    .as_ref()
                    .and_then(|view| view.find(UserThemeView::selector(theme.id())))
                    != Some(theme))
        {
            Err(HostRequestError::Disconnected)
        } else {
            apply(action).and_then(|(view, user_themes)| {
                let shared = host.appearance_view.is_some();
                let receipt = action.receipt(view.worn, user_themes.as_ref().filter(|_| shared))?;
                host.set_theme_preview(None);
                if shared {
                    host.set_appearance_view(Some(view));
                    if let Some(user_themes) = user_themes {
                        host.user_theme_view = Some(user_themes);
                    }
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
    /// Each of `BuiltInTheme::ALL` in the new look and in the classic one.
    pub built_in: Vec<[crate::ThemeDraft; 2]>,
}

impl ThemeTemplates {
    fn by_look(&self, look: AppearanceLook) -> &crate::ThemeDraft {
        match look {
            AppearanceLook::New => &self.studio,
            AppearanceLook::Classic => &self.classic,
        }
    }

    pub(crate) fn file(&self, args: &Value) -> Result<Value, String> {
        if let Some((index, look)) = built_in_selection(args)? {
            let file = self
                .built_in
                .get(index)
                .ok_or("Theme templates are unavailable")?;
            return Ok(json!(
                file[usize::from(look == AppearanceLook::Classic)].document_text()
            ));
        }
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

/// A built-in's place in `BuiltInTheme::ALL` and the look of its file, new unless the caller
/// asks for the classic one (ThemeAccess.cs:42-43).
fn built_in_selection(args: &Value) -> Result<Option<(usize, AppearanceLook)>, String> {
    let id = args["id"].as_str().unwrap_or_default();
    let Some(index) = BuiltInTheme::ALL.iter().position(|theme| theme.id() == id) else {
        return Ok(None);
    };
    let look = requested_look(args)?.unwrap_or(AppearanceLook::New);
    Ok(Some((index, look)))
}

fn theme_selection(args: &Value) -> Result<(AppearanceLook, AppearanceLook), String> {
    use AppearanceLook::{Classic, New};
    let selected = match args["id"].as_str() {
        Some("ndms-studio") => New,
        Some("ndms-classic") => Classic,
        _ => return Err("Unknown built-in theme ID".into()),
    };
    Ok((selected, requested_look(args)?.unwrap_or(selected)))
}

fn requested_look(args: &Value) -> Result<Option<AppearanceLook>, String> {
    use AppearanceLook::{Classic, New};
    match args["look"]
        .as_str()
        .map(str::trim)
        .filter(|look| !look.is_empty())
    {
        Some(look) if look.eq_ignore_ascii_case("new") => Ok(Some(New)),
        Some(look) if look.eq_ignore_ascii_case("classic") => Ok(Some(Classic)),
        Some(_) => Err("Look must be new or classic".into()),
        None => Ok(None),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeAction {
    TryOn(crate::ThemeDraft),
    Revert,
    Save(crate::ThemeDraft),
    Update(crate::ThemeDraft),
    Render(crate::ThemePreview),
}

impl ThemeAction {
    /// A confirmed desktop action. Render requests have a separate asynchronous image result.
    pub fn receipt(&self, receipt: ThemeReceipt, themes: Option<&UserThemeView>) -> Value {
        match self {
            Self::TryOn(draft) => {
                json!({"validation":draft.validation(), "wearing":receipt.preview.is_some()})
            }
            Self::Revert => {
                let worn = themes
                    .and_then(UserThemeView::worn_selector)
                    .unwrap_or(receipt.worn.theme_id());
                json!({"worn":worn})
            }
            Self::Render(_) => json!({"queued":true}),
            Self::Save(draft) | Self::Update(draft) => json!({
                "validation":draft.validation(),
                "saved":receipt.saved,
                "file":receipt.saved.then(|| format!("{}.json",draft.id())),
                "reason":(!receipt.saved).then_some(if matches!(self, Self::Update(_)) {
                    "The desktop could not replace the matching reviewed theme."
                } else {
                    "The desktop could not save a new theme file."
                })
            }),
        }
    }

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
                .map(|draft| {
                    if args["overwrite"] == true {
                        Self::Update(draft)
                    } else {
                        Self::Save(draft)
                    }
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
                action.receipt(receipt, publications.host.user_theme_view.as_ref())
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
