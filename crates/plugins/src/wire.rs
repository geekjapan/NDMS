// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    BinaryFormat, EditorInfo, EditorKeyEvent, EditorMoves, MidiEvent, ParameterEvent,
    PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState, ProcessingStatus,
    RegisteredUnit, UnitKey,
};

const MAGIC: [u8; 4] = *b"NDP3";
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// Only a plug-in state may be larger than other messages. Its Base64 text is the largest part.
const MAX_STATE_MESSAGE_BYTES: usize = PluginState::MAX_BYTES.div_ceil(3) * 4 + 1024;
const STATE_MESSAGES: [&[u8]; 2] = [br#"{"op":"restore_state","#, br#"{"result":"state","#];
pub const MAX_EDITOR_PREVIEW_BYTES: usize = 48 * 1024;
pub const MAX_EVENTS: usize = 64;
pub const MAX_MIDI_EVENTS: usize = 128;
pub const MAX_EDITOR_MOVES: usize = 1024;
/// The most Audio Units in one reply, so that long names and paths still fit in a message.
pub const MAX_LISTED_UNITS: usize = 256;
pub const WORKER_ARGUMENT: &str = "--worker-v3";

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Scan,
    Probe {
        id: PluginId,
    },
    Open {
        id: PluginId,
        #[serde(with = "sample_rate")]
        sample_rate: f64,
    },
    ScanBinary {
        format: BinaryFormat,
        path: PathBuf,
    },
    ProbeBinary {
        id: PluginId,
        path: PathBuf,
    },
    OpenBinary {
        id: PluginId,
        path: PathBuf,
        #[serde(with = "sample_rate")]
        sample_rate: f64,
    },
    Process {
        input: Vec<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sidechain: Option<Vec<[f32; 2]>>,
        events: Vec<ParameterEvent>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        midi: Vec<MidiEvent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<crate::PluginTransport>,
    },
    GetParameter {
        id: u32,
    },
    ParameterText {
        id: u32,
    },
    TakeLastTouched,
    SetSleepMode {
        automatic: bool,
    },
    SetParameter {
        id: u32,
        value: f32,
    },
    SaveState,
    RestoreState(PluginState),
    Reset,
    SetAudioWorkgroup {
        device_uid: Option<String>,
    },
    SetOffline {
        offline: bool,
        // Existing v3 requests expect Done. Opt in to Info for mode-dependent latency.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        return_info: bool,
    },
    OpenEditor,
    EditorStatus,
    SetEditorPreviewCapture {
        enabled: bool,
    },
    TakeEditorPreview,
    SetEditorHold {
        held: bool,
    },
    ProcessingStatus,
    ServiceEditor {
        claimed: Vec<i32>,
    },
    TakeEditorMoves,
    CloseEditor,
    Close,
    /// Reads the macOS list of Audio Units without loading any of them.
    ListRegistered {
        skip: usize,
    },
    ProbeRegistered {
        unit: UnitKey,
    },
    OpenRegistered {
        unit: UnitKey,
        #[serde(with = "sample_rate")]
        sample_rate: f64,
    },
}

/// Capabilities are negotiated once at open. Legacy v3 clients ignore extra info fields.
#[derive(Serialize)]
pub struct OpenInfo {
    #[serde(flatten)]
    pub info: PluginInfo,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub supports_au_workgroup: bool,
}

impl<'de> Deserialize<'de> for OpenInfo {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        // Flattening buffers decimal parameters as maps with serde_json's arbitrary_precision.
        // Decode their native types directly while keeping the flat v3 message.
        #[derive(Deserialize)]
        struct Fields {
            descriptor: PluginDescriptor,
            #[serde(with = "sample_rate")]
            sample_rate: f64,
            latency_frames: u32,
            parameter_timing: crate::ParameterTiming,
            #[serde(default)]
            supports_offline_info: bool,
            #[serde(default)]
            instrument: bool,
            parameters: Vec<crate::ParameterInfo>,
            #[serde(default)]
            supports_au_workgroup: bool,
        }
        let fields = Fields::deserialize(input)?;
        Ok(Self {
            info: PluginInfo {
                descriptor: fields.descriptor,
                sample_rate: fields.sample_rate,
                latency_frames: fields.latency_frames,
                parameter_timing: fields.parameter_timing,
                supports_offline_info: fields.supports_offline_info,
                instrument: fields.instrument,
                parameters: fields.parameters,
            },
            supports_au_workgroup: fields.supports_au_workgroup,
        })
    }
}

pub type Reply = Response<PluginInfo>;
pub type OpenReply = Response<OpenInfo>;

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "result",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Response<I> {
    Catalog(Vec<PluginDescriptor>),
    Info(I),
    Audio(Vec<[f32; 2]>),
    Parameter(f32),
    ParameterText(String),
    LastTouched(Option<u32>),
    State(PluginState),
    Editor(Option<EditorInfo>),
    EditorPreview(Option<Vec<u8>>),
    ProcessingStatus(ProcessingStatus),
    EditorEvents {
        window: Option<EditorInfo>,
        events: Vec<EditorKeyEvent>,
    },
    EditorMoves(EditorMoves),
    Done,
    Error(String),
    Rejected(String),
    Registered(Vec<RegisteredUnit>),
}

pub(crate) mod sample_rate {
    use serde::{Deserialize, Deserializer, Serializer, de, ser};

    pub(crate) fn valid(rate: f64) -> bool {
        rate > 0.0 && rate <= f64::from(u32::MAX)
    }

    pub(crate) fn serialize<S: Serializer>(rate: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if !valid(*rate) {
            return Err(ser::Error::custom("invalid sample rate"));
        }
        if rate.fract() == 0.0 {
            serializer.serialize_u32(*rate as u32)
        } else {
            // Parsing the string as f64 round-trips every bit and old v3 workers reject it.
            serializer.collect_str(rate)
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Encoded {
            Integer(u32),
            Fractional(String),
        }

        let rate = match Encoded::deserialize(deserializer)? {
            Encoded::Integer(rate) => f64::from(rate),
            Encoded::Fractional(rate) => rate.parse::<f64>().map_err(de::Error::custom)?,
        };
        if !valid(rate) {
            return Err(de::Error::custom("invalid sample rate"));
        }
        Ok(rate)
    }
}

/// Resolves only the explicitly selected artifact. The caller grants permission to run its code.
pub fn select_binary(format: BinaryFormat, path: &Path) -> Result<PathBuf, PluginError> {
    let artifact = path.canonicalize()?;
    let metadata = artifact.metadata()?;
    let extension = artifact.extension().and_then(|value| value.to_str());
    let valid = match format {
        BinaryFormat::Au => {
            cfg!(target_os = "macos") && metadata.is_dir() && extension == Some("component")
        }
        BinaryFormat::Vst3 => {
            (metadata.is_dir() || cfg!(windows) && metadata.is_file()) && extension == Some("vst3")
        }
        BinaryFormat::Vst2 => {
            (metadata.is_file() && matches!(extension, Some("dylib" | "so" | "dll")))
                || (cfg!(target_os = "macos") && metadata.is_dir() && extension == Some("vst"))
        }
    };
    if !valid {
        return Err(PluginError::InvalidRequest(
            "selected path does not match the plugin format",
        ));
    }
    Ok(artifact)
}

pub fn read<T: DeserializeOwned>(reader: &mut impl Read) -> Result<Option<T>, PluginError> {
    let mut header = [0; 8];
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    reader.read_exact(&mut header[1..])?;
    if header[..4] != MAGIC {
        return Err(PluginError::Protocol("unsupported wire header"));
    }
    let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
    let mut bytes = vec![0; len.min(MAX_MESSAGE_BYTES)];
    if len > MAX_STATE_MESSAGE_BYTES {
        return Err(PluginError::Protocol("message too large"));
    }
    reader.read_exact(&mut bytes)?;
    check_size(len, &bytes)?;
    // Grow with the bytes that arrive rather than with the size that the peer claims.
    let rest = len - bytes.len();
    if reader.take(rest as u64).read_to_end(&mut bytes)? < rest {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn check_size(len: usize, start: &[u8]) -> Result<(), PluginError> {
    let state = || STATE_MESSAGES.iter().any(|name| start.starts_with(name));
    if len <= MAX_MESSAGE_BYTES || len <= MAX_STATE_MESSAGE_BYTES && state() {
        Ok(())
    } else {
        Err(PluginError::Protocol("message too large"))
    }
}

pub fn write(writer: &mut impl Write, message: &impl Serialize) -> Result<(), PluginError> {
    let bytes = serde_json::to_vec(message)?;
    check_size(bytes.len(), &bytes)?;
    writer.write_all(&MAGIC)?;
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_workgroup_transfers_only_a_device_uid_or_null() {
        for uid in [Some("出力-1"), None] {
            let mut bytes = Vec::new();
            write(
                &mut bytes,
                &Request::SetAudioWorkgroup {
                    device_uid: uid.map(str::to_owned),
                },
            )
            .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes[8..]).unwrap(),
                serde_json::json!({"op": "set_audio_workgroup", "args": {"device_uid": uid}})
            );
            let Some(Request::SetAudioWorkgroup { device_uid }) = read(&mut &bytes[..]).unwrap()
            else {
                panic!("expected a workgroup notification");
            };
            assert_eq!(device_uid.as_deref(), uid);
        }
        for invalid in [
            r#"{"op":"set_audio_workgroup","args":{"device_uid":1234}}"#,
            r#"{"op":"set_audio_workgroup","args":{"device_uid":null,"pointer":1234}}"#,
        ] {
            assert!(serde_json::from_str::<Request>(invalid).is_err());
        }
    }

    #[test]
    fn editor_preview_fits_the_v3_frame_in_the_worst_case() {
        let preview = vec![255; MAX_EDITOR_PREVIEW_BYTES];
        let mut frame = Vec::new();
        write(&mut frame, &Reply::EditorPreview(Some(preview.clone()))).unwrap();
        let Some(Reply::EditorPreview(Some(decoded))) = read(&mut frame.as_slice()).unwrap() else {
            panic!("wrong reply");
        };
        assert_eq!(decoded, preview);
    }

    #[test]
    fn f2252_only_plugin_states_may_exceed_the_message_size() {
        let id = PluginId::Vst2(42);
        let bytes: Vec<u8> = (0..1_000_000u32).map(|i| ((i * 31) >> 3) as u8).collect();
        let state = PluginState::from_bytes(id, bytes.clone()).unwrap();
        let mut frame = Vec::new();
        write(&mut frame, &Request::RestoreState(state.clone())).unwrap();
        let Some(Request::RestoreState(sent)) = read(&mut frame.as_slice()).unwrap() else {
            panic!("wrong request");
        };
        assert_eq!(sent.as_bytes(), bytes);
        frame.clear();
        write(&mut frame, &Reply::State(state)).unwrap();
        let Some(Reply::State(saved)) = read(&mut frame.as_slice()).unwrap() else {
            panic!("wrong reply");
        };
        assert_eq!((saved.plugin_id(), saved.as_bytes()), (id, &bytes[..]));
        assert!(read::<Reply>(&mut &frame[..frame.len() - 1]).is_err());

        // A small state keeps the list that older workers read.
        let small = Request::RestoreState(PluginState::from_bytes(id, vec![1, 2]).unwrap());
        let text = r#"{"op":"restore_state","args":{"id":"vst2:0000002a","bytes":[1,2]}}"#;
        assert_eq!(serde_json::to_string(&small).unwrap(), text);

        let long = Reply::Error("a".repeat(MAX_MESSAGE_BYTES));
        assert!(write(&mut Vec::new(), &long).is_err());
        let long = serde_json::to_vec(&long).unwrap();
        for (len, body) in [
            (long.len(), &long[..]),
            (MAX_STATE_MESSAGE_BYTES + 1, &frame[8..]),
        ] {
            let mut frame = Vec::from(&MAGIC[..]);
            frame.extend((len as u32).to_le_bytes());
            frame.extend(body);
            assert!(matches!(
                read::<Reply>(&mut frame.as_slice()),
                Err(PluginError::Protocol("message too large"))
            ));
        }
    }

    #[test]
    fn integer_open_keeps_the_v3_frame_and_fractional_open_round_trips_exactly() {
        let id = PluginId::AppleLowPass;
        let rate = 48_000.0;
        let mut bytes = Vec::new();
        write(
            &mut bytes,
            &Request::Open {
                id,
                sample_rate: rate,
            },
        )
        .unwrap();
        let legacy = format!(r#"{{"op":"open","args":{{"id":"{id}","sample_rate":48000}}}}"#);
        assert_eq!(&bytes[..4], b"NDP3");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
            legacy.len()
        );
        assert_eq!(&bytes[8..], legacy.as_bytes());

        for rate in [0.5, 48_000.5_f64, 48_000.5_f64.next_up()] {
            bytes.clear();
            write(
                &mut bytes,
                &Request::Open {
                    id,
                    sample_rate: rate,
                },
            )
            .unwrap();
            let Some(Request::Open { sample_rate, .. }) = read(&mut bytes.as_slice()).unwrap()
            else {
                panic!("expected open request");
            };
            assert_eq!(sample_rate.to_bits(), rate.to_bits());
        }
    }

    #[test]
    fn integer_info_preserves_the_v3_integer_token() {
        let info = Reply::Info(PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument: false,
                id: PluginId::AppleLowPass,
                name: "fixture".into(),
                vendor: None,
                category: None,
                version: 1,
            },
            sample_rate: 48_000.0,
            latency_frames: 0,
            parameter_timing: crate::ParameterTiming::BlockStart,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![crate::ParameterInfo {
                id: 42,
                name: "Gain".into(),
                min: -1.0,
                max: 1.0,
                default: 0.125,
            }],
        });
        let bytes = serde_json::to_string(&info).unwrap();
        assert!(bytes.contains(r#""sample_rate":48000,"#));
        let OpenReply::Info(mut opened) = serde_json::from_str(&bytes).unwrap() else {
            panic!("expected legacy information");
        };
        assert!(!opened.supports_au_workgroup);
        assert_eq!(opened.info.parameters[0].default, 0.125);
        opened.supports_au_workgroup = true;
        let current = serde_json::to_string(&OpenReply::Info(opened)).unwrap();
        let Reply::Info(legacy) = serde_json::from_str(&current).unwrap() else {
            panic!("old client could not read new information");
        };
        assert_eq!(serde_json::to_string(&Reply::Info(legacy)).unwrap(), bytes);
    }

    #[test]
    fn catalog_vendor_and_category_are_compatible_with_older_worker_replies() {
        let old =
            r#"{"result":"catalog","data":[{"id":"vst2:0000002a","name":"Fixture","version":1}]}"#;
        let mut frame = Vec::from(&MAGIC[..]);
        frame.extend((old.len() as u32).to_le_bytes());
        frame.extend(old.as_bytes());
        let Some(Reply::Catalog(mut catalog)) = read(&mut frame.as_slice()).unwrap() else {
            panic!("expected a catalog reply");
        };
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].id, PluginId::Vst2(42));
        assert_eq!(catalog[0].sidechain, None);
        assert_eq!(catalog[0].vendor, None);
        assert_eq!(catalog[0].category, None);

        catalog[0].sidechain = Some(crate::SidechainInput::Mono);
        catalog[0].vendor = Some("Fixture Audio".into());
        catalog[0].category = Some("Fx|Reverb".into());
        frame.clear();
        write(&mut frame, &Reply::Catalog(catalog)).unwrap();
        let Some(Reply::Catalog(catalog)) = read(&mut frame.as_slice()).unwrap() else {
            panic!("expected a catalog reply");
        };
        assert_eq!(catalog[0].sidechain, Some(crate::SidechainInput::Mono));
        assert_eq!(catalog[0].vendor.as_deref(), Some("Fixture Audio"));
        assert_eq!(catalog[0].category.as_deref(), Some("Fx|Reverb"));
    }

    #[test]
    fn process_omits_an_unconnected_key_for_legacy_v3_workers() {
        let old = r#"{"op":"process","args":{"input":[[0.5,0.25]],"events":[]}}"#;
        let mut block: Request = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&block).unwrap(), old);
        let Request::Process { sidechain, .. } = &mut block else {
            panic!()
        };
        *sidechain = Some(vec![[0.125, -0.25]]);
        let bytes = serde_json::to_vec(&block).unwrap();
        let Request::Process { sidechain, .. } = serde_json::from_slice(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(sidechain.unwrap(), [[0.125, -0.25]]);
    }

    #[test]
    fn invalid_fractional_open_frames_fail_decoding() {
        let id = PluginId::AppleLowPass;
        for rate in [
            r#""NaN""#,
            r#""inf""#,
            r#""-0.5""#,
            r#""0""#,
            r#""4294967296""#,
            r#""abc""#,
            "48000.5",
        ] {
            let frame = format!(r#"{{"op":"open","args":{{"id":"{id}","sample_rate":{rate}}}}}"#);
            assert!(serde_json::from_str::<Request>(&frame).is_err(), "{rate}");
        }
    }
}
