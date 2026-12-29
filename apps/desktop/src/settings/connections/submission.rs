// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Account, Connections, Error, JobContext, Outcome, Stage, Translation};
use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui;
use ndms_mcp::ThemeDraft;
use serde_json::{Value, json};
use std::sync::Arc;
use ureq::http::Method;

pub(super) const REGISTRY: &str = "nota-daw/nota-themes-registry";
const REPO: &str = "nota-themes-registry";

pub(super) enum Submission {
    Review { theme: Arc<Theme>, owned: bool },
    Published,
    Pull(u64),
}

pub(super) struct Theme {
    id: String,
    name: String,
    text: String,
}

impl Connections {
    pub(in crate::settings) fn review(&mut self, draft: &ThemeDraft) {
        if self.error == Some(Error::SubmissionFailed) {
            self.error = None;
        }
        self.submission = match Theme::from_card(draft) {
            Ok(theme) => Some(Submission::Review {
                theme: Arc::new(theme),
                owned: false,
            }),
            Err(_) => {
                self.error = Some(Error::InvalidTheme);
                None
            }
        };
    }

    pub(super) fn show_submission(&mut self, ui: &mut egui::Ui, translation: &Translation) {
        let Some((account, _)) = &self.account else {
            return;
        };
        let Some(submission) = &mut self.submission else {
            return;
        };
        let tr = |s: &'static str| translation.text(s);
        ui.separator();
        match submission {
            Submission::Published => {
                ui.label(tr("This theme ID is already published."));
            }
            Submission::Pull(number) => {
                let url = format!("https://github.com/{REGISTRY}/pull/{number}");
                ui.label(&url);
                ui.hyperlink_to(tr("View pull request"), url);
            }
            Submission::Review { theme, owned } => {
                ui.strong(tr("Review theme submission"));
                ui.label(crate::theme::user::label(&theme.name));
                ui.monospace(format!("{REGISTRY}/themes/{}.json", theme.id));
                ui.label(tr("This creates a public fork if needed, commits the theme and opens a pull request. Project files are excluded."));
                ui.collapsing(tr("Preview public JSON"), |ui| {
                    egui::ScrollArea::both().max_height(150.).show(ui, |ui| {
                        ui.monospace(&theme.text);
                    });
                });
                ui.checkbox(owned, tr("I own this theme and agree to publish it."));
                if ui
                    .add_enabled(*owned, egui::Button::new(tr("Open pull request")))
                    .clicked()
                {
                    *owned = false;
                    let account = account.clone();
                    let theme = theme.clone();
                    self.start(ui.ctx(), Stage::Submitting, move |job| {
                        job.submit(&account, &theme).map(Outcome::Submitted)
                    });
                } else if ui.button(tr("Cancel submission")).clicked() {
                    self.submission = None;
                    self.error = None;
                }
            }
        }
    }
}

impl Theme {
    fn from_card(draft: &ThemeDraft) -> Result<Self, Error> {
        let mut data = draft.data().clone();
        for hex in data["colors"]
            .as_object_mut()
            .ok_or(Error::Failed)?
            .values_mut()
        {
            let color = hex.as_str().ok_or(Error::Failed)?.to_ascii_uppercase();
            *hex = if color.len() == 9 && color.starts_with("#FF") {
                json!(format!("#{}", &color[3..]))
            } else {
                Value::String(color)
            };
        }
        if let Some(font) = data.get_mut("font").and_then(Value::as_object_mut) {
            for family in font.values_mut() {
                *family = json!(family.as_str().ok_or(Error::Failed)?.trim());
            }
        }
        if let Some(radius) = data.get_mut("radius").and_then(Value::as_object_mut) {
            if radius.get("scale").and_then(Value::as_f64) == Some(1.) {
                radius.remove("scale");
            }
            if radius
                .get("steps")
                .and_then(Value::as_object)
                .is_some_and(|v| v.is_empty())
            {
                radius.remove("steps");
            }
        }
        data["formatVersion"] = if data["font"]["values"].is_string() {
            json!(3)
        } else if data["font"].is_object() || data["radius"].is_object() {
            json!(2)
        } else {
            json!(1)
        };
        let clean = ndms_mcp::theme_template(data).map_err(|_| Error::Failed)?;
        Ok(Self {
            id: clean.id().to_owned(),
            name: clean.data()["name"]
                .as_str()
                .ok_or(Error::Failed)?
                .to_owned(),
            text: clean.document_text().to_owned(),
        })
    }
}

fn pull(value: &Value) -> Result<Submission, Error> {
    let number = value["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Failed)?;
    Ok(Submission::Pull(number))
}

fn sha(reference: &Value) -> Result<&str, Error> {
    reference["object"]["sha"]
        .as_str()
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(Error::Failed)
}

impl JobContext {
    pub(super) fn submit(&self, account: &Account, theme: &Theme) -> Result<Submission, Error> {
        let login = &account.login;
        let upstream = format!("repos/{REGISTRY}");
        let fork = format!("repos/{login}/{REPO}");
        let id = &theme.id;
        let file = format!("contents/themes/{id}.json");
        let get = |path: &str| self.api(&account.token, Method::GET, path, None);
        let optional = |path: &str| match get(path) {
            Err(Error::Status(404)) => Ok(None),
            result => result.map(Some),
        };
        let post = |path: &str, body| self.api(&account.token, Method::POST, path, Some(body));

        let repo = get(&upstream)?;
        let base = repo["default_branch"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/')
                    })
            })
            .ok_or(Error::Failed)?;
        let escaped = base.replace('/', "%2F");
        if optional(&format!("{upstream}/{file}?ref={escaped}"))?.is_some() {
            return Ok(Submission::Published);
        }
        let payload = theme.text.as_bytes();
        let branch = format!("nota-theme-{}", &ndms_catalog::sha256(payload)[..16]);
        let existing = || {
            let list = get(&format!(
                "{upstream}/pulls?state=open&head={login}%3A{branch}"
            ))?;
            list.as_array()
                .ok_or(Error::Failed)?
                .first()
                .map(pull)
                .transpose()
        };
        if let Some(found) = existing()? {
            return Ok(found);
        }

        let reference = get(&format!("{upstream}/git/ref/heads/{escaped}"))?;
        let start = sha(&reference)?;
        let mut info = optional(&fork)?;
        if info.is_none() {
            post(
                &format!("{upstream}/forks"),
                json!({"default_branch_only":true}),
            )?;
            info = optional(&fork)?;
        }
        for attempt in 1..=10 {
            if let Some(repo) = &info {
                if repo["fork"] != true
                    || !repo["full_name"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(&format!("{login}/{REPO}")))
                {
                    return Err(Error::Failed);
                }
                if let Some(source) = repo.get("source") {
                    if !source["full_name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(REGISTRY))
                    {
                        return Err(Error::Failed);
                    }
                    if optional(&format!("{fork}/git/ref/heads/{escaped}"))?.is_some() {
                        break;
                    }
                }
            }
            if attempt == 10 {
                return Err(Error::Failed);
            }
            self.http.wait(&self.stop, 2)?;
            info = optional(&fork)?;
        }
        let head = optional(&format!("{fork}/git/ref/heads/{branch}"))?;
        if head.is_none() {
            post(
                &format!("{fork}/git/refs"),
                json!({"ref":format!("refs/heads/{branch}"), "sha":start}),
            )?;
        }
        let stored = optional(&format!("{fork}/{file}?ref={branch}"))?;
        if let Some(stored) = stored {
            let encoded = stored["content"]
                .as_str()
                .ok_or(Error::Failed)?
                .replace(['\r', '\n'], "");
            if STANDARD.decode(encoded).map_err(|_| Error::Failed)? != payload {
                return Err(Error::Failed);
            }
            // A branch left by an interrupted submission must not publish other changes.
            let tip = sha(head.as_ref().ok_or(Error::Failed)?)?;
            let diff = get(&format!("{upstream}/compare/{start}...{tip}"))?;
            let changes = diff["files"].as_array().ok_or(Error::Failed)?;
            if changes.len() != 1
                || changes[0]["status"] != "added"
                || changes[0]["filename"] != format!("themes/{id}.json")
            {
                return Err(Error::Failed);
            }
        } else {
            if let Some(head) = &head
                && sha(head)? != start
            {
                return Err(Error::Failed);
            }
            self.api(&account.token, Method::PUT, &format!("{fork}/{file}"), Some(json!({
                "message":format!("Add theme {id}"), "content":STANDARD.encode(payload), "branch":branch,
            })))?;
        }
        match post(
            &format!("{upstream}/pulls"),
            json!({
                "title":format!("Add theme {}", theme.name), "head":format!("{login}:{branch}"), "base":base,
            }),
        ) {
            Ok(value) => pull(&value),
            Err(Error::Status(422)) => existing()?.ok_or(Error::Failed),
            Err(error) => Err(error),
        }
    }
}
