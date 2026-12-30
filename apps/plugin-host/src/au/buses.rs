// SPDX-License-Identifier: AGPL-3.0-only

//! Which audio each input bus of an effect plays, as Nota configures them
//! (JuceHostBackend.cpp:181-210).

use ndms_plugins::{AudioBlock, BLOCK_FRAMES, SidechainInput};

use crate::backend::write_sidechain;

/// The bus that carries the track, and the one that carries the sidechain key.
const MAIN: u32 = 0;
const KEY: u32 = 1;

/// The input side of a unit before it is initialized.
pub(crate) trait InputBuses {
    fn count(&self) -> u32;
    fn channels(&self, bus: u32) -> Option<u32>;
    /// Asks the unit for this many channels. A unit that refuses keeps its previous layout.
    fn set_channels(&mut self, bus: u32, channels: u32) -> bool;
    /// Makes the unit pull this bus from the host.
    fn connect(&mut self, bus: u32) -> bool;
}

/// Connects every bus after the main one. The second takes the key in stereo, or in mono when
/// the unit refuses stereo. The host feeds silence to the rest.
pub(crate) fn connect_inputs(unit: &mut impl InputBuses) -> Option<SidechainInput> {
    let mut key = None;
    for bus in KEY..unit.count() {
        if bus == KEY {
            key = [(2, SidechainInput::Stereo), (1, SidechainInput::Mono)]
                .into_iter()
                .find_map(|(channels, input)| unit.set_channels(bus, channels).then_some(input));
        } else if let Some(channels) = unit.channels(bus) {
            // The same call also gives the bus the sample rate of the song.
            unit.set_channels(bus, channels);
        }
        if !unit.connect(bus) && bus == KEY {
            key = None;
        }
    }
    key
}

/// The planar audio that a unit pulls during one render.
#[repr(align(16))]
pub(crate) struct Feed {
    main: [[f32; BLOCK_FRAMES]; 2],
    key: [[f32; BLOCK_FRAMES]; 2],
    silence: [f32; BLOCK_FRAMES],
    key_channels: usize,
}

impl Feed {
    pub(crate) fn new(
        input: &AudioBlock,
        key: Option<&AudioBlock>,
        layout: Option<SidechainInput>,
    ) -> Self {
        let mut feed = Self {
            main: [[0.0; BLOCK_FRAMES]; 2],
            key: [[0.0; BLOCK_FRAMES]; 2],
            silence: [0.0; BLOCK_FRAMES],
            key_channels: match layout {
                Some(SidechainInput::Stereo) => 2,
                Some(SidechainInput::Mono) => 1,
                None => 0,
            },
        };
        write_sidechain(&mut feed.main, Some(input));
        write_sidechain(&mut feed.key[..feed.key_channels], key);
        feed
    }

    /// The samples for one channel of a bus. Returns `None` for a layout that the unit did not
    /// accept.
    pub(crate) fn channel(
        &mut self,
        bus: u32,
        channels: usize,
        channel: usize,
    ) -> Option<&mut [f32; BLOCK_FRAMES]> {
        match bus {
            MAIN if channels == 2 => self.main.get_mut(channel),
            MAIN => None,
            KEY if self.key_channels != 0 => (channels == self.key_channels)
                .then(|| self.key.get_mut(channel))
                .flatten(),
            _ => {
                // A unit may process in place, so clear what an earlier pull may have left.
                self.silence.fill(0.0);
                Some(&mut self.silence)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit that accepts only the listed channel counts on each bus.
    struct Fake {
        accepts: Vec<Vec<u32>>,
        channels: Vec<u32>,
        connected: Vec<u32>,
        unconnectable: Option<u32>,
        asked: Vec<(u32, u32)>,
    }

    impl Fake {
        fn new(accepts: &[&[u32]]) -> Self {
            Self {
                accepts: accepts.iter().map(|counts| counts.to_vec()).collect(),
                channels: vec![6; accepts.len()],
                connected: Vec::new(),
                unconnectable: None,
                asked: Vec::new(),
            }
        }
    }

    impl InputBuses for Fake {
        fn count(&self) -> u32 {
            self.accepts.len() as u32
        }
        fn channels(&self, bus: u32) -> Option<u32> {
            self.channels.get(bus as usize).copied()
        }
        fn set_channels(&mut self, bus: u32, channels: u32) -> bool {
            self.asked.push((bus, channels));
            let accepted = self.accepts[bus as usize].contains(&channels);
            if accepted {
                self.channels[bus as usize] = channels;
            }
            accepted
        }
        fn connect(&mut self, bus: u32) -> bool {
            let connected = self.unconnectable != Some(bus);
            if connected {
                self.connected.push(bus);
            }
            connected
        }
    }

    #[test]
    fn f0033_the_second_input_bus_takes_the_key_in_stereo_then_in_mono() {
        for (accepts, expected, asked) in [
            (&[&[2][..]][..], None, &[][..]),
            (&[], None, &[]),
            (&[&[2], &[1, 2]], Some(SidechainInput::Stereo), &[(1, 2)]),
            (&[&[2], &[1]], Some(SidechainInput::Mono), &[(1, 2), (1, 1)]),
            (&[&[2], &[6]], None, &[(1, 2), (1, 1)]),
        ] {
            let mut unit = Fake::new(accepts);
            assert_eq!(connect_inputs(&mut unit), expected, "{accepts:?}");
            assert_eq!(unit.asked, asked, "{accepts:?}");
            let buses: Vec<_> = (1..unit.count()).collect();
            assert_eq!(unit.connected, buses, "the host feeds every extra bus");
        }
    }

    #[test]
    fn f0033_more_input_buses_keep_their_layout_and_play_silence() {
        let mut unit = Fake::new(&[&[2], &[2], &[6], &[1]]);
        assert_eq!(connect_inputs(&mut unit), Some(SidechainInput::Stereo));
        assert_eq!(unit.asked, [(1, 2), (2, 6), (3, 6)]);
        assert_eq!(unit.channels, [6, 2, 6, 6]);
        assert_eq!(unit.connected, [1, 2, 3]);

        let mut unit = Fake::new(&[&[2], &[2]]);
        unit.unconnectable = Some(1);
        assert_eq!(connect_inputs(&mut unit), None);
    }

    #[test]
    fn f0033_the_key_reaches_only_the_second_bus() {
        let track: AudioBlock = std::array::from_fn(|frame| [frame as f32, -(frame as f32)]);
        let key: AudioBlock = std::array::from_fn(|frame| [1.0 + frame as f32, 3.0]);
        let left = |block: &AudioBlock| block.map(|[left, _]| left);
        let right = |block: &AudioBlock| block.map(|[_, right]| right);

        let mut feed = Feed::new(&track, Some(&key), Some(SidechainInput::Stereo));
        assert_eq!(feed.channel(0, 2, 0), Some(&mut left(&track)));
        assert_eq!(feed.channel(0, 2, 1), Some(&mut right(&track)));
        assert_eq!(feed.channel(1, 2, 0), Some(&mut left(&key)));
        assert_eq!(feed.channel(1, 2, 1), Some(&mut right(&key)));
        assert_eq!(feed.channel(1, 1, 0), None);
        assert_eq!(feed.channel(0, 1, 0), None);
        feed.channel(2, 6, 5).unwrap().fill(1.0);
        assert_eq!(feed.channel(3, 1, 0), Some(&mut [0.0; BLOCK_FRAMES]));

        let mut feed = Feed::new(&track, Some(&key), Some(SidechainInput::Mono));
        let mixed = key.map(|[left, right]| 0.5 * left + 0.5 * right);
        assert_eq!(feed.channel(1, 1, 0), Some(&mut { mixed }));
        assert_eq!(feed.channel(1, 2, 0), None);

        let mut feed = Feed::new(&track, None, Some(SidechainInput::Stereo));
        assert_eq!(feed.channel(1, 2, 1), Some(&mut [0.0; BLOCK_FRAMES]));
        let mut feed = Feed::new(&track, Some(&key), None);
        assert_eq!(feed.channel(1, 2, 0), Some(&mut [0.0; BLOCK_FRAMES]));
    }
}
