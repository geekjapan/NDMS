// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{BinaryFormat, PluginId};

#[cfg(target_os = "linux")]
#[test]
fn linux_clients_cannot_stage_a_native_component() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Gain.component");
    std::fs::create_dir(&bundle).unwrap();
    std::fs::write(bundle.join("fixture"), "au:aufx:GAIN:Demo").unwrap();
    assert!(ndms_plugins::StagedBinary::stage(BinaryFormat::Au, &bundle).is_err());
    assert!(ndms_plugins::wire::select_binary(BinaryFormat::Au, &bundle).is_err());
}

#[test]
fn audio_unit_ids_preserve_type_and_fourcc_across_wire_and_project_text() {
    for text in [
        "au:aufx:NdG1:Acme",
        "au:aumf:NdG1:Acme",
        "au:aumu:NdG1:Acme",
        "au:aufx:FOO :M  X",
    ] {
        let id = text.parse::<PluginId>().unwrap();
        assert_eq!(id.binary_format(), Some(BinaryFormat::Au));
        assert_eq!(id.to_string(), text);
        assert!(id.supports_role(text.starts_with("au:aumu:")));
        assert!(!id.supports_role(!text.starts_with("au:aumu:")));
        let codes = id.audio_unit_codes().unwrap();
        assert_eq!(codes[0], text.as_bytes()[3..7]);
        assert_eq!(codes[1], text.as_bytes()[8..12]);
        assert_eq!(codes[2], text.as_bytes()[13..17]);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<PluginId>(&json).unwrap(), id);
    }
    let stock = "au:aufx:lpas:appl".parse::<PluginId>().unwrap();
    assert_eq!(stock, PluginId::AppleLowPass);
    assert_eq!(stock.binary_format(), None);
    for invalid in [
        "au:aufx:abc:Acme",
        "au:aufx:abcde:Acme",
        "au:aufx:abcd:abc\n",
        "au:aufx:abcd:Acme:",
        "au:aufx:a:bc:Acme",
        "au:aufx:abcd:éé",
        "au:aumf:abcd:Abc",
        "au:auou:abcd:Acme",
        "au:aumu::Acme",
    ] {
        assert!(invalid.parse::<PluginId>().is_err(), "{invalid:?}");
    }
}

#[cfg(unix)]
#[test]
fn an_effect_id_never_grants_permission_to_probe_open_or_play() {
    use ndms_plugins::{
        PlaybackConfig, PluginError, PluginHost, probe, start_playback_for_callback,
    };
    use std::{path::Path, time::Duration};
    let worker = Path::new("/nonexistent/ndms-synthetic-worker");
    let timeout = Duration::from_secs(1);
    for text in [
        "au:aufx:NdG1:Acme",
        "au:aumf:NdG1:Acme",
        "au:aufx:xxxx:appl",
    ] {
        let id = text.parse().unwrap();
        assert!(matches!(
            probe(worker, id, timeout),
            Err(PluginError::InvalidRequest(_))
        ));
        assert!(matches!(
            PluginHost::open(worker, id, 48_000, timeout),
            Err(PluginError::InvalidRequest(_))
        ));
        let config = PlaybackConfig {
            worker: worker.into(),
            id,
            sample_rate: 48_000,
            initial_state: None,
            timeout,
        };
        assert!(matches!(
            start_playback_for_callback(config, 128),
            Err(PluginError::InvalidRequest(_))
        ));
    }
}
