// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

use ndms_io::{IoError, MidiEvent, MidiInput, MidiInputPoll};

const CAPACITY: usize = 4096;

thread_local! {
    // Desktop's playback, recording and Learn all poll on the UI thread.
    static SOURCES: RefCell<BTreeMap<i32, Weak<RefCell<Source>>>> = RefCell::default();
}

struct Source {
    native: Option<MidiInput>,
    readers: Vec<Weak<RefCell<Reader>>>,
}

impl Source {
    fn dispatch(&mut self, event: MidiInputPoll) {
        self.readers.retain(|reader| {
            let Some(reader) = reader.upgrade() else {
                return false;
            };
            reader.borrow_mut().receive(event);
            true
        });
    }
}

#[derive(Default)]
struct Reader {
    since: u64,
    events: VecDeque<MidiEvent>,
    loss: Option<MidiInputPoll>,
}

impl Reader {
    fn receive(&mut self, event: MidiInputPoll) {
        match event {
            MidiInputPoll::Event(packet)
                if self.loss.is_none() && packet.host_time >= self.since =>
            {
                if self.events.len() < CAPACITY {
                    self.events.push_back(packet);
                } else {
                    self.events.clear();
                    self.loss = Some(MidiInputPoll::Overrun);
                }
            }
            MidiInputPoll::Overrun | MidiInputPoll::Disconnected => {
                self.events.clear();
                self.loss = Some(event);
            }
            _ => {}
        }
    }

    fn poll(&mut self) -> MidiInputPoll {
        self.loss
            .take()
            .or_else(|| self.events.pop_front().map(MidiInputPoll::Event))
            .unwrap_or(MidiInputPoll::Empty)
    }
}

pub(crate) struct Subscription {
    source: Rc<RefCell<Source>>,
    reader: Rc<RefCell<Reader>>,
}

impl Subscription {
    pub(crate) fn open(id: i32) -> Result<Self, IoError> {
        let since = ndms_io::midi_host_time();
        SOURCES.with(|sources| {
            let mut sources = sources.borrow_mut();
            sources.retain(|_, source| source.strong_count() != 0);
            let source = sources
                .get(&id)
                .and_then(Weak::upgrade)
                .filter(|source| source.borrow().native.is_some());
            let source = match source {
                Some(source) => source,
                None => {
                    let source = Rc::new(RefCell::new(Source {
                        native: Some(MidiInput::open(id)?),
                        readers: Vec::new(),
                    }));
                    sources.insert(id, Rc::downgrade(&source));
                    source
                }
            };
            Ok(Self::subscribe(source, since))
        })
    }

    fn subscribe(source: Rc<RefCell<Source>>, since: u64) -> Self {
        let reader = Rc::new(RefCell::new(Reader {
            since,
            ..Reader::default()
        }));
        let mut port = source.borrow_mut();
        port.readers.retain(|reader| reader.strong_count() != 0);
        port.readers.push(Rc::downgrade(&reader));
        drop(port);
        Self { source, reader }
    }

    #[cfg(test)]
    pub(crate) fn disconnected_for_test() -> Self {
        Self::subscribe(
            Rc::new(RefCell::new(Source {
                native: None,
                readers: Vec::new(),
            })),
            0,
        )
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
        let queued = self.reader.borrow_mut().poll();
        if queued != MidiInputPoll::Empty {
            return queued;
        }
        let mut source = self.source.borrow_mut();
        for _ in 0..CAPACITY {
            let event = source
                .native
                .as_mut()
                .map_or(MidiInputPoll::Disconnected, MidiInput::poll);
            if event == MidiInputPoll::Empty {
                break;
            }
            if event == MidiInputPoll::Disconnected {
                source.native = None;
            }
            source.dispatch(event);
            let queued = self.reader.borrow_mut().poll();
            if queued != MidiInputPoll::Empty {
                return queued;
            }
        }
        MidiInputPoll::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_input_subscriptions_fan_out_and_clear_consumer_loss_independently() {
        let source = Rc::new(RefCell::new(Source {
            native: None,
            readers: Vec::new(),
        }));
        let mut performance = Subscription::subscribe(Rc::clone(&source), 0);
        let mut recording = Subscription::subscribe(Rc::clone(&source), 10);
        let mut learn = Subscription::subscribe(Rc::clone(&source), 0);
        let press = MidiInputPoll::Event(MidiEvent::new(9, &[0x2091_3c70]).unwrap());
        let release = MidiInputPoll::Event(MidiEvent::new(11, &[0x2081_3c30]).unwrap());
        source.borrow_mut().dispatch(press);
        source.borrow_mut().dispatch(release);
        for reader in [&mut performance, &mut learn] {
            assert_eq!(reader.poll(), press);
            assert_eq!(reader.poll(), release);
            assert_eq!(reader.reader.borrow_mut().poll(), MidiInputPoll::Empty);
        }
        assert_eq!(recording.poll(), release);
        for _ in 0..=CAPACITY {
            source.borrow_mut().dispatch(release);
            assert_eq!(performance.poll(), release);
        }
        assert_eq!(recording.poll(), MidiInputPoll::Overrun);
        assert_eq!(learn.poll(), MidiInputPoll::Overrun);
        source.borrow_mut().dispatch(MidiInputPoll::Disconnected);
        for reader in [&mut performance, &mut recording, &mut learn] {
            assert_eq!(reader.poll(), MidiInputPoll::Disconnected);
        }
    }
}
