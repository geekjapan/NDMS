// SPDX-License-Identifier: AGPL-3.0-only

#[path = "offscreen/live.rs"]
mod live;
pub(crate) use live::PreviewScene;
#[path = "offscreen/raster.rs"]
mod raster;
#[path = "offscreen/script_previews.rs"]
mod script_previews;
pub(crate) use script_previews::ScriptPreviews;

use std::sync::Arc;

use eframe::egui::{self, Context, Pos2, Rect, vec2};
use ndms_mcp::{AppearanceLook, HostRequestError, ThemeDraft, ThemePreview, ThemePreviewSurface};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;

use crate::{
    Desktop, Modal, Transition, Workspace,
    arrangement::Selection,
    browser::BrowserState,
    song::{Assets, Song, Waveform},
    theme,
};

pub(crate) use self::raster::Canvas;

pub(crate) fn render_theme(
    preview: &ThemePreview,
    scene: PreviewScene,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Vec<u8>>, HostRequestError> {
    render_surfaces(preview, scene, cancelled, Canvas::png)
}

fn render_surfaces<T>(
    preview: &ThemePreview,
    scene: PreviewScene,
    cancelled: impl Fn() -> bool,
    finish: impl Fn(Canvas) -> Result<T, HostRequestError>,
) -> Result<Vec<T>, HostRequestError> {
    let (owner_look, appearance) = scene.look;
    let look = preview.look.unwrap_or(owner_look);
    let classic = look == AppearanceLook::Classic;
    let templates = theme::templates();
    let theme = if preview.theme.data() == templates.studio.data()
        || preview.theme.data() == templates.classic.data()
    {
        if classic {
            &templates.classic
        } else {
            &templates.studio
        }
    } else {
        // A built-in's own file shows that built-in in the look asked for (ThemeAccess.cs:89-95).
        let own = |variants: &&[ThemeDraft; 2]| {
            let file = variants[0].data();
            ["id", "colors", "font", "radius"]
                .iter()
                .all(|part| file[part] == preview.theme.data()[part])
        };
        templates
            .built_in
            .iter()
            .find(own)
            .map_or(&preview.theme, |variants| &variants[usize::from(classic)])
    };
    if !theme::SkinPreview::applicable(theme) {
        return Err(HostRequestError::Unavailable);
    }
    if cancelled() {
        return Err(HostRequestError::Disconnected);
    }
    let mut live = scene.live.map(|snapshot| snapshot.into_desktop(classic));
    preview
        .surfaces()
        .iter()
        .copied()
        .map(|surface| {
            if cancelled() {
                return Err(HostRequestError::Disconnected);
            }
            render_surface(
                &Context::default(),
                surface,
                look,
                theme,
                if preview.theme_accent || appearance.accent == theme::Accent::Orange {
                    None
                } else {
                    Some(appearance)
                },
                live.as_mut()
                    .and_then(|(desktop, sizes)| sizes.get(surface).map(|size| (desktop, size))),
                &cancelled,
            )
            .and_then(&finish)
        })
        .collect()
}

fn render_surface(
    ctx: &Context,
    surface: ThemePreviewSurface,
    look: AppearanceLook,
    theme: &ThemeDraft,
    accent: Option<theme::Appearance>,
    live: Option<(&mut Desktop, [usize; 2])>,
    cancelled: &impl Fn() -> bool,
) -> Result<Canvas, HostRequestError> {
    let classic = look == AppearanceLook::Classic;
    let mut appearance = accent.unwrap_or_default();
    if let Some((desktop, _)) = &live {
        appearance.clip_style = desktop.settings.current.appearance.clip_style;
        appearance.waveform_style = desktop.settings.current.appearance.waveform_style;
    }
    theme::apply_appearance(ctx, classic, appearance);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let _skin = theme::SkinPreview::apply(ctx, look, theme, accent.is_none())
        .ok_or(HostRequestError::Unavailable)?;
    let mut sample;
    let (desktop, [width, height]) = match live {
        Some(view) => view,
        None => {
            sample = sample_desktop(classic, surface);
            (&mut sample, surface_info(surface).1)
        }
    };
    let mut canvas = Canvas::new([width, height], ctx.style().visuals.panel_fill);
    let screen = Some(Rect::from_min_size(
        Pos2::ZERO,
        vec2(width as f32, height as f32),
    ));
    for frame in 0..3 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                max_texture_side: Some(1024),
                time: Some(f64::from(frame) / 60.0),
                ..Default::default()
            },
            |ctx| draw(desktop, ctx, surface),
        );
        canvas.update_textures(output.textures_delta)?;
        if frame == 2 {
            canvas.paint(
                ctx.tessellate(output.shapes, output.pixels_per_point),
                cancelled,
            )?;
        }
    }
    Ok(canvas)
}

fn surface_info(surface: ThemePreviewSurface) -> (&'static str, [usize; 2]) {
    use ThemePreviewSurface::*;
    match surface {
        Overview => ("Overview", [1200, 710]),
        TopBar => ("Top Bar", [1200, 68]),
        Arrangement => ("Arrangement", [1200, 430]),
        Mixer => ("Mixer", [1200, 520]),
        DeviceRack => ("Device Rack", [550, 420]),
        PianoRoll => ("Piano Roll", [1000, 385]),
        Browser => ("Browser", [260, 355]),
        Preferences => ("Preferences", [570, 620]),
        Menu => ("Menu", [320, 360]),
        Dialog => ("Dialog", [480, 240]),
    }
}

fn draw(desktop: &mut Desktop, ctx: &Context, surface: ThemePreviewSurface) {
    use ThemePreviewSurface::*;
    let mut actions = Vec::new();
    match surface {
        Overview => desktop.draw(ctx, &mut actions),
        TopBar => desktop.transport(ctx, &mut actions),
        Arrangement => desktop.timeline(ctx, &mut actions),
        Preferences => desktop.settings_window(ctx, true, &mut actions),
        Dialog => desktop.dialog(ctx, &mut actions),
        Menu => {
            egui::CentralPanel::default().show(ctx, |ui| {
                let frame = egui::Frame::menu(ui.style());
                egui::containers::menu::MenuConfig::new()
                    .style
                    .apply(ui.style_mut());
                frame.show(ui, |ui| desktop.file_menu(ui, &mut actions));
            });
        }
        Mixer | DeviceRack | PianoRoll | Browser => {
            let workspace = desktop.workspace.as_mut().expect("preview project");
            egui::CentralPanel::default().show(ctx, |ui| match surface {
                Mixer => {
                    crate::mixer::show(
                        ui,
                        &workspace.song,
                        &workspace.session,
                        workspace.selected_track(),
                        (&[], None),
                        false,
                    );
                }
                DeviceRack => desktop.device_editor.show(
                    ui,
                    &workspace.session,
                    workspace.selected_track(),
                    &mut Vec::new(),
                ),
                PianoRoll => {
                    workspace.editor.show(
                        ui,
                        &workspace.session,
                        &workspace.song,
                        &workspace.assets,
                        workspace.arrangement.selection,
                        desktop.playback.beat,
                    );
                }
                Browser => desktop.browser.show(
                    ui,
                    &workspace.session,
                    workspace.selected_track(),
                    desktop.playback.beat,
                ),
                _ => unreachable!(),
            });
        }
    }
}

fn sample_desktop(classic: bool, surface: ThemePreviewSurface) -> Desktop {
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.settings.current.classic = classic;
    desktop.browser_visible = true;
    desktop.browser = BrowserState::synthetic_preview();
    desktop.playback.beat = 3.5;
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let notes: Vec<_> = [0, 1, 2, 3]
        .into_iter()
        .flat_map(|beat| {
            [60, 64, 67].into_iter().map(move |pitch| {
                json!({
                    "pitch":pitch + (beat / 2) * 2, "start":beat, "length":0.66,
                    "velocity":0.6 + f64::from(beat) * 0.1,
                })
            })
        })
        .collect();
    let sample = "samples/preview-kick.wav";
    manifest["tracks"] = json!([
        {"name":"Keys", "type":1, "volume":0.75, "instrument":{"kind":0},
            "devices":[{"builtinKind":0},{"builtinKind":1}],
            "midiClips":[
                {"name":"Chords","startBeat":0,"lengthBeats":4,"notes":notes},
                {"name":"Chords B","startBeat":4,"lengthBeats":4,"notes":notes}
            ]},
        {"name":"Drums", "type":0, "volume":0.84, "audioClips":[
            {"name":"Kick texture","sample":sample,"startBeat":1,"lengthFrames":48000},
            {"name":"Kick texture","sample":sample,"startBeat":5,"lengthFrames":48000}
        ]},
        {"name":"Bass", "type":1, "volume":0.66, "pan":-0.12, "midiClips":[
            {"name":"Bass line","startBeat":2,"lengthBeats":6,"notes":[
                {"pitch":36,"start":0,"length":1,"velocity":0.78},
                {"pitch":38,"start":2,"length":1,"velocity":0.85}
            ]}
        ]},
        {"name":"Room", "type":2, "returnIndex":0, "volume":0.32},
    ]);
    let session = ProjectSession::new(
        document
            .with_manifest(manifest)
            .expect("synthetic manifest"),
    );
    let mut assets = Assets::empty(false);
    let frames = (0..48_000)
        .map(|sample| {
            let envelope = 1.0 - (sample % 12_000) as f32 / 12_000.0;
            let value = ((sample * 7 % 17) as f32 / 8.0 - 1.0) * envelope.powi(3);
            [value; 2]
        })
        .collect();
    assets.waveforms.insert(
        sample.into(),
        Ok(Arc::new(Waveform::from_audio(ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }))),
    );
    assets.validation = Some(Ok(192_000));
    let mut arrangement = crate::arrangement::Arrangement::default();
    arrangement.selection = Some(Selection {
        track: session.track_id(0).expect("synthetic keys"),
        clip: Some(0),
    });
    desktop.workspace = Some(preview_workspace(session, assets, arrangement));
    match surface {
        ThemePreviewSurface::Preferences => desktop.settings.open(),
        ThemePreviewSurface::Dialog => desktop.modal = Some(Modal::Changes(Transition::New)),
        _ => {}
    }
    desktop
}

fn preview_workspace(
    session: ProjectSession,
    assets: Assets,
    arrangement: crate::arrangement::Arrangement,
) -> Workspace {
    Workspace {
        known_instruments: crate::arrangement::add_track::instrument_devices(&session).collect(),
        song: Song::read(&session, &assets),
        session,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        working_copy: None,
        assets,
        arrangement,
        editor: Default::default(),
    }
}

#[cfg(test)]
#[path = "offscreen/appearance_tests.rs"]
mod appearance_tests;
