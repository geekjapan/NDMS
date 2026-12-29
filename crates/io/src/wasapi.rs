// SPDX-License-Identifier: AGPL-3.0-only
// Windows WASAPI output transport for the Nota port. See AUTHORS.

use crate::{
    ChannelPair, Counters, IoError, MonitorEndpoint, Output, OutputConfig, OutputNegotiation,
    OutputProblem, OutputSettings, asio, backend_error,
    output_channels::{initialize_wasapi_layout, wasapi_layouts},
    wasapi_format::{PacketErrors, frames_for_period, packed_i24, padded_i24, period_for_frames},
    write_output,
};
use cpal::{DeviceId, HostId};
use ndms_realtime::AudioEndpoint;
use std::{
    mem::{MaybeUninit, size_of},
    ptr::null_mut,
    slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::Properties::DEVPKEY_Device_FriendlyName,
        Foundation::{CloseHandle, E_INVALIDARG, HANDLE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::{
            Audio::*,
            KernelStreaming::{
                KSDATAFORMAT_SUBTYPE_PCM, SPEAKER_BACK_LEFT, SPEAKER_BACK_RIGHT,
                SPEAKER_FRONT_CENTER, SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT,
                SPEAKER_LOW_FREQUENCY, SPEAKER_SIDE_LEFT, SPEAKER_SIDE_RIGHT,
                WAVE_FORMAT_EXTENSIBLE,
            },
            Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, STGM_READ,
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            },
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                SetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
    },
    core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, w},
};

mod default_watch;
use default_watch::DefaultWatch;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const SILENT: u32 = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
const EXTENSION_SIZE: u16 = (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16;

impl Output {
    /// Reserve an initialized exclusive playback client and report its actual buffer size.
    pub fn negotiate_wasapi_exclusive(
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        settings.validate()?;
        check_released(settings.device_id.as_deref())?;
        let (device, config) = Device::prepare(settings.clone())?;
        Ok(OutputNegotiation {
            device: asio::Device::WasapiExclusive(device),
            config,
        })
    }
}

impl OutputNegotiation {
    /// Apply device-specific pairs after the exclusive layout is known and before playback starts.
    pub fn set_wasapi_output_pairs(
        &mut self,
        pair: ChannelPair,
        cue_pair: Option<ChannelPair>,
    ) -> Result<(), IoError> {
        if !matches!(self.device, asio::Device::WasapiExclusive(_)) {
            return Err(IoError::UnsupportedOutputConfig);
        }
        let (pair, cue_pair) = OutputSettings {
            pair,
            cue_pair,
            ..Default::default()
        }
        .stream_pairs(self.config.channels)?;
        self.config.pair = pair;
        self.config.cue_pair = cue_pair;
        Ok(())
    }
}

// A timed-out COM call can still hold the endpoint until its owning thread returns.
struct Releasing {
    device: Option<String>,
    worker: JoinHandle<()>,
}

static RELEASING: Mutex<Vec<Releasing>> = Mutex::new(Vec::new());

fn release_later(device: Option<String>, worker: JoinHandle<()>) {
    RELEASING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Releasing { device, worker });
}

pub(super) fn check_released(device: Option<&str>) -> Result<(), IoError> {
    check_released_with(device, || {
        use cpal::traits::{DeviceTrait, HostTrait};
        cpal::default_host()
            .default_output_device()?
            .id()
            .ok()
            .map(|id| id.to_string())
    })
}

fn check_released_with(
    device: Option<&str>,
    resolve: impl FnOnce() -> Option<String>,
) -> Result<(), IoError> {
    let pending = || RELEASING.lock().unwrap_or_else(|e| e.into_inner());
    // Avoid looking up the default while holding the cleanup lock.
    let resolve_default = device.is_none() && !pending().is_empty();
    let resolved = resolve_default.then(resolve).flatten();
    let device = device.or(resolved.as_deref());
    let mut pending = pending();
    pending.retain(|entry| !entry.worker.is_finished());
    if pending
        .iter()
        .any(|entry| match (entry.device.as_deref(), device) {
            (Some(held), Some(requested)) => held.eq_ignore_ascii_case(requested),
            _ => true,
        })
    {
        return Err(IoError::WasapiCleanupPending);
    }
    Ok(())
}

pub(crate) struct Device {
    // Close the idle worker's request channel before Stream joins it.
    request: mpsc::Sender<Start>,
    stream: Stream,
}

struct Start {
    ready: mpsc::SyncSender<Result<(), IoError>>,
    render: mpsc::Receiver<Render>,
}

impl Device {
    fn prepare(settings: OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        let requested_id = settings.device_id.clone();
        let stop = Arc::new(Event::new()?);
        let stop_on_worker = Arc::clone(&stop);
        let changed = Arc::new(AtomicBool::new(false));
        let default_changed = Arc::clone(&changed);
        let (prepared, result) = mpsc::sync_channel(0);
        let (request, start) = mpsc::channel::<Start>();
        let worker = thread::Builder::new()
            .name("WASAPI exclusive output".into())
            .spawn(move || {
                let opened = Com::enter().and_then(|com| {
                    let (client, config, pcm) =
                        prepare_client(&settings, &stop_on_worker, default_changed)?;
                    Ok((com, client, config, pcm))
                });
                let (com, mut client, config, pcm) = match opened {
                    Ok(opened) => opened,
                    Err(error) => {
                        let _ = prepared.send(Err(error));
                        return;
                    }
                };
                if prepared.send(Ok(config.clone())).is_err() {
                    return;
                }
                let Ok(start) = start.recv() else { return };
                if let Err(error) = client.start(&stop_on_worker) {
                    drop(client);
                    drop(com);
                    let _ = start.ready.send(Err(error));
                    return;
                }
                if let Some(mut render) = accept_render(start.ready, start.render) {
                    client.run(&stop_on_worker, &config, pcm, &mut render);
                    drop(client);
                }
            })
            .map_err(|error| backend_error("spawn WASAPI exclusive output", error))?;
        let config = match result.recv_timeout(STARTUP_TIMEOUT) {
            Ok(result) => result?,
            Err(error) => {
                stop.signal();
                if error == mpsc::RecvTimeoutError::Timeout {
                    release_later(requested_id, worker);
                    return Err(IoError::WasapiCleanupPending);
                }
                return Err(backend_error("negotiate WASAPI exclusive output", error));
            }
        };
        Ok((
            Self {
                request,
                stream: Stream {
                    stop,
                    changed,
                    worker: Some(worker),
                },
            },
            config,
        ))
    }

    pub(crate) fn start(
        self,
        config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let Self {
            request,
            mut stream,
        } = self;
        let (ready, result) = mpsc::sync_channel(0);
        let (renderer, render) = mpsc::channel();
        request
            .send(Start { ready, render })
            .map_err(|_| backend_error("start WASAPI exclusive output", "render worker exited"))?;
        drop(request);
        match result.recv_timeout(STARTUP_TIMEOUT) {
            Ok(result) => result?,
            Err(error) => {
                if error == mpsc::RecvTimeoutError::Timeout
                    && let Some(worker) = stream.worker.take()
                {
                    release_later(Some(config.device_id), worker);
                    return Err(IoError::WasapiCleanupPending);
                }
                return Err(backend_error("start WASAPI exclusive output", error));
            }
        }
        counters.set_output_pairs(config.pair, config.cue_pair);
        renderer
            .send(Render {
                endpoint,
                counters,
                monitor,
            })
            .map_err(|_| backend_error("start WASAPI exclusive output", "render worker exited"))?;
        Ok((stream, config))
    }
}

fn accept_render<T>(
    ready: mpsc::SyncSender<Result<(), IoError>>,
    render: mpsc::Receiver<T>,
) -> Option<T> {
    ready.send(Ok(())).ok()?;
    render.recv().ok()
}

fn prepare_client(
    settings: &OutputSettings,
    stop: &Arc<Event>,
    changed: Arc<AtomicBool>,
) -> Result<(Client, OutputConfig, Pcm), IoError> {
    let requested = settings
        .device_id
        .as_deref()
        .map(parse_endpoint_id)
        .transpose()?
        .map(|id| HSTRING::from(id.id()));
    // SAFETY: This worker holds a COM apartment until all audio objects are released.
    let enumerator = unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
    }
    .map_err(|error| backend_error("enumerate WASAPI endpoints", error))?;
    let watch = if requested.is_none() {
        Some(DefaultWatch::register(
            &enumerator,
            Arc::clone(stop),
            changed,
        )?)
    } else {
        None
    };
    let device = resolve_device(&enumerator, requested.as_ref())?;
    let (mut client, format) = initialize_wasapi_layout(|limit| {
        stop.check_startup()?;
        let probe = activate_client(&device)?;
        let format = select_format(&probe, settings, stop, limit)?;
        let initialized = device_periods(&probe, settings.buffer_frames, format.rate())
            .and_then(|periods| initialize_client(&device, probe, format, periods, stop))
            .map(|client| (client, format));
        Ok((format.wave.Format.nChannels, initialized))
    })?;
    let endpoint_id = device_string(&device)?;
    let id = DeviceId::new(HostId::Wasapi, &endpoint_id).to_string();
    let name = friendly_name(&device).unwrap_or(endpoint_id);
    client._default_watch = watch;
    let (pair, cue_pair) = settings.stream_pairs(format.wave.Format.nChannels)?;
    let config = OutputConfig {
        device_id: id,
        device_name: name,
        sample_rate: format.rate(),
        channels: format.wave.Format.nChannels,
        pair,
        cue_pair,
        buffer_frames: Some(client.frames),
        latency_frames: client.latency,
        sample_format: format.pcm.name.into(),
    };
    Ok((client, config, format.pcm))
}

fn initialize_client(
    device: &IMMDevice,
    probe: IAudioClient,
    format: Format,
    periods: [i64; 3],
    stop: &Event,
) -> Result<Client, IoError> {
    let mut probe = Some(probe);
    let mut failure = None;
    for (index, &period) in periods.iter().enumerate() {
        if periods[..index].contains(&period) {
            continue;
        }
        let client = match probe.take() {
            Some(client) => client,
            None => activate_client(device)?,
        };
        stop.check_startup()?;
        match initialize(&client, format, period) {
            Ok(()) => {
                stop.check_startup()?;
                return Client::new(client, format);
            }
            Err(error) if error.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                // The driver returns the nearest aligned frame count even after failed Initialize.
                let frames = unsafe { client.GetBufferSize() }
                    .map_err(|error| backend_error("align WASAPI exclusive buffer", error))?;
                drop(client);
                let aligned = activate_client(device)?;
                let period = period_for_frames(frames, format.rate());
                stop.check_startup()?;
                match initialize(&aligned, format, period) {
                    Ok(()) => {
                        stop.check_startup()?;
                        return Client::new(aligned, format);
                    }
                    Err(error) if invalid_period(error.code()) => failure = Some(error),
                    Err(error) => {
                        return Err(backend_error("initialize WASAPI exclusive output", error));
                    }
                }
            }
            Err(error) if invalid_period(error.code()) => failure = Some(error),
            Err(error) => {
                return Err(backend_error("initialize WASAPI exclusive output", error));
            }
        }
    }
    Err(failure.map_or(IoError::UnsupportedOutputConfig, |error| {
        backend_error("initialize WASAPI exclusive output", error)
    }))
}

fn parse_endpoint_id(selected: &str) -> Result<DeviceId, IoError> {
    selected
        .parse::<DeviceId>()
        .ok()
        .filter(|id| id.host() == HostId::Wasapi && !id.id().is_empty() && !id.id().contains('\0'))
        .ok_or_else(|| IoError::InvalidAudioDeviceId(selected.to_owned()))
}

struct Com;

impl Com {
    fn enter() -> Result<Self, IoError> {
        // SAFETY: Both probe and render use fresh threads and release their clients before COM.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|error| backend_error("initialize WASAPI COM", error))?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn resolve_device(
    enumerator: &IMMDeviceEnumerator,
    id: Option<&HSTRING>,
) -> Result<IMMDevice, IoError> {
    // SAFETY: The caller holds an active COM apartment and the optional ID is NUL-terminated.
    unsafe {
        let device = match id {
            Some(id) => enumerator
                .GetDevice(id)
                .map_err(|_| IoError::AudioDeviceUnavailable(id.to_string_lossy()))?,
            None => enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|_| IoError::NoDefaultOutput)?,
        };
        let endpoint: IMMEndpoint = device
            .cast()
            .map_err(|error| backend_error("inspect WASAPI endpoint", error))?;
        let direction = endpoint
            .GetDataFlow()
            .map_err(|error| backend_error("inspect WASAPI endpoint direction", error))?;
        if direction != eRender {
            return Err(IoError::AudioDeviceUnavailable(
                id.map(HSTRING::to_string_lossy).unwrap_or_default(),
            ));
        }
        Ok(device)
    }
}

fn device_string(device: &IMMDevice) -> Result<String, IoError> {
    // SAFETY: GetId returns a COM-allocated NUL-terminated endpoint ID.
    unsafe {
        let id = device
            .GetId()
            .map_err(|error| backend_error("get WASAPI endpoint ID", error))?;
        let result = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        result.map_err(|error| backend_error("read WASAPI endpoint ID", error))
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: The property key has the same layout as DEVPROPKEY. Free both COM allocations.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let mut value = store
            .GetValue(
                (&DEVPKEY_Device_FriendlyName as *const windows::Win32::Foundation::DEVPROPKEY)
                    .cast(),
            )
            .ok()?;
        let name = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        let name = name.ok()?;
        let result = name.to_string().ok();
        CoTaskMemFree(Some(name.0.cast()));
        result
    }
}

fn activate_client(device: &IMMDevice) -> Result<IAudioClient, IoError> {
    // SAFETY: The render endpoint lives in the current COM apartment.
    unsafe { device.Activate(CLSCTX_INPROC_SERVER, None) }
        .map_err(|error| backend_error("activate WASAPI output", error))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pcm {
    tag: u16,
    bits: u16,
    valid: u16,
    name: &'static str,
}

impl Pcm {
    const fn integer(bits: u16, valid: u16, name: &'static str) -> Self {
        Self {
            tag: WAVE_FORMAT_PCM as u16,
            bits,
            valid,
            name,
        }
    }

    const fn float(bits: u16, name: &'static str) -> Self {
        Self {
            tag: WAVE_FORMAT_IEEE_FLOAT as u16,
            bits,
            valid: bits,
            name,
        }
    }

    fn subtype(self) -> GUID {
        if self.tag == WAVE_FORMAT_PCM as u16 {
            KSDATAFORMAT_SUBTYPE_PCM
        } else {
            KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        }
    }
}

const PCM: [Pcm; 8] = [
    Pcm::float(32, "f32"),
    Pcm::integer(32, 24, "i24-in-32"),
    Pcm::integer(24, 24, "i24"),
    Pcm::integer(32, 32, "i32"),
    Pcm::integer(16, 16, "i16"),
    Pcm::float(64, "f64"),
    Pcm::integer(64, 64, "i64"),
    Pcm::integer(8, 8, "u8"),
];

#[derive(Clone, Copy)]
struct Format {
    wave: WAVEFORMATEXTENSIBLE,
    pcm: Pcm,
}

impl Format {
    fn new(pcm: Pcm, rate: u32, channels: u16, mask: Option<u32>) -> Option<Self> {
        let tag = if mask.is_some() {
            WAVE_FORMAT_EXTENSIBLE
        } else {
            u32::from(pcm.tag)
        };
        let align = channels.checked_mul(pcm.bits / 8)?;
        Some(Self {
            wave: WAVEFORMATEXTENSIBLE {
                Format: WAVEFORMATEX {
                    wFormatTag: tag as u16,
                    nChannels: channels,
                    nSamplesPerSec: rate,
                    nAvgBytesPerSec: rate.checked_mul(u32::from(align))?,
                    nBlockAlign: align,
                    wBitsPerSample: pcm.bits,
                    cbSize: if mask.is_some() { EXTENSION_SIZE } else { 0 },
                },
                Samples: WAVEFORMATEXTENSIBLE_0 {
                    wValidBitsPerSample: pcm.valid,
                },
                dwChannelMask: mask.unwrap_or(0),
                SubFormat: pcm.subtype(),
            },
            pcm,
        })
    }

    fn rate(self) -> u32 {
        self.wave.Format.nSamplesPerSec
    }

    fn ptr(&self) -> *const WAVEFORMATEX {
        &raw const self.wave.Format
    }

    fn supported(self, client: &IAudioClient) -> Result<Option<Self>, IoError> {
        // SAFETY: The structure includes exactly the advertised WAVEFORMATEX extension.
        let status =
            unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, self.ptr(), None) };
        match status {
            S_OK => Ok(Some(self)),
            AUDCLNT_E_UNSUPPORTED_FORMAT | E_INVALIDARG => Ok(None),
            code if code.is_ok() => Ok(None),
            code => Err(backend_error(
                "check WASAPI exclusive format",
                format!("{} (HRESULT 0x{:08X})", code.message(), code.0),
            )),
        }
    }
}

fn default_mask(channels: u16) -> u32 {
    let front = SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT;
    let rear = SPEAKER_BACK_LEFT | SPEAKER_BACK_RIGHT;
    let center = SPEAKER_FRONT_CENTER | SPEAKER_LOW_FREQUENCY;
    let side = SPEAKER_SIDE_LEFT | SPEAKER_SIDE_RIGHT;
    match channels {
        2 => front,
        4 => front | rear,
        6 => front | center | side,
        8 => front | center | rear | side,
        _ => 0,
    }
}

fn select_format(
    client: &IAudioClient,
    settings: &OutputSettings,
    stop: &Event,
    limit: u16,
) -> Result<Format, IoError> {
    // SAFETY: GetMixFormat returns a COM allocation with cbSize bytes beyond the base header.
    let mix = unsafe {
        let ptr = client
            .GetMixFormat()
            .map_err(|error| backend_error("get WASAPI mix format", error))?;
        if ptr.is_null() {
            return Err(IoError::UnsupportedOutputConfig);
        }
        let base = ptr.read_unaligned();
        let extended =
            base.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 && base.cbSize >= EXTENSION_SIZE;
        let wave = if extended {
            ptr.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned()
        } else {
            WAVEFORMATEXTENSIBLE {
                Format: base,
                ..Default::default()
            }
        };
        CoTaskMemFree(Some(ptr.cast()));
        wave
    };
    let preferred_rate = mix.Format.nSamplesPerSec;
    let preferred_channels = mix.Format.nChannels;

    let ext = mix.Format.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16
        && mix.Format.cbSize >= EXTENSION_SIZE;
    let valid = if ext {
        unsafe { mix.Samples.wValidBitsPerSample }
    } else {
        mix.Format.wBitsPerSample
    };
    let default_pcm = PCM.into_iter().find(|pcm| {
        let subtype = mix.SubFormat;
        pcm.bits == mix.Format.wBitsPerSample
            && pcm.valid == valid
            && if ext {
                pcm.subtype() == subtype
            } else {
                pcm.tag == mix.Format.wFormatTag
            }
    });
    let rates = [
        settings.sample_rate.unwrap_or(preferred_rate),
        preferred_rate,
        48_000,
        44_100,
        96_000,
        192_000,
    ];
    for (i, &rate) in rates.iter().enumerate() {
        if rate == 0 || rates[..i].contains(&rate) {
            continue;
        }
        for channels_count in wasapi_layouts(settings, limit) {
            stop.check_startup()?;
            let mask = if ext && channels_count == preferred_channels {
                mix.dwChannelMask
            } else {
                default_mask(channels_count)
            };
            for pcm in default_pcm
                .into_iter()
                .chain(PCM.into_iter().filter(|pcm| Some(*pcm) != default_pcm))
            {
                let masks = [Some(mask), Some(0), None];
                for (i, &mask) in masks.iter().enumerate() {
                    if masks[..i].contains(&mask)
                        || (mask.is_none() && (channels_count > 2 || pcm.valid != pcm.bits))
                    {
                        continue;
                    }
                    if let Some(candidate) = Format::new(pcm, rate, channels_count, mask)
                        && let Some(selected) = candidate.supported(client)?
                    {
                        return Ok(selected);
                    }
                }
            }
        }
    }
    Err(IoError::UnsupportedOutputConfig)
}

fn device_periods(
    client: &IAudioClient,
    requested_frames: Option<u32>,
    rate: u32,
) -> Result<[i64; 3], IoError> {
    let (mut default, mut minimum) = (0, 0);
    // SAFETY: Both output pointers are valid for the call.
    unsafe { client.GetDevicePeriod(Some(&mut default), Some(&mut minimum)) }
        .map_err(|error| backend_error("get WASAPI device period", error))?;
    if minimum <= 0 || default < minimum {
        return Err(IoError::UnknownSetting("WASAPI output period"));
    }
    let requested = requested_frames
        .map(|frames| period_for_frames(frames, rate).max(minimum))
        .unwrap_or(minimum);
    Ok([requested, minimum, default])
}

fn invalid_period(code: HRESULT) -> bool {
    matches!(
        code,
        AUDCLNT_E_INVALID_DEVICE_PERIOD
            | AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED
            | AUDCLNT_E_BUFFER_SIZE_ERROR
            | AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL
    )
}

fn initialize(client: &IAudioClient, format: Format, period: i64) -> windows::core::Result<()> {
    // SAFETY: The format lives through Initialize. Event-driven exclusive buffer and period match.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            period,
            format.ptr(),
            None,
        )
    }
}

struct Event(HANDLE);

// SAFETY: Win32 events allow use by any thread. Arc keeps the handle valid through every wait.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Self, IoError> {
        // SAFETY: This creates a private auto-reset event with default security.
        unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map(Self)
            .map_err(|error| backend_error("create WASAPI output event", error))
    }

    fn signal(&self) {
        // SAFETY: The owner keeps the event live during SetEvent.
        let _ = unsafe { SetEvent(self.0) };
    }

    fn check_startup(&self) -> Result<(), IoError> {
        // SAFETY: The private event is live. Zero timeout makes this a cancellation check.
        if unsafe { WaitForSingleObject(self.0, 0) } == WAIT_TIMEOUT {
            Ok(())
        } else {
            Err(backend_error(
                "start WASAPI exclusive output",
                "startup canceled",
            ))
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: This is the last owner, so there are no outstanding waits on this handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(crate) struct Stream {
    stop: Arc<Event>,
    changed: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        if self.changed.load(Ordering::Acquire) {
            return Some(OutputProblem::DeviceChanged);
        }
        self.worker
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            .then_some(OutputProblem::Backend)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Client {
    _default_watch: Option<DefaultWatch>,
    // Release the render service before the audio client and its event.
    render: IAudioRenderClient,
    client: IAudioClient,
    ready: Event,
    frames: u32,
    samples: usize,
    latency: Option<u32>,
    started: bool,
}

impl Client {
    fn new(client: IAudioClient, format: Format) -> Result<Self, IoError> {
        let ready = Event::new()?;
        let begin = || -> windows::core::Result<Self> {
            let ready = ready;
            let client = client;
            // SAFETY: Initialize succeeded on this thread. The event stays live through client release.
            unsafe {
                client.SetEventHandle(ready.0)?;
                let frames = client.GetBufferSize()?;
                let samples = frames as usize * usize::from(format.wave.Format.nChannels);
                if frames == 0 || samples > isize::MAX as usize / usize::from(format.pcm.bits / 8) {
                    return Err(windows::core::Error::from_hresult(AUDCLNT_E_INVALID_SIZE));
                }
                let latency = client
                    .GetStreamLatency()
                    .ok()
                    .and_then(|period| frames_for_period(period, format.rate()));
                let render: IAudioRenderClient = client.GetService()?;
                Ok(Self {
                    _default_watch: None,
                    render,
                    client,
                    ready,
                    frames,
                    samples,
                    latency,
                    started: false,
                })
            }
        };
        begin().map_err(|error| backend_error("open WASAPI exclusive render stream", error))
    }

    fn start(&mut self, stop: &Event) -> Result<(), IoError> {
        stop.check_startup()?;
        // SAFETY: The same worker owns both interfaces and queues a full silent buffer before Start.
        unsafe {
            self.render
                .GetBuffer(self.frames)
                .and_then(|_| self.render.ReleaseBuffer(self.frames, SILENT))
                .map_err(|error| backend_error("prime WASAPI exclusive output", error))?;
            stop.check_startup()?;
            self.client
                .Start()
                .map_err(|error| backend_error("start WASAPI exclusive output", error))?;
        }
        self.started = true;
        Ok(())
    }

    fn run(&self, stop: &Event, config: &OutputConfig, pcm: Pcm, state: &mut Render) {
        // SAFETY: This thread holds the MMCSS registration until it leaves the event loop.
        let mut task_index = 0;
        let priority =
            unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok();
        let events = [stop.0, self.ready.0];
        let watchdog = ((u64::from(self.frames) * 4_000) / u64::from(config.sample_rate))
            .clamp(500, u64::from(u32::MAX) - 1) as u32;
        let deadline = Duration::from_millis(u64::from(watchdog));
        let mut packet_errors = PacketErrors::default();
        loop {
            // SAFETY: Both events outlive the loop. Stop has precedence when both are set.
            let event = unsafe { WaitForMultipleObjects(&events, false, watchdog) };
            if event == WAIT_OBJECT_0 {
                break;
            }
            if event.0 == WAIT_OBJECT_0.0 + 1 {
                match self.render_packet(config, pcm, state) {
                    S_OK => {
                        packet_errors.recovered();
                        continue;
                    }
                    AUDCLNT_E_BUFFER_ERROR => {
                        state.counters.notify_xrun();
                        if !packet_errors.expired(Instant::now(), deadline) {
                            continue;
                        }
                        state.counters.invalidate(OutputProblem::StreamInvalidated);
                    }
                    error => state.counters.invalidate(stream_problem(error)),
                }
            } else if event == WAIT_TIMEOUT {
                state.counters.notify_xrun();
                state.counters.invalidate(OutputProblem::StreamInvalidated);
            } else {
                state.counters.invalidate(OutputProblem::Backend);
            }
            break;
        }
        if let Some(priority) = priority {
            let _ = unsafe { AvRevertMmThreadCharacteristics(priority) };
        }
    }

    fn render_packet(&self, config: &OutputConfig, pcm: Pcm, state: &mut Render) -> HRESULT {
        let mut data = null_mut();
        // SAFETY: Both calls run on this thread. The unwrapped vtable returns HRESULT directly,
        // avoiding construction of an allocating COM Error on the audio thread.
        let result = unsafe {
            (self.render.vtable().GetBuffer)(self.render.as_raw(), self.frames, &mut data)
        };
        if result.is_err() {
            return result;
        }
        let flags = if data.is_null() {
            SILENT
        } else {
            // SAFETY: GetBuffer granted a full packet and every sample array has byte alignment.
            unsafe { state.write(data, self.samples, pcm, config) };
            0
        };
        // SAFETY: Release the full packet acquired above before any subsequent wait or acquisition.
        let result = unsafe {
            (self.render.vtable().ReleaseBuffer)(self.render.as_raw(), self.frames, flags)
        };
        if result.is_err() {
            result
        } else if data.is_null() {
            AUDCLNT_E_INVALID_SIZE
        } else {
            S_OK
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: The render loop has exited, and the COM apartment and event still exist.
            let _ = unsafe { self.client.Stop() };
        }
    }
}

fn stream_problem(code: HRESULT) -> OutputProblem {
    match code {
        AUDCLNT_E_DEVICE_INVALIDATED => OutputProblem::DeviceUnavailable,
        AUDCLNT_E_RESOURCES_INVALIDATED | AUDCLNT_E_SERVICE_NOT_RUNNING => {
            OutputProblem::StreamInvalidated
        }
        _ => OutputProblem::Backend,
    }
}

struct Render {
    endpoint: AudioEndpoint,
    counters: Arc<Counters>,
    monitor: MonitorEndpoint,
}

impl Render {
    unsafe fn write(&mut self, data: *mut u8, samples: usize, pcm: Pcm, config: &OutputConfig) {
        macro_rules! write {
            ($bytes:literal, $convert:expr) => {{
                // SAFETY: The caller holds a packet of this size whose bytes may be uninitialized.
                let output = unsafe {
                    slice::from_raw_parts_mut(data.cast::<MaybeUninit<[u8; $bytes]>>(), samples)
                };
                write_output(
                    &mut self.endpoint,
                    output,
                    config,
                    &self.counters,
                    &mut self.monitor,
                    |sample| MaybeUninit::new(($convert)(sample)),
                );
            }};
        }
        match (pcm.tag as u32, pcm.bits, pcm.valid) {
            (WAVE_FORMAT_IEEE_FLOAT, 32, 32) => write!(4, f32::to_le_bytes),
            (WAVE_FORMAT_IEEE_FLOAT, 64, 64) => write!(8, |sample| f64::from(sample).to_le_bytes()),
            (WAVE_FORMAT_PCM, 8, 8) => write!(1, |sample| [(sample * 128.0 + 128.0) as u8]),
            (WAVE_FORMAT_PCM, 16, 16) => {
                write!(2, |sample| ((sample * 32768.0) as i16).to_le_bytes())
            }
            (WAVE_FORMAT_PCM, 24, 24) => write!(3, packed_i24),
            (WAVE_FORMAT_PCM, 32, 24) => write!(4, padded_i24),
            (WAVE_FORMAT_PCM, 32, 32) => write!(4, |sample| ((sample * 2_147_483_648.0) as i32)
                .to_le_bytes()),
            (WAVE_FORMAT_PCM, 64, 64) => write!(8, |sample| ((f64::from(sample)
                * 9_223_372_036_854_775_808.0)
                as i64)
                .to_le_bytes()),
            _ => unreachable!("only supported PCM formats can be negotiated"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_change_invalidates_availability_before_status_is_polled() {
        use crate::{GraphStamp, ProjectDocument, Renderer};
        let plan = Output::negotiate_silent();
        let renderer =
            Renderer::prepare(&ProjectDocument::new(), plan.config().sample_rate).unwrap();
        let mut output = plan
            .open_prepared(
                renderer,
                GraphStamp {
                    generation: 1,
                    revision: 1,
                },
            )
            .unwrap();
        let changed = Arc::new(AtomicBool::new(false));
        output.stream = Some(asio::Stream::WasapiExclusive(Stream {
            stop: Arc::new(Event::new().unwrap()),
            changed: changed.clone(),
            worker: None,
        }));
        assert!(output.is_available());
        changed.store(true, Ordering::Release);
        assert!(!output.is_available());
        assert!(matches!(
            output.status().problem,
            Some(OutputProblem::DeviceChanged)
        ));
        assert_eq!(output.error_count(), 1);
    }

    #[test]
    fn pending_release_blocks_only_overlapping_endpoints_until_worker_exit() {
        let (finish, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = wait.recv();
        });
        let id = "wasapi:synthetic-timed-out";
        release_later(Some(id.into()), worker);
        assert!(matches!(
            check_released(Some(id)),
            Err(IoError::WasapiCleanupPending)
        ));
        assert!(matches!(
            check_released_with(None, || Some(id.into())),
            Err(IoError::WasapiCleanupPending)
        ));
        assert!(matches!(
            check_released_with(None, || None),
            Err(IoError::WasapiCleanupPending)
        ));
        check_released_with(None, || Some("wasapi:other".into())).unwrap();
        check_released(Some("wasapi:other")).unwrap();
        finish.send(()).unwrap();
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        while check_released(Some(id)).is_err() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }

    #[test]
    fn transfers_the_renderer_only_after_acknowledging_start() {
        let (ready, result) = mpsc::sync_channel(0);
        let (renderer, render) = mpsc::channel();
        let worker = thread::spawn(move || accept_render(ready, render));
        result.recv().unwrap().unwrap();
        renderer.send(144).unwrap();
        assert_eq!(worker.join().unwrap(), Some(144));

        let (ready, abandoned) = mpsc::sync_channel(0);
        let (renderer, render) = mpsc::channel();
        renderer.send(144).unwrap();
        drop(abandoned);
        assert_eq!(accept_render(ready, render), None);
    }

    #[test]
    fn accepts_only_nonempty_wasapi_endpoint_ids() {
        let endpoint = "{0.0.0.00000000}.{deadbeef-0000-0000-0000-000000000000}";
        let saved = DeviceId::new(HostId::Wasapi, endpoint).to_string();
        assert_eq!(parse_endpoint_id(&saved).unwrap().id(), endpoint);
        assert!(parse_endpoint_id("wasapi:").is_err());
        assert!(parse_endpoint_id("wasapi:end\0point").is_err());
        assert!(parse_endpoint_id("asio:driver").is_err());
    }

    #[test]
    fn describes_interleaved_twenty_four_bit_samples_to_wasapi() {
        let pcm = Pcm::integer(32, 24, "i24-in-32");
        let mask = default_mask(4);
        let format = Format::new(pcm, 48_000, 4, Some(mask)).unwrap().wave;
        let base = format.Format;
        let channels = base.nChannels;
        let align = base.nBlockAlign;
        let bytes_per_second = base.nAvgBytesPerSec;
        let valid_bits = unsafe { format.Samples.wValidBitsPerSample };
        assert_eq!(channels, 4);
        assert_eq!(align, 16);
        assert_eq!(bytes_per_second, 768_000);
        assert_eq!(valid_bits, 24);
        assert_eq!(mask.count_ones(), 4);
    }
}
