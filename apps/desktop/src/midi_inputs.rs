// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

use ndms_io::{IoError, MidiEvent, MidiInput, MidiInputPoll};

mod held;
pub(crate) use held::{Held, Input};

const CAPACITY: usize = 4096;

thread_local! {
    // Desktop's playback, recording and Learn all poll on the UI thread.
    static SOURCES: RefCell<BTreeMap<i32, Weak<RefCell<Source>>>> = RefCell::default();
}

/// What a take that opens now would miss: the keys still down and the last position of every
/// controller, wheel and channel pressure, oldest first.
#[derive(Clone, Default)]
struct Pressed {
    events: Vec<MidiEvent>,
    /// The MPE zones and bend ranges that the device has set, oldest first. Each is the
    /// parameter's number and its data.
    setup: Vec<[MidiEvent; 3]>,
}

impl Pressed {
    fn observe(&mut self, packet: MidiEvent) {
        let [header, command, number, value] = packet.words()[0].to_be_bytes();
        if header >> 4 != 2 {
            return;
        }
        let key = |event: &MidiEvent| {
            let [_, command, number, _] = event.words()[0].to_be_bytes();
            (command, if command < 0xd0 { number } else { 0 })
        };
        let channel = command & 15;
        match command & 0xf0 {
            0x80 | 0x90 => {
                self.events
                    .retain(|event| key(event) != (0x90 | channel, number));
                if command & 0xf0 == 0x90 && value != 0 {
                    self.events.push(packet);
                }
            }
            0xb0 if matches!(number, 120 | 123) => {
                self.events.retain(|event| key(event).0 != 0x90 | channel);
            }
            0xb0 if number > 120 => {}
            0xb0 if number == 6 => {
                let selected = |number| {
                    let mut events = self.events.iter();
                    events.find(|event| key(event) == (command, number))
                };
                let (Some(&high), Some(&low)) = (selected(101), selected(100)) else {
                    return;
                };
                let parameter = [high, low].map(|event| event.words()[0] as u8);
                if matches!(parameter, [0, 0 | 6]) {
                    self.setup
                        .retain(|[_, last, _]| last.words() != low.words());
                    self.setup.push([high, low, packet]);
                }
            }
            0xb0 | 0xd0 | 0xe0 => {
                self.events.retain(|event| key(event) != key(&packet));
                self.events.push(packet);
            }
            _ => {}
        }
    }

    fn into_events(self) -> Vec<MidiEvent> {
        self.setup
            .into_iter()
            .flatten()
            .chain(self.events)
            .collect()
    }
}

#[derive(Default)]
struct Source {
    native: Option<MidiInput>,
    #[cfg(test)]
    synthetic: Option<VecDeque<MidiInputPoll>>,
    readers: Vec<Weak<RefCell<Reader>>>,
    held: Pressed,
    surface_claims: usize,
    released_at: Option<u64>,
    disconnected_while_claimed: Option<bool>,
}

impl Source {
    fn poll(&mut self) -> MidiInputPoll {
        #[cfg(test)]
        if let Some(packets) = &mut self.synthetic {
            return packets.pop_front().unwrap_or(MidiInputPoll::Empty);
        }
        self.native
            .as_mut()
            .map_or(MidiInputPoll::Disconnected, MidiInput::poll)
    }

    fn poll_and_dispatch(&mut self) -> MidiInputPoll {
        let event = self.poll();
        if event == MidiInputPoll::Disconnected {
            self.native = None;
            #[cfg(test)]
            {
                self.synthetic = None;
            }
        }
        if event != MidiInputPoll::Empty {
            self.dispatch(Delivery::Midi(event));
        }
        event
    }

    fn connected(&self) -> bool {
        #[cfg(test)]
        if self.synthetic.is_some() {
            return true;
        }
        self.native.is_some()
    }

    fn drain(&mut self) {
        if !self.connected() {
            return;
        }
        for _ in 0..CAPACITY {
            if matches!(
                self.poll_and_dispatch(),
                MidiInputPoll::Empty | MidiInputPoll::Disconnected
            ) {
                break;
            }
        }
    }

    fn dispatch(&mut self, event: Delivery) {
        let claimed = match event {
            Delivery::Midi(MidiInputPoll::Event(packet)) => {
                self.surface_claims != 0
                    || self
                        .released_at
                        .is_some_and(|release| packet.host_time <= release)
            }
            Delivery::Midi(MidiInputPoll::Overrun) => self.surface_claims != 0,
            Delivery::Midi(MidiInputPoll::Disconnected) => {
                // A shared handle stays disconnected after the controller drops its claim.
                *self
                    .disconnected_while_claimed
                    .get_or_insert(self.surface_claims != 0)
            }
            _ => false,
        };
        match event {
            Delivery::Midi(MidiInputPoll::Event(packet)) if !claimed => self.held.observe(packet),
            Delivery::Midi(MidiInputPoll::Event(_)) => {}
            Delivery::SurfaceClaimed(_) => self.held.events.clear(),
            _ => self.held = Pressed::default(),
        }
        self.readers.retain(|reader| {
            let Some(reader) = reader.upgrade() else {
                return false;
            };
            let mut reader = reader.borrow_mut();
            match event {
                Delivery::Midi(event) if !reader.musical || !claimed => reader.receive(event),
                Delivery::SurfaceClaimed(_) if reader.musical => reader.push(event),
                _ => {}
            }
            true
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Midi(MidiInputPoll),
    SurfaceClaimed(u64),
    SurfaceDisconnected,
}

#[derive(Default)]
struct Reader {
    since: u64,
    held: Pressed,
    events: VecDeque<Delivery>,
    musical: bool,
    loss: Option<MidiInputPoll>,
}

impl Reader {
    fn receive(&mut self, event: MidiInputPoll) {
        match event {
            MidiInputPoll::Event(packet) if packet.host_time >= self.since => {
                self.push(Delivery::Midi(event));
            }
            MidiInputPoll::Event(packet) => self.held.observe(packet),
            MidiInputPoll::Overrun | MidiInputPoll::Disconnected => {
                self.events.clear();
                self.loss = Some(event);
            }
            _ => {}
        }
    }

    fn push(&mut self, event: Delivery) {
        if self.loss.is_some() {
            return;
        }
        if self.events.len() < CAPACITY {
            self.events.push_back(event);
        } else {
            self.events.clear();
            self.loss = Some(MidiInputPoll::Overrun);
        }
    }

    fn poll(&mut self) -> Delivery {
        self.loss
            .take()
            .map(Delivery::Midi)
            .or_else(|| self.events.pop_front())
            .unwrap_or(Delivery::Midi(MidiInputPoll::Empty))
    }
}

pub(crate) struct Subscription {
    source: Rc<RefCell<Source>>,
    reader: Rc<RefCell<Reader>>,
    claims_surface: Cell<bool>,
}

impl Subscription {
    pub(crate) fn open(id: i32) -> Result<Self, IoError> {
        Self::open_reader(id, false)
    }

    pub(crate) fn open_musical(id: i32) -> Result<Self, IoError> {
        Self::open_reader(id, true)
    }

    fn open_reader(id: i32, musical: bool) -> Result<Self, IoError> {
        let since = ndms_io::midi_host_time();
        SOURCES.with(|sources| {
            let mut sources = sources.borrow_mut();
            sources.retain(|_, source| source.strong_count() != 0);
            let source = sources
                .get(&id)
                .and_then(Weak::upgrade)
                .filter(|source| source.borrow().connected());
            let source = match source {
                Some(source) => source,
                None => {
                    let source = Rc::new(RefCell::new(Source {
                        native: Some(MidiInput::open(id)?),
                        ..Source::default()
                    }));
                    sources.insert(id, Rc::downgrade(&source));
                    source
                }
            };
            Ok(Self::subscribe(source, since, musical))
        })
    }

    fn subscribe(source: Rc<RefCell<Source>>, since: u64, musical: bool) -> Self {
        let reader = Rc::new(RefCell::new(Reader {
            since,
            held: source.borrow().held.clone(),
            musical,
            ..Reader::default()
        }));
        let mut port = source.borrow_mut();
        port.readers.retain(|reader| reader.strong_count() != 0);
        port.readers.push(Rc::downgrade(&reader));
        drop(port);
        Self {
            source,
            reader,
            claims_surface: Cell::new(false),
        }
    }

    /// Keep track of what is held without reading any input.
    pub(crate) fn follow_held(&self) {
        self.source.borrow_mut().drain();
    }

    /// The keys and controllers that were already down when this reader opened, and the MPE
    /// setup that they were played with.
    pub(crate) fn take_held(&self) -> Vec<MidiEvent> {
        // Input older than the reader can still be queued in the backend.
        self.follow_held();
        std::mem::take(&mut self.reader.borrow_mut().held).into_events()
    }

    pub(crate) fn surface_claimed(&self) -> bool {
        self.source.borrow().surface_claims != 0
    }

    pub(crate) fn set_surface_claim(&self, active: bool) {
        self.set_surface_claim_at(active, ndms_io::midi_host_time);
    }

    fn set_surface_claim_at(&self, active: bool, now: impl FnOnce() -> u64) {
        if self.claims_surface.replace(active) == active {
            return;
        }
        let mut source = self.source.borrow_mut();
        // The backend reports queue loss without a timestamp, so resolve pending input
        // under the current claim before its owner changes.
        if matches!((active, source.surface_claims), (true, 0) | (false, 1)) {
            source.drain();
        }
        if active {
            source.surface_claims += 1;
            if source.surface_claims == 1 {
                source.dispatch(Delivery::SurfaceClaimed(now()));
            }
        } else {
            source.surface_claims -= 1;
            if source.surface_claims == 0 {
                // A slow musical reader may poll native packets queued before the claim ended.
                source.released_at = Some(now());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn synthetic_for_test() -> Self {
        Self::subscribe(
            Rc::new(RefCell::new(Source {
                synthetic: Some(VecDeque::new()),
                ..Source::default()
            })),
            0,
            false,
        )
    }

    /// A port that `open` finds under this id.
    #[cfg(test)]
    pub(crate) fn synthetic_port_for_test(id: i32) -> Self {
        let port = Self::synthetic_for_test();
        SOURCES.with(|sources| sources.borrow_mut().insert(id, Rc::downgrade(&port.source)));
        port
    }

    #[cfg(test)]
    pub(crate) fn musical_peer_for_test(&self) -> Self {
        Self::subscribe(Rc::clone(&self.source), 0, true)
    }

    /// A reader opened now, as `open_musical` does for a port that is already in use.
    #[cfg(test)]
    pub(crate) fn late_musical_peer_for_test(&self) -> Self {
        Self::subscribe(Rc::clone(&self.source), ndms_io::midi_host_time(), true)
    }

    #[cfg(test)]
    pub(crate) fn claim_at_for_test(&self, host_time: u64) {
        self.set_surface_claim_at(true, || host_time);
    }

    #[cfg(test)]
    pub(crate) fn queue_packet_for_test(&self, packet: MidiEvent) {
        self.queue_poll_for_test(MidiInputPoll::Event(packet));
    }

    #[cfg(test)]
    pub(crate) fn queue_poll_for_test(&self, event: MidiInputPoll) {
        self.source
            .borrow_mut()
            .synthetic
            .as_mut()
            .unwrap()
            .push_back(event);
    }

    #[cfg(test)]
    pub(crate) fn disconnected_for_test() -> Self {
        Self::subscribe(Rc::new(RefCell::new(Source::default())), 0, false)
    }

    #[cfg(test)]
    pub(crate) fn queued_for_test(packets: impl IntoIterator<Item = MidiEvent>) -> Self {
        let input = Self::disconnected_for_test();
        for packet in packets {
            input
                .reader
                .borrow_mut()
                .receive(MidiInputPoll::Event(packet));
        }
        input
    }

    pub(crate) fn poll(&mut self) -> MidiInputPoll {
        match self.poll_musical() {
            Delivery::Midi(event) => event,
            _ => unreachable!("only musical readers receive surface state changes"),
        }
    }

    pub(crate) fn poll_musical(&mut self) -> Delivery {
        let queued = self.reader.borrow_mut().poll();
        if queued != Delivery::Midi(MidiInputPoll::Empty) {
            return queued;
        }
        let musical = self.reader.borrow().musical;
        let mut source = self.source.borrow_mut();
        for _ in 0..CAPACITY {
            if musical && source.disconnected_while_claimed == Some(true) {
                return Delivery::SurfaceDisconnected;
            }
            if source.poll_and_dispatch() == MidiInputPoll::Empty {
                break;
            }
            let queued = self.reader.borrow_mut().poll();
            if queued != Delivery::Midi(MidiInputPoll::Empty) {
                return queued;
            }
        }
        Delivery::Midi(MidiInputPoll::Empty)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.set_surface_claim(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1055_surface_claim_routes_before_musical_poll_and_expires_with_the_owner() {
        let mut surface = Subscription::synthetic_for_test();
        let mut performance = surface.musical_peer_for_test();
        let mut capture = surface.musical_peer_for_test();
        let keyboard = Subscription::synthetic_for_test();
        let mut keys = keyboard.musical_peer_for_test();
        let packet = |time, word| MidiEvent::new(time, &[word]).unwrap();
        let midi = |packet| Delivery::Midi(MidiInputPoll::Event(packet));
        let empty = Delivery::Midi(MidiInputPoll::Empty);

        let note = packet(9, 0x2090_3c70);
        surface.queue_packet_for_test(note);
        assert_eq!(performance.poll_musical(), midi(note));

        let pending_note = packet(10, 0x2090_3d70);
        surface.queue_packet_for_test(pending_note);
        surface.set_surface_claim_at(true, || 20);
        surface.set_surface_claim_at(true, || panic!("claim is already active"));
        let play = packet(21, 0x2090_5e7f);
        let hui_cc = packet(22, 0x20b0_0f03);
        surface.queue_packet_for_test(play);
        surface.queue_packet_for_test(hui_cc);
        keyboard.queue_packet_for_test(play);
        assert_eq!(performance.poll_musical(), midi(pending_note));
        assert_eq!(performance.poll_musical(), Delivery::SurfaceClaimed(20));
        assert_eq!(performance.poll_musical(), empty);
        assert_eq!(capture.poll_musical(), midi(note));
        assert_eq!(capture.poll_musical(), midi(pending_note));
        assert_eq!(capture.poll_musical(), Delivery::SurfaceClaimed(20));
        assert_eq!(capture.poll_musical(), empty);
        assert_eq!(keys.poll_musical(), midi(play));
        for delivered in [note, pending_note, play, hui_cc] {
            assert_eq!(surface.poll(), MidiInputPoll::Event(delivered));
        }

        let late_release = packet(28, 0x2090_5e00);
        let scheduled = packet(30, 0x2090_5f7f);
        surface.queue_packet_for_test(late_release);
        surface.queue_packet_for_test(scheduled);
        surface.set_surface_claim_at(false, || 29);
        let resumed = packet(31, 0x2090_5e7f);
        surface.queue_packet_for_test(resumed);
        assert_eq!(performance.poll_musical(), midi(resumed));
        assert_eq!(capture.poll_musical(), midi(resumed));
        assert_eq!(surface.poll(), MidiInputPoll::Event(late_release));
        assert_eq!(surface.poll(), MidiInputPoll::Event(scheduled));

        let replacement = Subscription::subscribe(Rc::clone(&surface.source), 0, false);
        replacement.set_surface_claim_at(true, || 40);
        surface.set_surface_claim_at(true, || panic!("source already claimed"));
        assert_eq!(performance.poll_musical(), Delivery::SurfaceClaimed(40));
        drop(replacement);
        surface.queue_packet_for_test(packet(41, 0x2090_5e7f));
        assert_eq!(performance.poll_musical(), empty);
        drop(surface);
        let reopened = packet(ndms_io::midi_host_time() + 1, 0x2090_5e7f);
        performance.queue_packet_for_test(reopened);
        assert_eq!(performance.poll_musical(), midi(reopened));
        assert_eq!(capture.poll_musical(), Delivery::SurfaceClaimed(40));
        assert_eq!(capture.poll_musical(), midi(reopened));
    }

    #[test]
    fn f0694_a_new_reader_learns_what_is_held_and_then_reads_only_new_input() {
        let port = Subscription::synthetic_for_test();
        let packet = |time, word| MidiEvent::new(time, &[word]).unwrap();
        let send = |events: &[MidiEvent]| {
            for &event in events {
                port.queue_packet_for_test(event);
            }
        };
        let held = [
            packet(3, 0x2091_3e64),
            packet(5, 0x2090_4050),
            packet(6, 0x20b0_407f),
            packet(7, 0x20e0_0060),
        ];
        send(&[
            packet(1, 0x2090_3c64),
            packet(2, 0x20b0_4000),
            held[0],
            packet(4, 0x2080_3c00),
            packet(5, 0x2090_4040),
            held[1],
            held[2],
            held[3],
            packet(8, 0x20b1_7900),
        ]);
        let mut take = Subscription::subscribe(Rc::clone(&port.source), 10, true);
        // A release that is still queued when the reader opens ends its key.
        send(&[packet(9, 0x2081_3e00), packet(10, 0x2090_4000)]);
        assert_eq!(take.take_held(), held[1..]);
        assert_eq!(
            take.poll_musical(),
            Delivery::Midi(MidiInputPoll::Event(packet(10, 0x2090_4000)))
        );
        assert_eq!(take.poll_musical(), Delivery::Midi(MidiInputPoll::Empty));

        port.set_surface_claim_at(true, || 20);
        send(&[packet(21, 0x2090_5e7f)]);
        let claimed = Subscription::subscribe(Rc::clone(&port.source), 30, true);
        assert!(claimed.take_held().is_empty());
    }

    #[test]
    fn f1055_claim_does_not_hide_preexisting_musical_loss() {
        for loss in [MidiInputPoll::Overrun, MidiInputPoll::Disconnected] {
            for observed in [false, true] {
                let mut surface = Subscription::synthetic_for_test();
                let mut musical = surface.musical_peer_for_test();
                surface.queue_poll_for_test(loss);
                if observed {
                    assert_eq!(surface.poll(), loss);
                }
                surface.set_surface_claim_at(true, || 20);
                assert_eq!(musical.poll_musical(), Delivery::Midi(loss));
                if !observed {
                    assert_eq!(surface.poll(), loss);
                }
            }
        }
    }

    #[test]
    fn f1055_release_preserves_claimed_loss_provenance() {
        for (loss, expected) in [
            (MidiInputPoll::Overrun, Delivery::Midi(MidiInputPoll::Empty)),
            (MidiInputPoll::Disconnected, Delivery::SurfaceDisconnected),
        ] {
            let mut surface = Subscription::synthetic_for_test();
            let mut performance = surface.musical_peer_for_test();
            let mut recording = surface.musical_peer_for_test();
            surface.set_surface_claim_at(true, || 20);
            surface.queue_poll_for_test(loss);
            surface.set_surface_claim_at(false, || 30);

            for musical in [&mut performance, &mut recording] {
                assert_eq!(musical.poll_musical(), Delivery::SurfaceClaimed(20));
                assert_eq!(musical.poll_musical(), expected);
            }
            assert_eq!(surface.poll(), loss);
            if loss == MidiInputPoll::Overrun {
                let resumed = MidiInputPoll::Event(MidiEvent::new(31, &[0x2090_3c70]).unwrap());
                surface.queue_poll_for_test(resumed);
                assert_eq!(performance.poll_musical(), Delivery::Midi(resumed));
                assert_eq!(recording.poll_musical(), Delivery::Midi(resumed));
                assert_eq!(surface.poll(), resumed);
            }
        }
    }

    #[test]
    fn midi_input_subscriptions_fan_out_and_clear_consumer_loss_independently() {
        let source = Rc::new(RefCell::new(Source::default()));
        let mut performance = Subscription::subscribe(Rc::clone(&source), 0, false);
        let mut recording = Subscription::subscribe(Rc::clone(&source), 10, false);
        let mut learn = Subscription::subscribe(Rc::clone(&source), 0, false);
        let press = MidiInputPoll::Event(MidiEvent::new(9, &[0x2091_3c70]).unwrap());
        let release = MidiInputPoll::Event(MidiEvent::new(11, &[0x2081_3c30]).unwrap());
        source.borrow_mut().dispatch(Delivery::Midi(press));
        source.borrow_mut().dispatch(Delivery::Midi(release));
        for reader in [&mut performance, &mut learn] {
            assert_eq!(reader.poll(), press);
            assert_eq!(reader.poll(), release);
            assert_eq!(
                reader.reader.borrow_mut().poll(),
                Delivery::Midi(MidiInputPoll::Empty)
            );
        }
        assert_eq!(recording.poll(), release);
        for _ in 0..=CAPACITY {
            source.borrow_mut().dispatch(Delivery::Midi(release));
            assert_eq!(performance.poll(), release);
        }
        assert_eq!(recording.poll(), MidiInputPoll::Overrun);
        assert_eq!(learn.poll(), MidiInputPoll::Overrun);
        source
            .borrow_mut()
            .dispatch(Delivery::Midi(MidiInputPoll::Disconnected));
        for reader in [&mut performance, &mut recording, &mut learn] {
            assert_eq!(reader.poll(), MidiInputPoll::Disconnected);
        }
    }
}
