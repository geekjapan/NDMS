// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from SfzImporter.cs at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::rc::Rc;

const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_LINE: usize = 16 * 1024;
const MAX_PATH: usize = 1024;
const MAX_INCLUDES: usize = 256;
const MAX_DEPTH: usize = 16;
const MAX_DEFINES: usize = 256;
pub const MAX_REGIONS: usize = 16 * 1024;
const MAX_SAMPLES: usize = 4096;
const MAX_OPCODES: usize = 512 * 1024;
const MAX_LAYER_OPCODES: usize = 256;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SfzError {
    #[error("SFZ {0} exceeds the import limit")]
    Limit(&'static str),
    #[error("SFZ path is outside the virtual corpus or malformed")]
    InvalidPath,
    #[error("SFZ include cycle")]
    IncludeCycle,
    #[error("malformed SFZ include directive")]
    InvalidInclude,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SfzSummary {
    pub regions: usize,
    pub imported: usize,
    pub groups: usize,
    pub includes: usize,
    pub missing_includes: usize,
    pub paths_fixed: usize,
    pub missing: usize,
    pub generators: usize,
    pub inactive: usize,
    pub cc_state: BTreeMap<u8, u8>,
    pub cc_labels: BTreeMap<u8, String>,
    pub cc_ranges: BTreeMap<u8, BTreeSet<(u8, u8)>>,
    pub ignored: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct SfzImport {
    pub program: String,
    pub sample_paths: Vec<String>,
    pub parameter_overrides: Vec<(&'static str, f32)>,
    pub summary: SfzSummary,
}

/// The text of an SFZ file as .NET's File.ReadAllText gives it to Nota: a byte order mark selects
/// UTF-16, and a byte that is not text becomes U+FFFD. Many instruments have such a byte in a comment.
pub fn sfz_text(bytes: &[u8]) -> String {
    let wide = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<_> = bytes.chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Converts an SFZ whose entry and dependencies are named relative to a virtual corpus.
/// Resolvers receive normalized, corpus-relative names. The sample resolver returns the
/// canonical corpus key, allowing a caller to resolve case differences in its own inventory.
pub fn convert_sfz(
    entry: &str,
    text: &str,
    controllers: &BTreeMap<u8, u8>,
    mut load_include: impl FnMut(&str) -> Option<String>,
    mut resolve_sample: impl FnMut(&str) -> Option<String>,
) -> Result<SfzImport, SfzError> {
    let entry = virtual_path("", entry)?;
    let root = directory(&entry);
    let mut expanded = Expansion::default();
    expanded.load(&entry, root, text, &mut load_include)?;
    let (control, regions) = parse(&expanded.text)?;
    let mut summary = SfzSummary {
        regions: regions.len(),
        includes: expanded.includes,
        missing_includes: expanded.missing,
        ..SfzSummary::default()
    };
    let mut cc = BTreeMap::new();
    for &(key, value) in &control {
        if let Some(n) = controller(key, "set_cc") {
            cc.insert(n, midi(number(Some(value), 0.0)));
        } else if let Some(n) = controller(key, "set_hdcc") {
            cc.insert(n, midi(127.0 * number(Some(value), 0.0)));
        } else if let Some(n) = controller(key, "label_cc") {
            summary.cc_labels.insert(n, value.to_string());
        }
    }
    cc.extend(controllers);
    let default_path = control
        .iter()
        .rev()
        .find_map(|(key, value)| (*key == "default_path").then_some(*value))
        .unwrap_or("");
    let keyswitch = regions
        .iter()
        .find_map(|region| region.get("sw_default").and_then(note));

    let mut samples = Vec::new();
    let mut file_index = BTreeMap::new();
    let mut sample_cache = BTreeMap::new();
    let mut group_index = BTreeMap::new();
    let mut groups = String::new();
    let mut zones = String::new();
    let mut parameters = None;
    for region in regions {
        let ops = region.effective_ops();
        let get = |key: &str| ops.get(key).copied();
        let families: BTreeSet<_> = ops.keys().filter_map(|key| family(key)).collect();
        for family in families {
            *summary.ignored.entry(family).or_default() += 1;
        }
        let Some(sample) = get("sample").filter(|sample| !sample.is_empty()) else {
            summary.inactive += 1;
            continue;
        };
        if sample.starts_with('*') {
            summary.generators += 1;
            continue;
        }
        let mut active = true;
        let mut ranges = BTreeMap::new();
        for (&key, &value) in &ops {
            let low = controller(key, "locc");
            if let Some(n) = low.or_else(|| controller(key, "hicc")) {
                let range = ranges.entry(n).or_insert((0.0, 127.0));
                if low.is_some() {
                    range.0 = number(Some(value), 0.0).ceil().max(0.0);
                } else {
                    range.1 = number(Some(value), 127.0).floor().min(127.0);
                }
            } else if key.starts_with("on_locc") || key.starts_with("on_hicc") {
                active = false;
            }
        }
        for (n, (lo, hi)) in ranges {
            let current = cc.get(&n).copied().unwrap_or_default();
            summary.cc_state.insert(n, current);
            active &= (lo..=hi).contains(&f64::from(current));
            if lo <= hi {
                summary
                    .cc_ranges
                    .entry(n)
                    .or_default()
                    .insert((lo as u8, hi as u8));
            }
        }
        if let (Some(expected), Some(selected)) = (get("sw_last").and_then(note), keyswitch) {
            active &= expected == selected;
        }
        if !active {
            summary.inactive += 1;
            continue;
        }

        // Validate the sample itself before concatenation can disguise a rooted path.
        validate_path(sample)?;
        let path = format!("{default_path}{sample}");
        summary.paths_fixed += usize::from(path.contains('\\'));
        let path = virtual_path(root, path.trim())?;
        let file = match sample_cache.get(&path) {
            Some(&cached) => cached,
            None => {
                let resolved = resolve_sample(&path)
                    .map(|name| virtual_path("", &name))
                    .transpose()?;
                let index = match resolved {
                    Some(name) => {
                        if let Some(&file) = file_index.get(&name) {
                            Some(file)
                        } else {
                            if samples.len() == MAX_SAMPLES {
                                return Err(SfzError::Limit("samples"));
                            }
                            let file = samples.len();
                            file_index.insert(name.clone(), file);
                            samples.push(name);
                            Some(file)
                        }
                    }
                    None => None,
                };
                sample_cache.insert(path, index);
                index
            }
        };
        let Some(file) = file else {
            summary.missing += 1;
            continue;
        };

        let release = matches!(get("trigger"), Some("release" | "release_key"));
        let seq_length = sequence(get("seq_length"));
        let next_group = group_index.len();
        let group = *group_index
            .entry((region.group, region.master, release, seq_length))
            .or_insert_with(|| {
                let label = get("group_label")
                    .or_else(|| get("master_label"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if release {
                            "Release".into()
                        } else {
                            format!("Group {}", next_group + 1)
                        }
                    });
                writeln!(groups, "group seq={seq_length} name={}", escape(&label)).unwrap();
                next_group
            });
        write_zone(&mut zones, file, group, release, &get)?;
        if zones.len() + groups.len() > MAX_TEXT {
            return Err(SfzError::Limit("program text"));
        }

        if !release && parameters.is_none() {
            parameters = Some(parameter_overrides(&get));
        }
        summary.imported += 1;
    }
    summary.groups = group_index.len();

    let mut program = String::from("mosaic 1\n");
    let name = entry.rsplit('/').next().unwrap();
    let name_without_extension = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    writeln!(
        program,
        "name {}\nsource sfz",
        escape(name_without_extension)
    )
    .unwrap();
    if !summary.cc_state.is_empty() {
        program.push_str("ccs");
        for (cc, value) in &summary.cc_state {
            write!(program, " {cc}={value}").unwrap();
        }
        program.push('\n');
    }
    writeln!(
        program,
        "report file={} reg={} imp={} grp={} inc={} pf={} miss={}",
        escape(name),
        summary.regions,
        summary.imported,
        summary.groups,
        summary.includes,
        summary.paths_fixed,
        summary.missing
    )
    .unwrap();
    for (key, count) in &summary.ignored {
        writeln!(program, "rign {} {count}", escape(key)).unwrap();
        if program.len() > MAX_TEXT {
            return Err(SfzError::Limit("program text"));
        }
    }
    for file in 0..samples.len() {
        writeln!(program, "file bundleSample:{file}").unwrap();
    }
    if program.len() + groups.len() + zones.len() > MAX_TEXT {
        return Err(SfzError::Limit("program text"));
    }
    program.push_str(&groups);
    program.push_str(&zones);
    Ok(SfzImport {
        program,
        sample_paths: samples,
        parameter_overrides: parameters.unwrap_or_default(),
        summary,
    })
}

fn sequence(value: Option<&str>) -> i32 {
    (number(value, 1.0) as i32).clamp(1, 64)
}

fn number(value: Option<&str>, default: f64) -> f64 {
    value
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(default)
}

fn midi(value: f64) -> u8 {
    value.round_ties_even().clamp(0.0, 127.0) as u8
}

fn controller(key: &str, prefix: &str) -> Option<u8> {
    key.strip_prefix(prefix)?.parse().ok().filter(|&n| n <= 127)
}

fn note(value: &str) -> Option<i32> {
    if let Ok(number) = value.parse::<i32>() {
        return (0..=127).contains(&number).then_some(number);
    }
    let (initial, octave) = value.split_at(value.chars().next()?.len_utf8());
    let mut semitone = match initial.as_bytes() {
        [b'c' | b'C'] => 0,
        [b'd' | b'D'] => 2,
        [b'e' | b'E'] => 4,
        [b'f' | b'F'] => 5,
        [b'g' | b'G'] => 7,
        [b'a' | b'A'] => 9,
        [b'b' | b'B'] => 11,
        _ => return None,
    };
    let octave = if let Some(rest) = octave.strip_prefix(['#', '♯']) {
        semitone += 1;
        rest
    } else if let Some(rest) = octave.strip_prefix(['b', '♭']) {
        semitone -= 1;
        rest
    } else {
        octave
    };
    if octave.starts_with('+') {
        return None;
    }
    let octave: i32 = octave.parse().ok()?;
    let number = (i64::from(octave) + 1) * 12 + semitone;
    (0..=127).contains(&number).then_some(number as i32)
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn validate_path(path: &str) -> Result<(), SfzError> {
    if path.is_empty()
        || path.len() > MAX_PATH
        || path.starts_with(['/', '\\'])
        || path.contains(':')
        || path.chars().any(char::is_control)
    {
        return Err(SfzError::InvalidPath);
    }
    Ok(())
}

fn virtual_path(directory: &str, path: &str) -> Result<String, SfzError> {
    validate_path(path)?;
    let mut components: Vec<_> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                components.pop().ok_or(SfzError::InvalidPath)?;
            }
            _ => components.push(part),
        }
    }
    let path = components.join("/");
    validate_path(&path)?;
    Ok(path)
}

fn escape(value: &str) -> String {
    let mut encoded = String::new();
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    encoded
}

#[derive(Default)]
struct Expansion {
    text: String,
    bytes_read: usize,
    includes: usize,
    missing: usize,
    stack: Vec<String>,
    defines: BTreeMap<String, String>,
}

impl Expansion {
    fn load(
        &mut self,
        path: &str,
        root: &str,
        text: &str,
        load_include: &mut impl FnMut(&str) -> Option<String>,
    ) -> Result<(), SfzError> {
        if self.stack.len() > MAX_DEPTH {
            return Err(SfzError::Limit("include depth"));
        }
        if self
            .stack
            .iter()
            .any(|active| active.eq_ignore_ascii_case(path))
        {
            return Err(SfzError::IncludeCycle);
        }
        self.bytes_read = self.bytes_read.saturating_add(text.len());
        if self.bytes_read > MAX_TEXT {
            return Err(SfzError::Limit("source text"));
        }

        self.stack.push(path.to_owned());
        let uncommented = strip_comments(text);
        for line in uncommented.lines() {
            if line.len() > MAX_LINE {
                return Err(SfzError::Limit("line length"));
            }
            let mut line = line.to_owned();
            if let Some(start) = line.find("#define")
                && let Some(after) = directive(&line[start..], "#define")
                && let Some(key) = after.split_ascii_whitespace().next()
                && key
                    .strip_prefix('$')
                    .is_some_and(|name| !name.is_empty() && name.bytes().all(word_char))
                && let value_tail = after[key.len()..].trim_start()
                && let Some(value) = value_tail.split_ascii_whitespace().next()
            {
                let end = line.len() - value_tail.len() + value.len();
                if self.defines.len() == MAX_DEFINES && !self.defines.contains_key(key) {
                    return Err(SfzError::Limit("defines"));
                }
                self.defines.insert(key.into(), value.into());
                line.replace_range(start..end, "");
            }
            if line.contains('$') {
                let mut defines: Vec<_> = self.defines.iter().collect();
                defines.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
                for (key, value) in defines {
                    let count = line.matches(key).count();
                    if count == 0 {
                        continue;
                    }
                    if line.len() - count * key.len() + count * value.len() > MAX_LINE {
                        return Err(SfzError::Limit("expanded line length"));
                    }
                    line = line.replace(key, value);
                }
            }
            let mut rest = line.as_str();
            while let Some(start) = rest.find("#include") {
                let Some(after) = directive(&rest[start..], "#include") else {
                    return Err(SfzError::InvalidInclude);
                };
                let (include, following) = after
                    .strip_prefix('"')
                    .and_then(|after| after.split_once('"'))
                    .ok_or(SfzError::InvalidInclude)?;
                self.push_line(&rest[..start])?;
                if self.includes == MAX_INCLUDES {
                    return Err(SfzError::Limit("include count"));
                }
                self.includes += 1;
                let root_path = virtual_path(root, include);
                let local_path = virtual_path(directory(path), include);
                if root_path.is_err() && local_path.is_err() {
                    return Err(SfzError::InvalidPath);
                }
                let mut found = None;
                for candidate in [root_path.as_ref().ok(), local_path.as_ref().ok()]
                    .into_iter()
                    .flatten()
                {
                    if let Some(body) = load_include(candidate) {
                        found = Some((candidate, body));
                        break;
                    }
                    if root_path == local_path {
                        break;
                    }
                }
                if let Some((candidate, body)) = found {
                    self.load(candidate, root, &body, load_include)?;
                } else {
                    self.missing += 1;
                }
                rest = following;
            }
            self.push_line(rest)?;
        }
        self.stack.pop();
        Ok(())
    }

    fn push_line(&mut self, line: &str) -> Result<(), SfzError> {
        if self.text.len() + line.len() + 1 > MAX_TEXT {
            return Err(SfzError::Limit("expanded text"));
        }
        self.text.push_str(line);
        self.text.push('\n');
        Ok(())
    }
}

fn directive<'a>(line: &'a str, directive: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(directive)?;
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim_start())
}

fn strip_comments(mut source: &str) -> String {
    let mut text = String::with_capacity(source.len());
    while let Some(offset) = source.find('/') {
        text.push_str(&source[..offset]);
        let comment = &source[offset..];
        source = if comment.starts_with("//") {
            &comment[comment.find('\n').unwrap_or(comment.len())..]
        } else if let Some(comment) = comment.strip_prefix("/*") {
            comment.split_once("*/").map_or("", |(_, rest)| rest)
        } else {
            text.push('/');
            &comment[1..]
        };
    }
    text.push_str(source);
    text
}

type Opcodes<'a> = BTreeMap<&'a str, &'a str>;
type Control<'a> = Vec<(&'a str, &'a str)>;

struct Region<'a> {
    layers: [Rc<Opcodes<'a>>; 4],
    group: usize,
    master: usize,
}

impl<'a> Region<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.layers
            .iter()
            .rev()
            .find_map(|ops| ops.get(key))
            .copied()
    }

    fn effective_ops(&self) -> Opcodes<'a> {
        self.layers
            .iter()
            .flat_map(|layer| layer.iter().map(|(&key, &value)| (key, value)))
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Control,
    Opcodes(usize),
    Other,
}

impl Section {
    const REGION: Self = Self::Opcodes(3);
}

enum Token<'a> {
    Header(&'a str),
    Key(&'a str),
}

fn word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn tokens(line: &str) -> impl Iterator<Item = (usize, usize, Token<'_>)> {
    let bytes = line.as_bytes();
    let mut cursor = 0;
    std::iter::from_fn(move || {
        while cursor < bytes.len() {
            let start = cursor;
            let header = bytes[start] == b'<';
            let word = start + usize::from(header);
            cursor = word
                + bytes[word..]
                    .iter()
                    .take_while(|&&byte| word_char(byte))
                    .count();
            if cursor > word {
                if header && bytes.get(cursor) == Some(&b'>') {
                    let name = &line[word..cursor];
                    cursor += 1;
                    return Some((start, cursor, Token::Header(name)));
                }
                if !header && bytes.get(cursor) == Some(&b'=') {
                    let key = &line[word..cursor];
                    cursor += 1;
                    return Some((start, cursor, Token::Key(key)));
                }
            }
            if cursor == start {
                cursor += 1;
            }
        }
        None
    })
}

fn parse(text: &str) -> Result<(Control<'_>, Vec<Region<'_>>), SfzError> {
    let mut control = Vec::new();
    let mut regions = Vec::new();
    let mut section = Section::Other;
    let mut layers: [Rc<Opcodes<'_>>; 4] = Default::default();
    let mut group = 0;
    let mut master = 0;
    let mut count = 0;
    for line in text.lines() {
        let mut tokens = tokens(line).peekable();
        while let Some((_, end, token)) = tokens.next() {
            count += 1;
            if count > MAX_OPCODES {
                return Err(SfzError::Limit("opcodes"));
            }
            match token {
                Token::Header(header) => {
                    if section == Section::REGION {
                        regions.push(Region {
                            layers: layers.clone(),
                            group,
                            master,
                        });
                    }
                    section = match header {
                        "control" => {
                            control.clear();
                            Section::Control
                        }
                        "global" => Section::Opcodes(0),
                        "master" => {
                            master += 1;
                            group += 1;
                            Section::Opcodes(1)
                        }
                        "group" => {
                            group += 1;
                            Section::Opcodes(2)
                        }
                        "region" => {
                            if regions.len() == MAX_REGIONS {
                                return Err(SfzError::Limit("regions"));
                            }
                            Section::REGION
                        }
                        _ => Section::Other,
                    };
                    if let Section::Opcodes(layer) = section {
                        layers[layer..].fill_with(Rc::default);
                    }
                }
                Token::Key(key) => {
                    let until = tokens.peek().map_or(line.len(), |&(start, _, _)| start);
                    let mut value = line[end..until].trim();
                    if key != "sample" && !key.ends_with("label") && !key.starts_with("label_cc") {
                        value = value.split_ascii_whitespace().next().unwrap_or("");
                    }
                    match section {
                        Section::Control => control.push((key, value)),
                        Section::Opcodes(layer) => {
                            let ops = Rc::make_mut(&mut layers[layer]);
                            if ops.len() == MAX_LAYER_OPCODES && !ops.contains_key(key) {
                                return Err(SfzError::Limit("opcodes in section"));
                            }
                            ops.insert(key, value);
                        }
                        Section::Other => {}
                    }
                }
            }
        }
    }
    if section == Section::REGION {
        regions.push(Region {
            layers,
            group,
            master,
        });
    }
    Ok((control, regions))
}

fn write_zone<'a>(
    zones: &mut String,
    file: usize,
    group: usize,
    release: bool,
    get: &impl Fn(&str) -> Option<&'a str>,
) -> Result<(), SfzError> {
    let named_note = |key| get(key).and_then(note);
    let single = named_note("key");
    let lo = named_note("lokey").or(single).unwrap_or(0);
    let hi = named_note("hikey").or(single).unwrap_or(127);
    let implicit_root =
        if get("key").is_none() && (get("lokey").is_some() || get("hikey").is_some()) {
            (lo + hi) / 2
        } else {
            60
        };
    let mut root = named_note("pitch_keycenter")
        .or(single)
        .unwrap_or(implicit_root);
    if lo == hi && number(get("pitch_keytrack"), 100.0).abs() < 1.0 {
        root = lo;
    }
    let num = |key, default| number(get(key), default);
    let vlo = midi(num("lovel", 0.0));
    let vhi = midi(num("hivel", 127.0));
    let tune = num("tune", 0.0) + 100.0 * num("transpose", 0.0);
    let amplitude = num("amplitude", 100.0);
    let gain = num("volume", 0.0)
        + if amplitude > 0.0 {
            20.0 * (amplitude / 100.0).log10()
        } else {
            -96.0
        };
    // Playback stays within these ranges too, so one odd region does not cost the instrument.
    let gain = gain.clamp(-200.0, 96.0);
    let tune = tune.clamp(-25_600.0, 25_600.0);
    write!(
        zones,
        "zone f={file} g={group} root={root} klo={} khi={} vlo={} vhi={}",
        lo.min(hi),
        lo.max(hi),
        vlo.min(vhi),
        vlo.max(vhi)
    )
    .unwrap();
    let mut numeric = |key, value: f64, default| {
        if value != default {
            write!(zones, " {key}={value:.6}").unwrap();
        }
    };
    numeric("tune", tune, 0.0);
    numeric("gain", gain, 0.0);
    numeric("pan", (num("pan", 0.0) / 100.0).clamp(-1.0, 1.0), 0.0);
    numeric("s", num("offset", 0.0).max(0.0), 0.0);
    let end = num("end", -1.0);
    if end > 0.0 {
        numeric("e", end, -1.0);
    }
    if matches!(
        get("loop_mode").or_else(|| get("loopmode")),
        Some("loop_continuous" | "loop_sustain")
    ) {
        numeric("lm", 1.0, 0.0);
        let start = number(get("loop_start").or_else(|| get("loopstart")), -1.0);
        let end = number(get("loop_end").or_else(|| get("loopend")), -1.0);
        if start >= 0.0 {
            numeric("ls", start, -1.0);
        }
        if end >= 0.0 {
            numeric("le", end, -1.0);
        }
        numeric("xf", num("loop_crossfade", 0.0).clamp(0.0, 2.0), 0.0);
    }
    numeric("rlo", num("lorand", 0.0).clamp(0.0, 1.0), 0.0);
    numeric("rhi", num("hirand", 1.0).clamp(0.0, 1.0), 1.0);
    let mut integer = |key, value, default| {
        if value != default {
            write!(zones, " {key}={value}").unwrap();
        }
    };
    integer("seq", sequence(get("seq_position")), 1);
    integer("trig", i32::from(release), 0);
    integer("excl", num("group", 0.0) as i32, 0);
    integer("off", num("off_by", 0.0) as i32, 0);
    integer("om", i32::from(get("off_mode") == Some("normal")), 0);
    for (input, output) in [
        ("xfin_lokey", "xkil"),
        ("xfin_hikey", "xkih"),
        ("xfout_lokey", "xkol"),
        ("xfout_hikey", "xkoh"),
    ] {
        integer(output, named_note(input).unwrap_or(-1), -1);
    }
    for (input, output) in [
        ("xfin_lovel", "xvil"),
        ("xfin_hivel", "xvih"),
        ("xfout_lovel", "xvol"),
        ("xfout_hivel", "xvoh"),
    ] {
        if let Some(value) = get(input) {
            integer(output, i32::from(midi(number(Some(value), 0.0))), -1);
        }
    }
    zones.push('\n');
    Ok(())
}

fn parameter_overrides<'a>(get: &impl Fn(&str) -> Option<&'a str>) -> Vec<(&'static str, f32)> {
    let mut params = Vec::new();
    let norm = |value: f64, min: f64, max: f64| {
        ((value.max(min) / min).ln() / (max / min).ln()).clamp(0.0, 1.0) as f32
    };
    for (opcode, parameter, min, max) in [
        ("ampeg_attack", "attack", 0.0005, 4.0),
        ("ampeg_decay", "decay", 0.002, 6.0),
        ("ampeg_release", "release", 0.002, 6.0),
    ] {
        if let Some(value) = get(opcode) {
            params.push((parameter, norm(number(Some(value), 0.0), min, max)));
        }
    }
    if let Some(sustain) = get("ampeg_sustain") {
        params.push((
            "sustain",
            (number(Some(sustain), 100.0) / 100.0).clamp(0.0, 1.0) as f32,
        ));
    }
    if let Some(bend) = get("bend_up") {
        let semitones = (number(Some(bend), 200.0).abs() / 100.0).round_ties_even();
        params.push(("bendrange", (semitones / 24.0).clamp(0.0, 1.0) as f32));
    }
    if get("fil_type").unwrap_or("lpf_2p").starts_with("lpf")
        && let Some(value) = get("cutoff")
    {
        let cutoff = number(Some(value), 20_000.0);
        if cutoff < 18_000.0 {
            params.push(("filtertype", 1.0 / 3.0));
            params.push(("cutoff", norm(cutoff, 20.0, 20_000.0)));
        }
    }
    params
}

fn family(opcode: &str) -> Option<String> {
    if matches!(
        opcode,
        "sample"
            | "key"
            | "lokey"
            | "hikey"
            | "pitch_keycenter"
            | "pitch_keytrack"
            | "lovel"
            | "hivel"
            | "tune"
            | "transpose"
            | "volume"
            | "pan"
            | "amplitude"
            | "offset"
            | "end"
            | "loop_mode"
            | "loopmode"
            | "loop_start"
            | "loopstart"
            | "loop_end"
            | "loopend"
            | "loop_crossfade"
            | "trigger"
            | "seq_length"
            | "seq_position"
            | "lorand"
            | "hirand"
            | "group"
            | "off_by"
            | "off_mode"
            | "xfin_lokey"
            | "xfin_hikey"
            | "xfout_lokey"
            | "xfout_hikey"
            | "xfin_lovel"
            | "xfin_hivel"
            | "xfout_lovel"
            | "xfout_hivel"
            | "ampeg_attack"
            | "ampeg_decay"
            | "ampeg_sustain"
            | "ampeg_release"
            | "sw_last"
            | "sw_default"
            | "sw_lokey"
            | "sw_hikey"
            | "group_label"
            | "master_label"
            | "region_label"
            | "default_path"
            | "note_offset"
            | "octave_offset"
            | "bend_up"
            | "bend_down"
            | "cutoff"
            | "fil_type"
    ) || ["locc", "hicc", "set_cc", "label_cc"]
        .iter()
        .any(|prefix| opcode.starts_with(prefix))
    {
        return None;
    }
    if opcode.starts_with("amp_velcurve_") {
        return Some("amp_velcurve*".into());
    }
    if let Some((prefix, _)) = opcode.split_once('_')
        && (matches!(
            prefix,
            "pitcheg" | "fileg" | "ampeg" | "pitchlfo" | "amplfo" | "fillfo"
        ) || ["eg", "lfo", "var"]
            .into_iter()
            .any(|family| prefix.strip_prefix(family).is_some_and(digits)))
    {
        return Some(format!("{prefix}*"));
    }
    if let Some((prefix, cc)) = opcode.rsplit_once('_')
        && cc
            .strip_prefix("oncc")
            .or_else(|| cc.strip_prefix("cc"))
            .is_some_and(digits)
    {
        return Some(format!("{prefix}_cc*"));
    }
    Some(opcode.into())
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}
