// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use ndms_io::{ChannelPair, IoError, Output, OutputSettings, enumerate};
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use std::{
    error::Error,
    thread,
    time::{Duration, Instant},
};

fn wait_for_callbacks(output: &Output, after: u64) {
    let deadline = Instant::now() + Duration::from_millis(500);
    while output.status().callback_count <= after && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let status = output.status();
    assert!(status.callback_count > after, "{status:?}");
    assert_eq!(status.error_count, 0, "{status:?}");
    assert!(!status.needs_reconnect, "{status:?}");
}

#[test]
#[ignore = "requires a live macOS stereo default output; opens a silent stream"]
fn inventories_and_reconnects_a_silent_output() -> Result<(), Box<dyn Error>> {
    let inventory = enumerate()?;
    let inventory_json = serde_json::to_value(&inventory)?;
    assert!(inventory_json["audio"].is_array());
    assert!(inventory_json["midi"]["inputs"].is_array());
    assert!(inventory_json["midi"]["outputs"].is_array());
    assert_eq!(inventory.midi.backend, Some("CoreMIDI"));

    let doc = ProjectDocument::new();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let mut output = Output::open_default(&doc, stamp)?;
    wait_for_callbacks(&output, 0);
    assert!(
        inventory
            .audio
            .iter()
            .any(|device| { device.is_default_output && device.id == output.config().device_id })
    );
    assert!(!output.control().snapshot().playing);

    let settings = OutputSettings {
        device_id: Some(output.config().device_id.clone()),
        sample_rate: Some(output.sample_rate()),
        buffer_frames: output.config().buffer_frames,
        pair: ChannelPair { left: 1, right: 0 },
        cue_pair: None,
    };
    let missing = OutputSettings {
        device_id: Some("coreaudio:ndms-test-no-physical-device".into()),
        ..settings.clone()
    };
    let before = output.status().callback_count;
    assert!(matches!(
        output.reconnect(&doc, stamp, &missing),
        Err(IoError::AudioDeviceUnavailable(_))
    ));
    wait_for_callbacks(&output, before);
    assert_eq!(output.config().pair, ChannelPair::default());

    let reopened = output.reconnect(&doc, stamp, &settings)?;
    wait_for_callbacks(&output, 0);
    assert_eq!(Some(&reopened.device_id), settings.device_id.as_ref());
    assert_eq!(Some(reopened.sample_rate), settings.sample_rate);
    assert_eq!(reopened.buffer_frames, settings.buffer_frames);
    assert_eq!(reopened.pair, settings.pair);
    assert!(!output.control().snapshot().playing);
    assert_eq!(output.control().snapshot().peak, [0.0; 2]);

    let status = output.status();
    println!(
        "audio_devices={} midi_inputs={} midi_outputs={} rate={} channels={} callback_frames={:?} estimated_latency_frames={:?} reopened_callbacks={}",
        inventory.audio.len(),
        inventory.midi.inputs.len(),
        inventory.midi.outputs.len(),
        reopened.sample_rate,
        reopened.channels,
        status.callback_frames,
        status.latency_frames,
        status.callback_count,
    );
    Ok(())
}
