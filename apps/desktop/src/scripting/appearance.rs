// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use eframe::egui::{Context, Ui};
use ndms_mcp::{HostAction, ThemeAction, UserThemeView, parse_script_theme_action};
use ndms_scripts::{ScriptError, ScriptRun, StagedRun};
use ndms_session::ProjectSession;

use super::{Completion, Intent, RunConfirmation, ScriptAction, ScriptPanel};
use crate::mcp_host::appearance::{filename, save_fresh};
use crate::settings::Settings;
use crate::workspace_ui::PreviewScene;

impl crate::Desktop {
    pub(crate) fn resolve_script_theme(
        &mut self,
        action: &ScriptAction,
        ctx: &Context,
        allowed: bool,
    ) -> bool {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return false;
        };
        let Some(pending) = self.scripts.confirmation.as_ref().filter(|c| c.id == id) else {
            return false;
        };
        let scene = match pending.theme.as_deref() {
            Some(HostAction::Theme(ThemeAction::Render(request))) if allowed => {
                Some(self.theme_preview_scene(ctx, request))
            }
            _ => None,
        };
        self.workspace.as_mut().is_some_and(|ws| {
            self.scripts.resolve_theme(
                action,
                &mut ws.session,
                (ctx, scene),
                &mut self.settings,
                allowed,
                crate::mcp_host::appearance::choose_destination,
            )
        })
    }
}

#[derive(Default)]
pub(super) struct Access {
    changes: bool,
    save: bool,
    render: bool,
    lease: Option<Arc<()>>,
    users: Option<UserThemeView>,
}

impl Access {
    pub(super) fn controls(&mut self, ui: &mut Ui) {
        ui.collapsing(loc("Appearance permissions"), |ui| {
            ui.label(loc(
                "Review one request per Run. Scripts receive null. Confirmed results appear here.",
            ));
            ui.label(loc("Closing the panel ends access and temporary try-ons."));
            let changes = ui
                .checkbox(&mut self.changes, "Allow look and theme changes")
                .changed();
            let save = ui
                .checkbox(&mut self.save, "Allow saving new theme files")
                .changed();
            let render = ui
                .checkbox(&mut self.render, "Allow offscreen theme previews")
                .changed();
            if changes || save || render {
                self.lease = (self.changes || self.save || self.render).then(|| Arc::new(()));
                self.users = None;
            }
        });
    }

    pub(super) fn attach(&self, run: ScriptRun) -> Result<ScriptRun, ScriptError> {
        match &self.lease {
            Some(lease) => {
                run.with_theme_actions(self.changes, self.save, self.render, Arc::downgrade(lease))
            }
            None => Ok(run),
        }
    }

    fn check(&self, request: &HostAction) -> Result<Weak<()>, ScriptError> {
        let allowed = match request {
            HostAction::Appearance(_)
            | HostAction::Theme(ThemeAction::TryOn(_) | ThemeAction::Revert) => self.changes,
            HostAction::Theme(ThemeAction::Save(_)) => self.save,
            HostAction::Theme(ThemeAction::Render(_)) => self.render,
            _ => false,
        };
        self.lease
            .as_ref()
            .filter(|_| allowed)
            .map(Arc::downgrade)
            .ok_or(ScriptError::Input("Appearance permission ended."))
    }
}

impl ScriptPanel {
    pub(crate) fn sync_theme_catalog(&mut self, settings: &Settings) {
        if let Some(review) = &mut self.review {
            let access = &mut review.appearance;
            access.users = access.changes.then(|| settings.mcp_user_theme_view());
        }
    }

    pub(super) fn theme_request(
        &self,
        staged: &StagedRun,
    ) -> Result<Option<Box<HostAction>>, String> {
        let Some((name, args)) = staged.theme_action() else {
            return Ok(None);
        };
        let access = &self
            .review
            .as_ref()
            .ok_or("Missing script review.")?
            .appearance;
        let request = parse_script_theme_action(name, args, access.users.as_ref())?;
        access.check(&request).map_err(|error| error.to_string())?;
        match &request {
            HostAction::Theme(ThemeAction::Save(draft)) if filename(draft).is_none() => {
                return Err("Choose a non-reserved theme ID.".into());
            }
            HostAction::Theme(ThemeAction::Render(preview)) if preview.surfaces().is_empty() => {
                return Err(format!(
                    "Choose a supported preview surface. {}",
                    preview.summary()
                ));
            }
            _ => {}
        }
        Ok(Some(Box::new(request)))
    }

    fn resolve_theme(
        &mut self,
        action: &ScriptAction,
        session: &mut ProjectSession,
        (ctx, mut scene): (&Context, Option<PreviewScene>),
        settings: &mut Settings,
        allowed: bool,
        choose: impl FnOnce(&str) -> Option<PathBuf>,
    ) -> bool {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return false;
        };
        let Some(RunConfirmation {
            run,
            staged,
            theme: Some(expected),
            ..
        }) = self
            .confirmation
            .take_if(|pending| pending.id == id && pending.theme.is_some())
        else {
            return false;
        };
        self.feedback = Some((|| {
            if !allowed
                || settings.is_open()
                || action.stamp != session.stamp()
                || run.stamp != session.stamp()
            {
                return Err(
                    "Appearance request discarded. Review the current project and settings.".into(),
                );
            }
            let review = self.verified_review(session)?;
            let lease = review
                .appearance
                .check(&expected)
                .map_err(|e| e.to_string())?;
            if !staged.theme_action_is_current(&lease) {
                return Err("Appearance permission ended. Review the request again.".into());
            }
            let destination = if let HostAction::Theme(ThemeAction::Save(draft)) = expected.as_ref()
            {
                let name = filename(draft).ok_or("Invalid theme file name.")?;
                Some(choose(&name).ok_or("Theme save cancelled.")?)
            } else {
                None
            };
            let host = self
                .verified_review(session)?
                .approval
                .clone()
                .ok_or("Script approval ended.")?;
            let outcome = host
                .commit_theme_action(session, staged, &run.cancel, &mut |_, name, args| {
                    let actual = parse_script_theme_action(
                        name,
                        args,
                        Some(&settings.mcp_user_theme_view()),
                    )
                    .map_err(ScriptError::Rejected)?;
                    if lease.strong_count() == 0
                        || expected.as_ref() != &actual
                        || settings.is_open()
                    {
                        return Err(ScriptError::Input(
                            "The reviewed theme or approval changed.",
                        ));
                    }
                    let unavailable =
                        ScriptError::Input("The requested appearance is unavailable.");
                    let HostAction::Theme(action) = &actual else {
                        if let HostAction::Appearance(change) = &actual
                            && settings.mcp_preview_id().is_none()
                            && settings.apply_mcp_appearance(ctx, change)
                        {
                            return change
                                .receipt(
                                    settings.mcp_appearance_view().worn,
                                    Some(&settings.mcp_user_theme_view()),
                                )
                                .map_err(|_| unavailable);
                        }
                        return Err(unavailable);
                    };
                    let mut receipt = ndms_mcp::ThemeReceipt {
                        preview: None,
                        worn: settings.mcp_appearance_view().worn,
                        saved: false,
                    };
                    match action {
                        ThemeAction::TryOn(draft) => {
                            if !settings.try_script_theme(ctx, draft, lease.clone()) {
                                return Err(unavailable);
                            }
                            receipt.preview = Some(draft.id().to_owned());
                        }
                        ThemeAction::Revert => {
                            if settings.mcp_preview_id().is_some() {
                                return Err(ScriptError::Input(
                                    "A different owner is previewing a theme.",
                                ));
                            }
                            settings.revert_script_theme();
                        }
                        ThemeAction::Update(_) => return Err(unavailable),
                        ThemeAction::Save(draft) => {
                            if !destination
                                .as_ref()
                                .is_some_and(|path| save_fresh(path, draft))
                            {
                                return Err(ScriptError::Rejected(
                                    action.receipt(receipt, None).to_string(),
                                ));
                            }
                            receipt.saved = true;
                        }
                        ThemeAction::Render(preview) => {
                            self.theme_previews
                                .start(
                                    ctx,
                                    preview,
                                    scene.take().ok_or(unavailable)?,
                                    lease.clone(),
                                )
                                .map_err(ScriptError::Input)?;
                        }
                    }
                    Ok(action.receipt(receipt, Some(&settings.mcp_user_theme_view())))
                })
                .map_err(|e| e.to_string())?;
            Ok(Completion::run(outcome, false))
        })());
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::tests::{fixture, wait_for_approval};
    use crate::theme;
    use ndms_scripts::ScriptTransport;
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires sibling ndms-script-host and its native sandbox"]
    fn f2315_script_appearance_confirms_each_action_and_revokes_temporary_access() {
        let mut draft = theme::templates().studio.data().clone();
        draft["id"] = json!("synthetic");
        draft["name"] = json!("Synthetic Preview");
        let source = r#"tool({name:"Style",can:"destroy",params:{op:{type:"text"}},run({op}){
            const theme = JSON.stringify(SYNTHETIC);
            switch(op) {
                case 'classic': return nota.set_look({look:'classic'});
                case 'new': return nota.apply_theme({id:'ndms-studio'});
                case 'wear': return nota.try_on_theme({theme});
                case 'revert': return nota.revert_try_on();
                case 'save': return nota.save_theme({theme});
                case 'render': return nota.preview_theme({theme,surfaces:['mixer']});
                case 'invalid': return nota.apply_theme({id:'unknown'});
            }
        }});"#
            .replace("SYNTHETIC", &draft.to_string());
        let (dir, _, mut session) = fixture(source.as_bytes());
        let stamp = session.stamp();
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        let mut panel = ScriptPanel::default();
        panel.sync_project(&session);
        for intent in [Intent::Review(0), Intent::Approve] {
            panel
                .handle(intent, &mut session, &ctx, ScriptTransport::default())
                .unwrap();
        }
        wait_for_approval(&mut panel, &mut session, &ctx);
        let grant = || Access {
            changes: true,
            save: true,
            render: true,
            lease: Some(Arc::new(())),
            users: None,
        };
        let request = |panel: &mut ScriptPanel, session: &mut ProjectSession, op: &str| {
            panel.review.as_mut().unwrap().arguments = json!({"op":op}).to_string();
            panel
                .handle(Intent::Run, session, &ctx, ScriptTransport::default())
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while panel.pending.is_some() {
                assert!(Instant::now() < deadline);
                panel.poll(session, &ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            panel.confirmation.as_ref().map(|pending| ScriptAction {
                stamp,
                intent: Intent::ResolveEdits {
                    id: pending.id,
                    confirm: true,
                },
            })
        };
        assert!(request(&mut panel, &mut session, "classic").is_none());
        assert!(!settings.current.classic);
        panel.review.as_mut().unwrap().appearance = grant();
        assert!(request(&mut panel, &mut session, "invalid").is_none());
        let action = request(&mut panel, &mut session, "classic").unwrap();
        assert!(!settings.current.classic);
        let frame = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                panel.show(
                    ui,
                    &session,
                    false,
                    None,
                    &crate::analysis::AnalysisPanel::default(),
                    None,
                );
            });
        });
        assert!(
            frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Apply appearance"))
        );
        panel.review.as_mut().unwrap().appearance = grant();
        assert!(panel.resolve_theme(
            &action,
            &mut session,
            (&ctx, None),
            &mut settings,
            true,
            |_| panic!("not saving")
        ));
        assert!(matches!(panel.feedback, Some(Err(_))));
        assert!(!settings.current.classic);

        let stale_save = request(&mut panel, &mut session, "save").unwrap();
        panel.review.as_mut().unwrap().appearance = grant();
        assert!(panel.resolve_theme(
            &stale_save,
            &mut session,
            (&ctx, None),
            &mut settings,
            true,
            |_| panic!("an expired save must never open a chooser"),
        ));
        assert!(matches!(panel.feedback, Some(Err(_))));

        let mut confirm =
            |op: &str, expected: bool, panel: &mut ScriptPanel, settings: &mut Settings| {
                let action = request(panel, &mut session, op).unwrap_or_else(|| {
                    if let Some(Err(error)) = &panel.feedback {
                        panic!("{op}: {error}");
                    }
                    panic!("missing {op} request");
                });
                let scene = settings.offscreen_appearance().into();
                assert!(panel.resolve_theme(
                    &action,
                    &mut session,
                    (&ctx, Some(scene)),
                    settings,
                    true,
                    |name| {
                        assert_eq!(op, "save");
                        assert_eq!(name, "synthetic.json");
                        Some(dir.path().join(name))
                    }
                ));
                match panel.feedback.as_ref().unwrap() {
                    Ok(done) => {
                        assert!(expected, "unexpected success for {op}");
                        let result = &done.outcome.result;
                        match op {
                            "classic" => assert_eq!(result["look"], "classic"),
                            "new" | "revert" => assert_eq!(result["worn"], "ndms-studio"),
                            "wear" => assert_eq!(result["wearing"], true),
                            "save" => {
                                assert_eq!(result["saved"], true);
                                assert_eq!(result["file"], "synthetic.json");
                            }
                            "render" => assert_eq!(result["queued"], true),
                            _ => panic!("unexpected theme result"),
                        }
                    }
                    Err(error) => assert!(!expected, "{op}: {error}"),
                }
                assert_eq!(session.stamp(), stamp);
                assert!(!session.can_undo());
            };
        confirm("classic", true, &mut panel, &mut settings);
        assert!(settings.current.classic);
        confirm("new", true, &mut panel, &mut settings);
        assert!(!settings.current.classic);
        confirm("wear", true, &mut panel, &mut settings);
        assert!(settings.has_script_preview());
        assert!(settings.mcp_preview_id().is_none());
        settings.revert_mcp_theme();
        assert!(settings.has_script_preview());
        confirm("revert", true, &mut panel, &mut settings);
        assert!(!settings.has_script_preview());
        confirm("revert", true, &mut panel, &mut settings);
        assert!(settings.try_mcp_theme(&ctx, &ndms_mcp::theme_template(draft.clone()).unwrap()));
        confirm("revert", false, &mut panel, &mut settings);
        assert_eq!(settings.mcp_preview_id(), Some("synthetic"));
        settings.revert_mcp_theme();
        confirm("save", true, &mut panel, &mut settings);
        let path = dir.path().join("synthetic.json");
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&before).unwrap()["id"],
            "synthetic"
        );
        confirm("save", false, &mut panel, &mut settings);
        let Some(Err(message)) = &panel.feedback else {
            panic!("missing save failure")
        };
        assert!(
            message.contains(r#""saved":false"#)
                && message.contains(r#""file":null"#)
                && message.contains("validation")
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        confirm("render", true, &mut panel, &mut settings);
        confirm("wear", true, &mut panel, &mut settings);
        panel.suspend_interaction();
        settings.sync_os_appearance(&ctx);
        assert!(!settings.has_script_preview());
    }
}
