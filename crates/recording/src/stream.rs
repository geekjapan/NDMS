// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::spool::{
    AudioFrame, AudioTake, MAX_TAKES, at, ensure_regular_file, existing_file, new_file,
};
use crate::{RecordingConfig, RecordingError};

const HEADER_BYTES: u64 = 44;
const GAP_BYTES: usize = 16;

pub(crate) fn audio_dir(directory: &Path) -> PathBuf {
    directory.join("audio")
}

pub(crate) struct AudioWriter {
    path: PathBuf,
    passes: crate::passes::LanePasses,
    width: u64,
    lane: usize,
    pub track: usize,
    stream: Option<Part>,
}

struct Part {
    wave: PathBuf,
    pcm: BufWriter<File>,
    gap_log: Option<BufWriter<File>>,
    pass: u64,
    /// Input frames of this pass on the capture clock.
    frames: Range<u64>,
    cursor: u64,
}

impl AudioWriter {
    pub fn new(path: &Path, config: &RecordingConfig, lane: usize) -> Self {
        Self {
            path: path.to_owned(),
            passes: config.audio_passes(lane),
            width: u64::from(config.audio[lane].channels) * 4,
            lane,
            track: config.audio[lane].track,
            stream: None,
        }
    }

    /// The capture clock's span in this lane's input frames.
    pub fn input_range(&self, clock: &Range<u64>) -> Range<u64> {
        self.passes.time.input_range(clock)
    }

    pub fn write(&mut self, frame: AudioFrame) -> Result<(), RecordingError> {
        let (pass, frames) = match &self.stream {
            Some(part) if part.frames.contains(&frame.frame) => (part.pass, part.frames.clone()),
            _ => {
                let pass = self.passes.pass_at(frame.frame);
                let start = self.passes.capture_start(pass);
                let start = start.ok_or(RecordingError::Data("audio journal frame"))?;
                (pass, start..self.passes.end(pass))
            }
        };
        let position = frame
            .frame
            .checked_sub(frames.start)
            .ok_or(RecordingError::Data("audio journal frame"))?;
        if pass >= MAX_TAKES as u64 || position >= max_frames(self.width) {
            return Err(RecordingError::TakeSize);
        }
        if self.stream.as_ref().is_none_or(|part| part.pass != pass) {
            self.finish()?;
            let wave = wave_path(&self.path, pass, self.lane);
            let mut file = new_file(&wave)?;
            at(
                &wave,
                file.write_all(&wav_header(
                    self.passes.time.input_rate(),
                    (self.width / 4) as u16,
                    0,
                )),
            )?;
            self.stream = Some(Part {
                wave,
                pcm: BufWriter::with_capacity(64 * 1024, file),
                gap_log: None,
                pass,
                frames,
                cursor: 0,
            });
        }
        let part = self.stream.as_mut().expect("current recording pass");
        if position < part.cursor {
            return Err(RecordingError::Data("audio journal frame order"));
        }
        if position > part.cursor {
            let path = gap_path(&part.wave);
            if part.gap_log.is_none() {
                part.gap_log = Some(BufWriter::new(new_file(&path)?));
            }
            let log = part.gap_log.as_mut().expect("gap journal created");
            at(&path, write_gap(log, part.cursor, position))?;
            at(&path, log.flush())?;
            at(
                &part.wave,
                part.pcm
                    .seek(SeekFrom::Start(HEADER_BYTES + position * self.width)),
            )?;
        }
        let mut samples = [0; 8];
        samples[..4].copy_from_slice(&frame.samples[0].to_le_bytes());
        samples[4..].copy_from_slice(&frame.samples[1].to_le_bytes());
        at(
            &part.wave,
            part.pcm.write_all(&samples[..self.width as usize]),
        )?;
        part.cursor = position + 1;
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), RecordingError> {
        if let Some(mut part) = self.stream.take() {
            if let Some(log) = &mut part.gap_log {
                let path = gap_path(&part.wave);
                at(&path, log.flush())?;
                at(&path, log.get_ref().sync_data())?;
            }
            at(&part.wave, part.pcm.flush())?;
            at(&part.wave, part.pcm.get_ref().sync_data())?;
        }
        Ok(())
    }

    pub fn checkpoint(&mut self) -> Result<(), RecordingError> {
        if let Some(part) = &mut self.stream {
            at(&part.wave, part.pcm.flush())?;
        }
        Ok(())
    }
}

/// The end of the input that reached the disk, on the capture clock.
pub(crate) fn observed_end(path: &Path, config: &RecordingConfig) -> Result<u64, RecordingError> {
    let mut end = config.begin();
    for entry in at(path, fs::read_dir(path))? {
        let entry = at(path, entry)?;
        let name = entry.file_name();
        let Some((pass, lane)) = name.to_str().and_then(wave_indices) else {
            continue;
        };
        let route = config
            .audio
            .get(lane)
            .filter(|_| pass < MAX_TAKES as u64)
            .ok_or(RecordingError::Data("unknown audio journal lane or pass"))?;
        let file = entry.path();
        let passes = config.audio_passes(lane);
        let width = u64::from(route.channels) * 4;
        let count = wave_frame_count(at(&file, fs::symlink_metadata(&file))?, width)?;
        if count > max_frames(width)
            || passes.capacity(pass).is_none_or(|frames| count > frames)
            || config.loop_frames.is_none() && pass != 0
        {
            return Err(RecordingError::TakeSize);
        }
        let pass_start = passes.capture_start(pass).ok_or(RecordingError::TakeSize)?;
        let observed = pass_start
            .checked_add(count)
            .ok_or(RecordingError::TakeSize)?;
        end = end.max(passes.time.clock_end(observed));
    }
    Ok(end)
}

/// Close one pass at a stop on the capture clock.
pub(crate) fn seal(
    path: &Path,
    pass: u64,
    lane: usize,
    stop: u64,
    config: &RecordingConfig,
    partial: bool,
) -> Result<AudioTake, RecordingError> {
    let passes = config.audio_passes(lane);
    let start = passes.capture_start(pass).ok_or(RecordingError::TakeSize)?;
    let end = passes.time.input_frame(stop).min(passes.end(pass));
    let mut frames = end.saturating_sub(start);
    let wave = wave_path(path, pass, lane);
    let width = u64::from(config.audio[lane].channels) * 4;
    let mut file = match fs::symlink_metadata(&wave) {
        Ok(info) => {
            ensure_regular_file(&wave)?;
            if !partial
                && (info.len() < HEADER_BYTES || !(info.len() - HEADER_BYTES).is_multiple_of(width))
            {
                return Err(RecordingError::Data("truncated WAV journal"));
            }
            at(&wave, OpenOptions::new().read(true).write(true).open(&wave))?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => new_file(&wave)?,
        Err(source) => return Err(RecordingError::Io { path: wave, source }),
    };
    let present = wave_frame_count(at(&wave, file.metadata())?, width)?;
    // An interrupted take ends with its last input, which need not fall on a clock frame.
    if partial
        && end < passes.end(pass)
        && present < frames
        && frames - present <= passes.time.frames_per_clock()
    {
        frames = present;
    }
    let gaps = gap_path(&wave);
    let mut missing = read_missing(&gaps, present.min(frames), partial)?;
    if present < frames {
        let mut log = at(
            &gaps,
            OpenOptions::new().create(true).append(true).open(&gaps),
        )?;
        let length = at(&gaps, log.metadata())?.len();
        if !length.is_multiple_of(GAP_BYTES as u64) {
            at(
                &gaps,
                log.set_len(length / GAP_BYTES as u64 * GAP_BYTES as u64),
            )?;
        }
        at(&gaps, write_gap(&mut log, present, frames))?;
        at(&gaps, log.sync_data())?;
        push_gap(&mut missing, present..frames);
    }
    let byte_count = frames.checked_mul(width).ok_or(RecordingError::TakeSize)?;
    let size = u32::try_from(byte_count).map_err(|_| RecordingError::TakeSize)?;
    let header = wav_header(passes.time.input_rate(), (width / 4) as u16, size);
    let mut previous = [0; HEADER_BYTES as usize];
    let length = at(&wave, file.metadata())?.len();
    let unchanged = if length == HEADER_BYTES + byte_count {
        at(&wave, file.read_exact(&mut previous))?;
        previous == header
    } else {
        false
    };
    if !unchanged {
        // Extending a torn frame would preserve its leading bytes inside a silent gap.
        let complete = HEADER_BYTES + present * width;
        if present < frames && length > complete {
            at(&wave, file.set_len(complete))?;
        }
        at(&wave, file.set_len(HEADER_BYTES + byte_count))?;
        at(&wave, file.rewind())?;
        at(&wave, file.write_all(&header))?;
        at(&wave, file.sync_all())?;
    }
    Ok(AudioTake {
        track: config.audio[lane].track,
        path: wave,
        missing_frames: missing.iter().map(|gap| gap.end - gap.start).sum(),
        frame_count: frames,
        time: passes.time,
        gaps: missing,
    })
}

/// Copy a read-only snapshot of one audio lane's pass up to `stop` into a standalone WAV
/// without touching the live writer's open file handle (used when one track is disarmed mid-take).
pub(crate) fn snapshot_lane(
    path: &Path,
    pass: u64,
    lane: usize,
    stop: u64,
    config: &RecordingConfig,
) -> Result<AudioTake, RecordingError> {
    let passes = config.audio_passes(lane);
    let start = passes.capture_start(pass).ok_or(RecordingError::TakeSize)?;
    let end = passes.time.input_frame(stop).min(passes.end(pass));
    let frames = end.saturating_sub(start);
    let wave = wave_path(path, pass, lane);
    let width = u64::from(config.audio[lane].channels) * 4;
    let byte_count = frames.checked_mul(width).ok_or(RecordingError::TakeSize)?;
    let size = u32::try_from(byte_count).map_err(|_| RecordingError::TakeSize)?;
    let dest = path.join(format!("disarmed-{lane}-{pass}.wav"));
    let mut out = BufWriter::with_capacity(64 * 1024, new_file(&dest)?);
    let header = wav_header(passes.time.input_rate(), (width / 4) as u16, size);
    at(&dest, out.write_all(&header))?;

    let (present, mut missing) = match fs::symlink_metadata(&wave) {
        Ok(_) => {
            let mut source = existing_file(&wave)?;
            let present = wave_frame_count(at(&wave, source.metadata())?, width)?.min(frames);
            let gaps = gap_path(&wave);
            let missing = read_missing(&gaps, present, true)?;
            if present > 0 {
                at(&wave, source.seek(SeekFrom::Start(HEADER_BYTES)))?;
                let mut remaining = present * width;
                let mut buf = [0u8; 16 * 1024];
                while remaining > 0 {
                    let want = (remaining as usize).min(buf.len());
                    at(&wave, source.read_exact(&mut buf[..want]))?;
                    at(&dest, out.write_all(&buf[..want]))?;
                    remaining -= want as u64;
                }
            }
            (present, missing)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (0, Vec::new()),
        Err(source) => return Err(RecordingError::Io { path: wave, source }),
    };
    if present < frames {
        push_gap(&mut missing, present..frames);
        let mut remaining = (frames - present) * width;
        let zeros = [0u8; 16 * 1024];
        while remaining > 0 {
            let chunk = (remaining as usize).min(zeros.len());
            at(&dest, out.write_all(&zeros[..chunk]))?;
            remaining -= chunk as u64;
        }
    }
    at(&dest, out.flush())?;
    at(&dest, out.get_ref().sync_all())?;
    Ok(AudioTake {
        track: config.audio[lane].track,
        path: dest,
        missing_frames: missing.iter().map(|gap| gap.end - gap.start).sum(),
        frame_count: frames,
        time: passes.time,
        gaps: missing,
    })
}

fn wave_frame_count(metadata: fs::Metadata, width: u64) -> Result<u64, RecordingError> {
    if !metadata.is_file() {
        return Err(RecordingError::Data(
            "audio journal entry is not a regular file",
        ));
    }
    Ok(metadata.len().saturating_sub(HEADER_BYTES) / width)
}

/// The frames without input, in order.
fn read_missing(
    path: &Path,
    frames: u64,
    partial: bool,
) -> Result<Vec<Range<u64>>, RecordingError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(RecordingError::Io {
                path: path.to_owned(),
                source,
            });
        }
        Ok(_) => {}
    }
    let file = existing_file(path)?;
    let size = at(path, file.metadata())?.len();
    if !partial && !size.is_multiple_of(GAP_BYTES as u64) {
        return Err(RecordingError::Data("truncated audio gap journal"));
    }
    let mut reader = BufReader::new(file);
    let mut bytes = [0; GAP_BYTES];
    let mut missing = Vec::new();
    let mut previous = 0;
    for _ in 0..size / GAP_BYTES as u64 {
        at(path, reader.read_exact(&mut bytes))?;
        let start = u64::from_le_bytes(bytes[..8].try_into().expect("gap start"));
        let end = u64::from_le_bytes(bytes[8..].try_into().expect("gap end"));
        if end < start {
            return Err(RecordingError::Data("audio gap journal range"));
        }
        let lower = start.max(previous).min(frames);
        let upper = end.min(frames);
        push_gap(&mut missing, lower..upper);
        previous = previous.max(end);
    }
    Ok(missing)
}

/// Add a gap behind the others, or lengthen the last one.
pub(crate) fn push_gap(gaps: &mut Vec<Range<u64>>, gap: Range<u64>) {
    match gaps.last_mut() {
        _ if gap.is_empty() => {}
        Some(last) if last.end == gap.start => last.end = gap.end,
        _ => gaps.push(gap),
    }
}

fn write_gap(out: &mut impl Write, start: u64, end: u64) -> io::Result<()> {
    let mut bytes = [0; GAP_BYTES];
    bytes[..8].copy_from_slice(&start.to_le_bytes());
    bytes[8..].copy_from_slice(&end.to_le_bytes());
    out.write_all(&bytes)
}

fn wave_path(path: &Path, pass: u64, lane: usize) -> PathBuf {
    path.join(format!("{pass}-{lane}.wav"))
}

fn wave_indices(name: &str) -> Option<(u64, usize)> {
    let (pass, lane) = name.strip_suffix(".wav")?.split_once('-')?;
    Some((pass.parse().ok()?, lane.parse().ok()?))
}

fn gap_path(wave: &Path) -> PathBuf {
    wave.with_extension("gaps")
}

fn max_frames(width: u64) -> u64 {
    u64::from(u32::MAX - 36) / width
}

pub(crate) fn wav_header(rate: u32, channels: u16, bytes: u32) -> [u8; HEADER_BYTES as usize] {
    let width = channels * 4;
    let mut header = [0; HEADER_BYTES as usize];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16_u32.to_le_bytes());
    header[20..22].copy_from_slice(&3_u16.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&(rate * u32::from(width)).to_le_bytes());
    header[32..34].copy_from_slice(&width.to_le_bytes());
    header[34..36].copy_from_slice(&32_u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&bytes.to_le_bytes());
    header
}
