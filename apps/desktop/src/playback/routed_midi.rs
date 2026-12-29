// SPDX-License-Identifier: AGPL-3.0-only
//! What the tracks behind another track's MIDI In send now, with or without a take.
//! Nota ea4778c2 keeps the same books per receiver (MidiFanIn.h, MidiNoteBook.h).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use ndms_midi::MidiEventKind;
use ndms_realtime::{GraphStamp, RoutedMidi, RoutedMidiKind};
use ndms_session::{ProjectSession, TrackId};
use serde_json::Value;

/// Graphs that may still be on their way to the audio thread.
const GRAPHS: usize = 64;

/// The tracks that a track's MIDI In selects, as the engine reads them.
fn midi_sources(tracks: &[Value], index: usize) -> Vec<usize> {
    let track = &tracks[index];
    if track["type"] != 1 || !track["frozenState"].is_null() {
        return Vec::new();
    }
    let selected = match track["midiFromTracks"].as_array() {
        Some(rows) => rows.iter().filter_map(Value::as_u64).collect(),
        None => Vec::from_iter(track["midiFrom"].as_u64()),
    };
    let mut sources: Vec<_> = selected
        .into_iter()
        .filter_map(|source| usize::try_from(source).ok())
        .filter(|&source| source < tracks.len())
        .collect();
    sources.sort_unstable();
    sources.dedup();
    if sources
        .iter()
        .any(|&source| source == index || tracks[source]["type"] != 1)
    {
        return Vec::new();
    }
    sources.retain(|&source| tracks[source]["frozenState"].is_null());
    sources
}

/// Whether a track records what other tracks send.
pub(crate) fn listens(tracks: &[Value], index: usize) -> bool {
    !midi_sources(tracks, index).is_empty()
}

/// Who listens to whom in one graph.
#[derive(Default)]
pub(crate) struct Routing {
    tracks: Vec<TrackId>,
    receivers: BTreeMap<TrackId, Vec<TrackId>>,
    /// The MIDI effects of each source, without their knobs.
    effects: BTreeMap<TrackId, Value>,
}

impl Routing {
    fn from_session(session: &ProjectSession) -> Self {
        let rows = session.document().manifest()["tracks"].as_array();
        let rows = rows.map_or(&[][..], Vec::as_slice);
        let id = |index| session.track_id(index);
        let mut routing = Self {
            tracks: (0..rows.len()).map_while(id).collect(),
            ..Self::default()
        };
        for (index, &receiver) in routing.tracks.iter().enumerate() {
            let sources = midi_sources(rows, index);
            if sources.is_empty() {
                continue;
            }
            for &source in &sources {
                (routing.effects)
                    .entry(routing.tracks[source])
                    .or_insert_with(|| structure(&rows[source]["midiEffects"]));
            }
            let sources = sources.iter().map(|&source| routing.tracks[source]);
            routing.receivers.insert(receiver, sources.collect());
        }
        routing
    }

    pub(crate) fn sources(&self, receiver: TrackId) -> &[TrackId] {
        self.receivers.get(&receiver).map_or(&[], Vec::as_slice)
    }
}

/// A device chain without the values of its knobs, which leave held notes alone.
fn structure(value: &Value) -> Value {
    match value {
        Value::Array(rows) => rows.iter().map(structure).collect(),
        Value::Object(fields) => {
            let kept = fields.iter().filter(|(key, _)| *key != "params");
            Value::Object(
                kept.map(|(key, value)| (key.clone(), structure(value)))
                    .collect(),
            )
        }
        value => value.clone(),
    }
}

/// Where the transport started, jumped or wrapped.
#[derive(Clone, Copy)]
pub(crate) struct Rolling {
    pub(crate) clock: u64,
    /// The song frame that follows.
    pub(crate) frame: u64,
    /// What loop wraps have taken off the transport so far.
    pub(crate) looped: u64,
}

/// Everything that happened at one frame of the output.
#[derive(Default)]
pub(crate) struct Moment {
    pub(crate) clock: u64,
    pub(crate) routing: Option<Arc<Routing>>,
    pub(crate) stopped: bool,
    pub(crate) rolling: Option<Rolling>,
    /// Clips start over. What they still hold is sent again in this moment.
    pub(crate) restarted: bool,
    /// The armed rolling take begins at this song frame.
    pub(crate) take: Option<u64>,
    events: Vec<Event>,
}

#[derive(Clone, Copy)]
struct Event {
    source: TrackId,
    /// The song frame, or `None` while the transport rests.
    frame: Option<u64>,
    kind: MidiEventKind,
}

/// A note that a source holds down.
#[derive(Clone, Copy)]
pub(crate) struct Press {
    pub(crate) source: TrackId,
    pub(crate) token: u64,
    pub(crate) pitch: u8,
    pub(crate) velocity: f32,
    /// The song frame of the press, if the song was rolling and has not jumped since.
    pub(crate) frame: Option<u64>,
    /// Pitch bend, pressure and timbre.
    pub(crate) expression: [Option<f32>; 3],
}

impl Press {
    /// A key somebody plays, as opposed to a clip's note.
    fn live(&self) -> bool {
        self.token >> 63 != 0
    }
}

pub(crate) type NoteKey = (TrackId, u64, u8);

fn key(press: &Press) -> NoteKey {
    (press.source, press.token, press.pitch)
}

/// The latest value of a controller, and when it was moved among all the others.
#[derive(Clone, Copy)]
pub(crate) struct Control {
    pub(crate) value: f32,
    pub(crate) order: u64,
}

/// What changed in one moment, in the order that the notes of a take follow.
#[derive(Default)]
pub(crate) struct Changes {
    /// Sources that are gone, or whose effects were replaced.
    pub(crate) removed: BTreeSet<TrackId>,
    pub(crate) released: Vec<NoteKey>,
    pub(crate) pressed: Vec<Press>,
    /// Notes that were pressed and let go at once.
    pub(crate) tapped: Vec<NoteKey>,
    pub(crate) expressed: Vec<(NoteKey, usize, f32)>,
}

#[derive(Clone, Default)]
pub(crate) struct Sources {
    pub(crate) routing: Arc<Routing>,
    /// In the order of their presses.
    pub(crate) notes: Vec<Press>,
    controls: BTreeMap<(TrackId, u8), Control>,
    pub(crate) rolling: Option<Rolling>,
    order: u64,
}

impl Sources {
    pub(crate) fn next_order(&mut self) -> u64 {
        self.order += 1;
        self.order
    }

    pub(crate) fn controls(
        &self,
        sources: &[TrackId],
        number: u8,
    ) -> impl Iterator<Item = Control> {
        let find = move |&source| self.controls.get(&(source, number)).copied();
        sources.iter().filter_map(find)
    }

    /// The controllers that one of these sources has moved.
    pub(crate) fn moved(&self, sources: &[TrackId]) -> impl Iterator<Item = u8> {
        let keys = self.controls.keys();
        keys.filter(|(source, _)| sources.contains(source))
            .map(|&(_, number)| number)
    }

    pub(crate) fn apply(&mut self, moment: &Moment) -> Changes {
        let mut changes = Changes::default();
        if let Some(next) = &moment.routing {
            let last = std::mem::replace(&mut self.routing, Arc::clone(next));
            let changed = |source| last.effects.get(&source) != next.effects.get(&source);
            changes.removed = (last.effects.keys().copied())
                .filter(|&source| changed(source))
                .collect();
            for press in (self.notes).extract_if(.., |press| {
                !next.effects.contains_key(&press.source) || changed(press.source)
            }) {
                changes.released.push(key(&press));
            }
            self.controls
                .retain(|&(source, _), _| next.effects.contains_key(&source) && !changed(source));
        }
        // A new graph starts clips over without letting go of anything, and so does a loop. A
        // stop or a jump of the rolling song resets a source (RenderBlockLoop.cpp:429-445), and
        // so does another slot (RenderMidiAndSynth.cpp:595-617). That ends the keys that
        // somebody holds on it as well.
        let wrapped = (self.rolling.zip(moment.rolling))
            .is_some_and(|(last, next)| last.looped != next.looped);
        let same_graph = moment.routing.is_none() && !wrapped;
        let reset = self.rolling.is_some() && (moment.stopped || same_graph);
        let jumped = reset && (moment.stopped || moment.restarted);
        if moment.stopped {
            self.rolling = None;
        }
        self.rolling = moment.rolling.or(self.rolling);
        let mut restarted = BTreeSet::new();
        for event in &moment.events {
            if matches!(event.kind, MidiEventKind::AllNotesOff) {
                restarted.insert(event.source);
            }
        }
        let sent = |press: &Press| {
            moment.events.iter().any(|event| {
                event.source == press.source
                    && matches!(event.kind, MidiEventKind::NoteOn { note_id, pitch, velocity }
                        if (note_id, pitch) == (press.token, press.pitch) && velocity > 0.0)
            })
        };
        for press in self.notes.extract_if(.., |press| {
            (moment.stopped || moment.restarted || restarted.contains(&press.source))
                && (reset || !press.live())
                && !sent(press)
        }) {
            changes.released.push(key(&press));
        }
        if jumped {
            self.controls.clear();
            for press in &mut self.notes {
                press.frame = None;
            }
        }
        let held: BTreeSet<_> = self.notes.iter().map(key).collect();
        for event in &moment.events {
            self.event(event, &held, &mut changes);
        }
        changes
    }

    fn event(&mut self, event: &Event, held: &BTreeSet<NoteKey>, changes: &mut Changes) {
        let source = event.source;
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0.0 => {
                let press = Press {
                    source,
                    token: note_id,
                    pitch,
                    velocity,
                    frame: event.frame,
                    expression: [None; 3],
                };
                if !self.notes.iter().any(|held| key(held) == key(&press)) {
                    self.notes.push(press);
                    changes.pressed.push(press);
                }
            }
            MidiEventKind::NoteOff { note_id, pitch, .. }
            | MidiEventKind::NoteOn { note_id, pitch, .. } => {
                let released = (source, note_id, pitch);
                if let Some(index) = self.notes.iter().position(|note| key(note) == released) {
                    self.notes.remove(index);
                    if held.contains(&released) {
                        changes.released.push(released);
                    } else {
                        changes.tapped.push(released);
                    }
                }
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                let on_pitch = |note: &Press| note.source == source && note.pitch == pitch;
                let exact =
                    (self.notes.iter()).rposition(|note| on_pitch(note) && note.token == note_id);
                // Live expression addresses a pitch, and its latest note takes it.
                let latest = || {
                    (note_id >> 63 != 0)
                        .then(|| self.notes.iter().rposition(on_pitch))
                        .flatten()
                };
                if let Some(index) = exact.or_else(latest) {
                    let note = &mut self.notes[index];
                    note.expression[dimension as usize] = Some(value);
                    (changes.expressed).push((key(note), dimension as usize, value));
                }
            }
            kind => {
                if let MidiEventKind::Controller {
                    controller, value, ..
                } = kind.with_normalized_controller()
                    && !reserved(controller)
                {
                    let order = self.next_order();
                    self.controls
                        .insert((source, controller), Control { value, order });
                }
            }
        }
    }
}

/// Data entry, parameter numbers and channel mode messages are never recorded.
pub(crate) fn reserved(controller: u8) -> bool {
    matches!(controller, 6 | 38 | 96..=101 | 120..=127)
}

/// The playback side of the connection. It follows the sources even while nothing is recorded,
/// so that a take can begin with what is already held.
#[derive(Default)]
pub(crate) struct RoutedMidiHub {
    connection: Option<u64>,
    graphs: VecDeque<(GraphStamp, Arc<Routing>)>,
    waiting: Vec<RoutedMidi>,
    lost: u64,
    sources: Sources,
}

/// What arrived since the last read, and what the sources held before it.
pub(crate) struct Batch {
    pub(crate) before: Sources,
    pub(crate) moments: Vec<Arc<Moment>>,
    /// Every moment before this clock has arrived.
    pub(crate) through: u64,
    /// Something is missing from the moments.
    pub(crate) lost: bool,
    pub(crate) connected: bool,
    /// This is another output than before.
    pub(crate) reconnected: bool,
}

impl RoutedMidiHub {
    /// Remember who listens to whom in the graph of this revision, before it can play.
    pub(crate) fn follow(&mut self, session: &ProjectSession) {
        let stamp = super::stamp(session);
        if self.graphs.iter().any(|(known, _)| *known == stamp) {
            return;
        }
        if self.graphs.len() == GRAPHS {
            self.graphs.pop_front();
        }
        let routing = Arc::new(Routing::from_session(session));
        self.graphs.push_back((stamp, routing));
    }

    fn read(&mut self, output: Option<&mut ndms_io::Output>) -> Batch {
        let connection = output.as_deref().map(ndms_io::Output::monitor_connection);
        let reconnected = self.connection != connection;
        if reconnected {
            *self = Self {
                connection,
                graphs: std::mem::take(&mut self.graphs),
                ..Self::default()
            };
        }
        let mut arrived = Vec::new();
        let (mut through, mut lost) = (0, 0);
        if let Some(output) = output {
            let input = output.control().routed_midi();
            through = input.read(|item| arrived.push(item));
            lost = input.lost();
        }
        Batch {
            connected: connection.is_some(),
            reconnected,
            ..self.sort(arrived, through, lost)
        }
    }

    /// Hand over a stream that a test wrote.
    #[cfg(test)]
    pub(crate) fn feed(&mut self, arrived: Vec<RoutedMidi>, through: u64, lost: u64) -> Batch {
        self.sort(arrived, through, lost)
    }

    fn sort(&mut self, arrived: Vec<RoutedMidi>, through: u64, lost: u64) -> Batch {
        let mut batch = Batch {
            before: self.sources.clone(),
            moments: Vec::new(),
            through,
            lost: std::mem::replace(&mut self.lost, lost) != lost,
            connected: true,
            reconnected: false,
        };
        // One render reports its sources one after the other.
        self.waiting.extend(arrived);
        self.waiting.sort_by_key(|item| item.clock);
        let ready = self.waiting.partition_point(|item| item.clock < through);
        let items: Vec<_> = self.waiting.drain(..ready).collect();
        let mut routing = Arc::clone(&self.sources.routing);
        for items in items.chunk_by(|left, right| left.clock == right.clock) {
            // The clock stands still while nothing is rendered, so the song can stop and start at
            // the same time. What the stop ends is over when a take from the stop begins.
            let after = |from, found: fn(&RoutedMidiKind) -> bool| {
                (items.iter().enumerate().skip(from))
                    .find_map(|(at, item)| found(&item.kind).then_some(at))
            };
            let started =
                after(0, |kind| matches!(kind, RoutedMidiKind::Stopped)).and_then(|stop| {
                    after(stop, |kind| matches!(kind, RoutedMidiKind::Rolling { .. }))
                });
            let (stopped, items) = items.split_at(started.unwrap_or(0));
            for items in [stopped, items]
                .into_iter()
                .filter(|items| !items.is_empty())
            {
                let moment = self.moment(items, &mut routing, &mut batch.lost);
                self.sources.apply(&moment);
                batch.moments.push(Arc::new(moment));
            }
        }
        if batch.lost {
            // A missing release would hold its note for good.
            self.sources.notes.clear();
        }
        batch
    }

    fn moment(&self, items: &[RoutedMidi], routing: &mut Arc<Routing>, lost: &mut bool) -> Moment {
        let mut moment = Moment {
            clock: items[0].clock,
            ..Moment::default()
        };
        for item in items {
            match item.kind {
                RoutedMidiKind::Graph(stamp) => {
                    let known = self.graphs.iter().find(|(known, _)| *known == stamp);
                    *lost |= known.is_none();
                    *routing = known.map_or_else(Default::default, |(_, next)| Arc::clone(next));
                    moment.routing = Some(Arc::clone(routing));
                }
                RoutedMidiKind::Rolling { frame, looped } => {
                    moment.rolling = Some(Rolling {
                        clock: item.clock,
                        frame,
                        looped,
                    });
                }
                RoutedMidiKind::Stopped => {
                    moment.stopped = true;
                    moment.rolling = None;
                }
                RoutedMidiKind::Restarted => moment.restarted = true,
                RoutedMidiKind::Take { frame } => moment.take = Some(frame),
                RoutedMidiKind::Event { frame, event } => {
                    if let Some(&source) = routing.tracks.get(event.track) {
                        moment.events.push(Event {
                            source,
                            frame,
                            kind: event.kind,
                        });
                    }
                }
            }
        }
        moment
    }
}

impl super::Playback {
    /// Read what the sources sent. Call this in every frame, also while nothing is recorded.
    pub(crate) fn read_routed_midi(&mut self, session: Option<&ProjectSession>) -> Batch {
        if let Some(session) = session {
            self.routed_midi.follow(session);
        }
        self.routed_midi.read(self.output.as_mut())
    }
}

impl super::Playback {
    /// Whether a take needs the song to play for it, because it records other tracks.
    pub(crate) fn plays_recorded_sources(&self, session: &ProjectSession) -> bool {
        let rows = session.document().manifest()["tracks"].as_array();
        let rows = rows.map_or(&[][..], Vec::as_slice);
        let recorded = |index: usize| rows[index]["armed"] == true && listens(rows, index);
        self.output.is_some() && (0..rows.len()).any(recorded)
    }
}

impl crate::Desktop {
    /// Hand what the sources sent to every take. Nothing is lost while no take listens.
    pub(crate) fn pass_on_routed_midi(&mut self) {
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        let batch = self.playback.read_routed_midi(session);
        self.recording.receive_routed_midi(&batch);
    }
}
