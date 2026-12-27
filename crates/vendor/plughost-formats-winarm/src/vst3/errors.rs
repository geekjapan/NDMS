use std::fmt;

use plughost_core::{FailureKind, InputError, Layout, SampleFormat};

use crate::errors::{
    ACTIVATE, CLOSED, INPUT, NO_EDITOR, NOT_PREPARED, PARAMETER_CONVERSION, PARAMETER_RESULT,
    PROCESS, STATE_PURPOSE_UNSUPPORTED, state_too_large,
};
use plughost_core::messages::{MAIN_BUS, STATE_MISMATCH, UNKNOWN_EVENT_PORT};

/// The diagnostic for live MIDI controllers dropped before they reached the plugin's MIDI learn,
/// since the last report.
pub(crate) fn midi_learn_dropped(count: u64) -> String {
    format!(
        "live MIDI controllers beyond what the plugin's MIDI learn takes between idle calls were not delivered: {count}"
    )
}

/// VST3 loading, lifecycle, processing, state, and editor failures.
#[derive(Debug)]
pub(crate) enum Vst3Error {
    AudioBusMetadata,
    AudioConfigurationsUnsupported,
    UnknownAudioBus {
        /// Requested native audio bus ID.
        id: u64,
    },
    AudioBusActivation {
        /// Requested native audio bus ID.
        id: u64,
        /// The native result code returned by the plugin.
        code: i32,
    },
    BypassUnsupported,
    FactoryPresetsUnsupported,
    InvalidFactoryPreset,
    FactoryPresetMetadata,
    ParameterGroups,
    Input(InputError),
    StatePurposeUnsupported,
    ParameterConversion,
    ParameterResult,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    BundleOpen,
    BundleLoad(Option<Box<dyn std::error::Error + Send + Sync>>),
    NoEntryPoint(&'static str),
    EntryFailed,
    NoFactory,
    ClassNotFound(String),
    CreateComponent,
    /// The component failed to initialize. The payload is a native result code.
    InitializeComponent(i32),
    NoAudioProcessor,
    CreateController,
    /// The edit controller failed to initialize. The payload is a native result code.
    InitializeController(i32),
    SampleFormatUnsupported(SampleFormat),
    ProcessModeUnsupported(plughost_core::ProcessMode),
    NoBus(Layout),
    LayoutRefused {
        /// The layout the host requested.
        requested: Layout,
        /// The channel count the plugin exposed instead.
        plugin_channels: usize,
    },
    /// The plugin rejected the processing setup (sample rate, block size, sample format, or mode). The payload is a native result code.
    SetupRejected(i32),
    /// The plugin failed to activate. The payload is a native result code.
    Activate(i32),
    NotPrepared,
    ProcessingStorage,
    EventStorage,
    UnknownEventPort {
        /// Requested native event port ID.
        id: u64,
    },
    /// The plugin's process call failed. The payload is a native result code.
    Process(i32),
    /// The plugin changed its buses or asked to be reloaded; prepare it again. The payload contains native restart flags.
    RestartRequired(i32),
    /// The plugin failed to save its state. The payload is a native result code.
    GetState(i32),
    StateTooLarge,
    /// The plugin failed to restore its state. The payload is a native result code.
    SetState(i32),
    ProgramDataUnsupported,
    ProgramDataWhilePrepared,
    /// The plugin failed to save a program's data. The payload is a native result code.
    GetProgramData(i32),
    /// The plugin failed to take a program's data. The payload is a native result code.
    SetProgramData(i32),
    StateMismatch,
    Preset,
    Closed,
    NoEditor,
    /// The plugin's editor failed to attach. The payload is a native result code.
    EditorAttach(i32),
}

impl fmt::Display for Vst3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AudioBusMetadata => f.write_str("the plugin returned invalid audio bus metadata"),
            Self::AudioConfigurationsUnsupported => f.write_str("VST3 does not enumerate named audio configurations"),
            Self::UnknownAudioBus { id } => write!(f, "the plugin has no requested audio bus ({id})"),
            Self::AudioBusActivation { id, code } => {
                write!(f, "the plugin refused activation for an audio bus (bus {id}, tresult {code})")
            }
            Self::BypassUnsupported => f.write_str("the plugin has no writable native bypass parameter"),
            Self::FactoryPresetsUnsupported => f.write_str("the plugin does not support native factory program selection"),
            Self::InvalidFactoryPreset => f.write_str("the factory program does not belong to this plugin"),
            Self::FactoryPresetMetadata => f.write_str("the plugin returned invalid factory program metadata"),
            Vst3Error::ParameterConversion => f.write_str(PARAMETER_CONVERSION),
            Vst3Error::ParameterResult => f.write_str(PARAMETER_RESULT),
            Vst3Error::ParameterGroups => f.write_str("the plugin returned an invalid parameter group hierarchy"),
            Vst3Error::StatePurposeUnsupported => f.write_str(STATE_PURPOSE_UNSUPPORTED),
            Vst3Error::Input(_) => f.write_str(INPUT),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Vst3Error::BundleOpen => f.write_str("could not open the VST3 bundle"),
            Vst3Error::BundleLoad(_) => f.write_str("could not load the VST3 module binary"),
            Vst3Error::NoEntryPoint(name) => write!(f, "the module does not export {name}"),
            Vst3Error::EntryFailed => f.write_str("the module's entry function failed"),
            Vst3Error::NoFactory => f.write_str("GetPluginFactory returned no factory"),
            Vst3Error::ClassNotFound(id) => write!(f, "the module has no audio module class with ID {id}"),
            Vst3Error::CreateComponent => f.write_str("the factory could not create the component"),
            Vst3Error::InitializeComponent(code) => {
                write!(f, "the component failed to initialize (tresult {code})")
            }
            Vst3Error::NoAudioProcessor => f.write_str("the component does not implement IAudioProcessor"),
            Vst3Error::CreateController => f.write_str("the factory could not create the edit controller"),
            Vst3Error::InitializeController(code) => {
                write!(f, "the edit controller failed to initialize (tresult {code})")
            }
            Vst3Error::SampleFormatUnsupported(format) => {
                write!(f, "the plugin cannot process samples of format {format:?}")
            }
            Vst3Error::ProcessModeUnsupported(mode) => {
                write!(f, "VST3 has no processing mode for {mode:?}")
            }
            Vst3Error::NoBus(layout) => write!(f, "{MAIN_BUS} ({layout:?})"),
            Vst3Error::LayoutRefused {
                requested,
                plugin_channels,
            } => write!(
                f,
                "the plugin refused the requested layout ({requested:?}; the plugin wants {plugin_channels} channels)"
            ),
            Vst3Error::SetupRejected(code) => write!(f, "the plugin rejected the processing setup (sample rate, block size, sample format, or mode) (tresult {code})"),
            Vst3Error::Activate(code) => write!(f, "{ACTIVATE} (tresult {code})"),
            Vst3Error::NotPrepared => f.write_str(NOT_PREPARED),
            Vst3Error::EventStorage => f.write_str("could not reserve the prepared VST3 event storage"),
            Vst3Error::UnknownEventPort { id } => write!(f, "{UNKNOWN_EVENT_PORT} ({id})"),
            Vst3Error::ProcessingStorage => f.write_str("could not reserve the prepared VST3 audio buffers"),
            Vst3Error::Process(code) => write!(f, "{PROCESS} (tresult {code})"),
            Vst3Error::RestartRequired(flags) => write!(f, "the plugin changed its buses or asked to be reloaded; prepare it again (flags {flags:#x})"),
            Vst3Error::GetState(code) => write!(f, "the plugin failed to save its state (tresult {code})"),
            Vst3Error::StateTooLarge => state_too_large(f),
            Vst3Error::SetState(code) => write!(f, "the plugin failed to restore its state (tresult {code})"),
            Vst3Error::ProgramDataUnsupported => f.write_str("the plugin does not give the data of this program's list through IProgramListData"),
            Vst3Error::ProgramDataWhilePrepared => f.write_str("VST3 lets a host take or give a program's data only while the plugin is not prepared"),
            Vst3Error::GetProgramData(code) => write!(f, "the plugin failed to save the program's data (tresult {code})"),
            Vst3Error::SetProgramData(code) => write!(f, "the plugin failed to take the program's data (tresult {code})"),
            Vst3Error::StateMismatch => f.write_str(STATE_MISMATCH),
            Vst3Error::Preset => f.write_str("not a valid .vstpreset file"),
            Vst3Error::Closed => f.write_str(CLOSED),
            Vst3Error::NoEditor => f.write_str(NO_EDITOR),
            Vst3Error::EditorAttach(code) => write!(f, "the plugin's editor failed to attach (tresult {code})"),
        }
    }
}

impl std::error::Error for Vst3Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Input(error) => Some(error),
            Self::BundleLoad(Some(error)) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl Vst3Error {
    /// The `tresult` the plugin returned.
    pub(crate) fn native_code(&self) -> Option<i32> {
        match self {
            Self::AudioBusActivation { code, .. }
            | Self::InitializeComponent(code)
            | Self::InitializeController(code)
            | Self::SetupRejected(code)
            | Self::Activate(code)
            | Self::Process(code)
            | Self::GetState(code)
            | Self::SetState(code)
            | Self::GetProgramData(code)
            | Self::SetProgramData(code)
            | Self::EditorAttach(code) => Some(*code),
            _ => None,
        }
    }

    /// Classifies this failure for scan policy and helper diagnostics.
    pub(crate) fn kind(&self) -> FailureKind {
        match self {
            Self::AudioBusMetadata => FailureKind::Host,
            Self::UnknownAudioBus { .. } | Self::UnknownEventPort { .. } => {
                FailureKind::InvalidInput
            }
            Self::AudioConfigurationsUnsupported | Self::BypassUnsupported => {
                FailureKind::Unsupported
            }
            Self::AudioBusActivation { .. } => FailureKind::Configuration,
            Self::FactoryPresetsUnsupported | Self::ProgramDataUnsupported => {
                FailureKind::Unsupported
            }
            Self::InvalidFactoryPreset | Self::ProgramDataWhilePrepared => {
                FailureKind::InvalidInput
            }
            Self::FactoryPresetMetadata => FailureKind::Host,
            Self::ParameterGroups => FailureKind::Host,
            Self::StatePurposeUnsupported => FailureKind::Unsupported,
            Self::ParameterConversion => FailureKind::Unsupported,
            Self::ParameterResult => FailureKind::Host,
            Self::Input(_) | Self::Preset => FailureKind::InvalidInput,
            Self::ClassNotFound(_) => FailureKind::NotFound,
            Self::SampleFormatUnsupported(_)
            | Self::ProcessModeUnsupported(_)
            | Self::NoEditor
            | Self::NoAudioProcessor => FailureKind::Unsupported,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::BundleOpen => FailureKind::Load,
            Self::BundleLoad(_)
            | Self::NoEntryPoint(_)
            | Self::EntryFailed
            | Self::NoFactory
            | Self::CreateComponent
            | Self::InitializeComponent(_)
            | Self::CreateController
            | Self::InitializeController(_) => FailureKind::Load,
            Self::EventStorage
            | Self::ProcessingStorage
            | Self::NoBus(_)
            | Self::LayoutRefused { .. }
            | Self::SetupRejected(_)
            | Self::Activate(_) => FailureKind::Configuration,
            Self::NotPrepared => FailureKind::NotPrepared,
            Self::Closed => FailureKind::Closed,
            Self::RestartRequired(_) => FailureKind::RestartRequired,
            Self::StateMismatch => FailureKind::StateMismatch,
            Self::GetState(code) | Self::SetState(code)
                if *code == vst3::Steinberg::kNotImplemented
                    || *code == vst3::Steinberg::kNoInterface =>
            {
                FailureKind::Unsupported
            }
            Self::GetState(_)
            | Self::SetState(_)
            | Self::StateTooLarge
            | Self::GetProgramData(_)
            | Self::SetProgramData(_) => FailureKind::State,
            Self::Process(_) => FailureKind::Processing,
            Self::EditorAttach(_) => FailureKind::Editor,
        }
    }
}
