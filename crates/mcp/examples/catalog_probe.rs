// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ndms_mcp::{
    AppearanceLook, AppearanceView, ApprovedDeviceSource, ApprovedModelInventory, ApprovedSample,
    ApprovedSampleCatalog, AssetStatus, AudioInputView, CpuLoad, CustomDeviceStatus,
    DownloadCatalog, DownloadEntry, DownloadSource, EngineDiagnosticsView, HostRequestError,
    McpServer, MeterLevels, MeterView, SessionActionKind, SessionRuntimeView, Toolsets,
    TransportCommand, TransportView, UserTool,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use ndms_transport::{PlaybackState, Transport};
use serde_json::json;

#[path = "support/automation.rs"]
mod automation;
#[path = "support/catalog_assets.rs"]
mod catalog_assets;
#[path = "support/catalog_render.rs"]
mod catalog_render;
#[path = "support/plugins.rs"]
mod plugins;
#[path = "support/theme.rs"]
mod theme;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [selection, fixture] = &args[..] else {
        return Err(
            "usage: catalog_probe TOOLSETS baseline|approved|synthetic-assets|offline-render"
                .into(),
        );
    };
    let approved = match fixture.as_str() {
        "baseline" => false,
        "approved" | "synthetic-assets" | "offline-render" => true,
        _ => return Err("Unknown catalog fixture".into()),
    };
    let mut manifest = json!({
        "formatVersion":39,
        "master":{"devices":[{"builtinKind":-1,"pluginId":automation::PLUGIN}]},
        "tracks":[{"type":0,"name":"Synthetic catalog scope","devices":[{"builtinKind":28}]}]
    });
    if fixture == "synthetic-assets" {
        manifest["tracks"][0]["devices"]
            .as_array_mut()
            .expect("fixture devices")
            .push(json!({"builtinKind":-1,"pluginId":automation::PLUGIN,"bypassed":true}));
    }
    let mut render = if fixture == "offline-render" {
        manifest["master"] = json!({});
        manifest["tracks"][0]["devices"] = json!([]);
        Some(catalog_render::Owner::new()?)
    } else {
        None
    };
    let document = ProjectDocument::new().with_manifest(manifest)?;
    let mut session = ProjectSession::new(document);
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse(selection)?)?;
    if approved {
        publish(&mut server, &session)?;
    }
    let assets = if fixture == "synthetic-assets" {
        let device = session
            .track_id(0)
            .and_then(|track| session.device_id(track, DeviceKind::Audio, 1))
            .ok_or("Missing fixture plug-in")?;
        session.set_plugin_state(session.stamp(), device, b"original state")?;
        session.set_plugin_state(session.stamp(), device, b"published state")?;
        let assets = catalog_assets::Assets::new()?;
        assets.publish(&mut server, &session)?;
        Some(assets)
    } else {
        None
    };
    let render_enabled = render.is_some();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000)?;
    let transport_view = |transport: &Transport| TransportView {
        playing: transport.state() != PlaybackState::Stopped,
        position_beats: transport.position_beats(),
    };
    let mut runtime = (approved && server.has_toolset("session")).then(|| SessionRuntimeView {
        stamp: session.stamp(),
        position_beats: 0.,
        active_slots: vec![],
    });
    server.set_session_runtime(runtime.clone())?;
    server.poll(&mut session);
    println!("{}", server.local_addr());
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| -> io::Result<()> {
        scope.spawn(|| {
            let _ = io::stdin().read(&mut [0]);
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            if let Some(view) = &mut runtime {
                if let Some(owner) = &render {
                    *view = owner.view(&session);
                    server.set_session_runtime(Some(view.clone()))?;
                } else if view.stamp != session.stamp() {
                    view.stamp = session.stamp();
                    server.set_session_runtime(Some(view.clone()))?;
                }
            }
            server.poll_with_host_requests(
                &mut session,
                transport_view(&transport),
                |_, command| {
                    if !render_enabled {
                        return Err("Catalog fixture does not play audio".into());
                    }
                    match command {
                        TransportCommand::Play => transport.play(false),
                        TransportCommand::Stop => transport.stop(),
                        TransportCommand::Seek { beat } => {
                            transport.seek(beat).map_err(|error| error.to_string())?;
                        }
                    }
                    Ok(transport_view(&transport))
                },
                |session, invoke| invoke.finish(Ok(json!({"synthetic":true})), session.stamp()),
                |session, invoke| {
                    if let Some(owner) = &mut render {
                        owner.apply(session, invoke);
                    } else if let Some(assets) = &assets {
                        assets.apply(session, invoke);
                    } else {
                        invoke.finish(Err(HostRequestError::Unavailable), session.stamp());
                    }
                },
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    })?;
    Ok(())
}

fn publish(
    server: &mut McpServer,
    session: &ProjectSession,
) -> Result<(), Box<dyn std::error::Error>> {
    let stamp = session.stamp();
    let track = session.track_id(0).ok_or("Missing fixture track")?;
    server.enable_transport_commands(true);
    plugins::publish(server, session);
    automation::publish(server, session);
    if server.has_toolset("controllers") {
        server.set_controller_grants(ndms_mcp::ControllerGrants {
            share: true,
            change: true,
            remove: true,
            simulate: true,
            reload_scope: Some(1),
        });
    }
    if server.has_toolset("project") {
        let version = ndms_mcp::ProjectVersion::from_metadata(ndms_mcp::VersionMetadata {
            id: "fixture-1",
            parent: None,
            saved_at: "2026-01-01T00:00:00Z",
            label: None,
            note: None,
            starred: false,
            current: true,
            can_open: true,
        })
        .ok_or("Invalid fixture version")?;
        server.set_project_history(Some(ndms_mcp::ProjectHistoryView {
            stamp,
            saved: true,
            history_enabled: true,
            saves_in_place: true,
            allow_requests: true,
            allow_annotation: true,
            versions: vec![version].into(),
        }))?;
    }
    if server.has_toolset("mixer") || server.has_toolset("arrangement") {
        server.set_midi_route_view(Some(ndms_mcp::MidiRouteView {
            generation: stamp.generation,
            selected_inputs: Vec::new(),
            selected_outputs: vec![ndms_mcp::SelectedMidiOutput {
                project_uid: "24".into(),
                handle: 25,
                name: String::new(),
                allow_edit: true,
            }],
            allow_input_edit: true,
            allow_role_edit: true,
            allow_role_delete: true,
        }));
    }
    server.set_device_actions_generation(Some(stamp.generation));
    if server.has_toolset("core") || server.has_toolset("session") {
        server.set_recorder_requests_enabled(true);
    }
    if server.has_toolset("session") {
        server.set_session_actions(&[
            SessionActionKind::LaunchScene,
            SessionActionKind::LaunchSlot,
            SessionActionKind::LaunchSlotVelocity,
            SessionActionKind::ReleaseSlot,
            SessionActionKind::StopSlot,
            SessionActionKind::StopScene,
            SessionActionKind::StopAll,
            SessionActionKind::CancelScene,
            SessionActionKind::CancelSlot,
            SessionActionKind::BackToArrangement,
        ]);
    }
    if server.has_toolset("mixer") {
        let levels = MeterLevels {
            peak_l: 0.,
            peak_r: 0.,
            rms_l: 0.,
            rms_r: 0.,
        };
        server.set_meter_view(Some(MeterView {
            stamp,
            master: levels,
            tracks: [(track, levels)].into(),
        }))?;
        server.set_audio_input_view(Some(AudioInputView {
            stamp,
            channels: vec![],
        }))?;
        server.enable_monitor_control(true);
    }
    if server.has_toolset("settings") {
        server.set_appearance_view(Some(AppearanceView {
            stored: AppearanceLook::New,
            worn: AppearanceLook::New,
        }));
        server.set_appearance_requests_enabled(true);
        server.set_theme_templates(Some(theme::templates()), None);
        server.set_theme_save_enabled(true);
        server.set_theme_render_enabled(true);
        server.set_system_fonts(Some(vec!["Synthetic Font".into()].into()))?;
        server.set_engine_diagnostics(Some(EngineDiagnosticsView {
            stamp,
            sample_rate: 48_000,
            xruns: 0,
            cpu_load: Some(CpuLoad {
                dsp_load: 0.,
                process_cpu: None,
                logical_cpus: 1,
            }),
        }))?;
    }
    if server.has_toolset("scripting") {
        server.set_script_drafts_enabled(true);
        server.publish_script_source(Some(ndms_mcp::ApprovedUserToolSource {
            stamp,
            id: "5c88e6e8-fd2c-49c6-b5a5-3a0a87eeb769".into(),
            name: "Inventory fixture".into(),
            slug: "inventory_fixture".into(),
            patch: false,
            draft: None,
            read_only: true,
            source: "tool({name:'Inventory fixture', run(){ return 1; }});".into(),
            declaration_json:
                r#"{"name":"Inventory fixture","can":"read","schema":{"type":"object"}}"#.into(),
        }))?;

        let device = session
            .device_id(track, DeviceKind::Audio, 0)
            .ok_or("Missing fixture device")?;
        server.set_device_sources(vec![ApprovedDeviceSource {
            stamp,
            device,
            source: None,
            draft: None,
            state: CustomDeviceStatus::Untrusted,
            params: vec![],
        }])?;
        server.publish_user_tools(vec![UserTool {
            name: "user_inventory_fixture".into(),
            description: "Read a synthetic tool publication.".into(),
            input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
            read_only: true,
        }])?;
    }
    if server.has_toolset("library") {
        server.set_sample_catalog(Some(ApprovedSampleCatalog::new(
            vec![ApprovedSample {
                id: "inventory-audio".into(),
                name: "Sample 1".into(),
                kind: ndms_mcp::SampleKind::Unknown,
                bpm: 0.,
                key: None,
                duration_sec: 1.,
                bpm_source: ndms_mcp::TempoSource::Unknown,
                timbre: None,
            }],
            0,
        )?))?;
        if server.has_toolset("settings") {
            server.set_file_preview_assets(stamp, &["ndms-sample:inventory-audio".into()])?;
        }
    }
    let instruments = server.has_toolset("instruments");
    server.set_factory_kit_requests_enabled(instruments);
    if instruments {
        server.set_rhythm_audition(Some(stamp.generation));
        use ndms_mcp::{MosaicImportFormat, MosaicImportGrant};
        server.set_mosaic_import_publication(
            stamp,
            &[
                MosaicImportGrant {
                    format: MosaicImportFormat::Sf2,
                    reference: "ndms-mosaic:catalog-sf2".into(),
                },
                MosaicImportGrant {
                    format: MosaicImportFormat::Sfz,
                    reference: "ndms-mosaic:catalog-sfz".into(),
                },
            ],
        )?;
        server.set_mosaic_preset_publication(Some((0, &[])), true)?;
    }
    if instruments || server.has_toolset("session") || server.has_toolset("devices") {
        let references = if server.has_toolset("library") {
            vec!["ndms-sample:inventory-audio".into()]
        } else {
            Vec::new()
        };
        server.set_sample_load_publication(session.stamp(), instruments, &references)?;
    }
    if cfg!(feature = "local-models") && server.has_toolset("ai") {
        match server.set_model_inventory(Some(ApprovedModelInventory {
            runtime: AssetStatus::Verified,
            basic_pitch: AssetStatus::Verified,
            ht_demucs: AssetStatus::Verified,
            manual_search: AssetStatus::Missing,
        })) {
            Ok(()) => server.set_analysis_requests(Some(session.stamp())),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error.into()),
        }
    }
    server.set_export_requests_enabled(true);
    server.set_user_presets(Some(&[]));
    server.set_preset_save_enabled(true);
    server.set_download_catalog(Some(DownloadCatalog::new(
        vec![DownloadEntry {
            source: DownloadSource::Skills,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            version: "1.0.0".into(),
            installed_version: Some("1.0.0".into()),
            available: false,
        }],
        false,
    )?));
    server.set_download_requests_enabled(true);
    Ok(())
}
