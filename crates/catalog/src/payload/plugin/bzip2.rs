// SPDX-License-Identifier: AGPL-3.0-only
//! Reads bzip2 data. The registry allows `.tar.bz2` releases.

use std::io::{self, BufRead, Read};

const BLOCK: u64 = 0x3141_5926_5359;
const END: u64 = 0x1772_4538_5090;
const MAX_CODE: usize = 20;
const GROUP: usize = 50;
/// A block of 900,000 symbols needs no more. Some writers declare extra ones.
const MAX_SELECTORS: usize = 18_002;

const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut value = (byte as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            value = (value << 1) ^ if value >> 31 == 1 { 0x04c1_1db7 } else { 0 };
            bit += 1;
        }
        table[byte] = value;
        byte += 1;
    }
    table
};

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The bzip2 data is damaged")
}

struct Bits<R> {
    data: R,
    held: u64,
    count: u32,
}

impl<R: BufRead> Bits<R> {
    fn more(&mut self) -> io::Result<bool> {
        let Some(&byte) = self.data.fill_buf()?.first() else {
            return Ok(false);
        };
        self.data.consume(1);
        self.held = (self.held << 8) | u64::from(byte);
        self.count += 8;
        Ok(true)
    }

    /// The next bits, at most 48 of them, without taking them.
    fn peek(&mut self, bits: u32) -> io::Result<u64> {
        while self.count < bits {
            if !self.more()? {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok((self.held >> (self.count - bits)) & ((1 << bits) - 1))
    }

    fn take(&mut self, bits: u32) -> io::Result<u64> {
        let value = self.peek(bits)?;
        self.count -= bits;
        Ok(value)
    }

    fn flag(&mut self) -> io::Result<bool> {
        Ok(self.take(1)? == 1)
    }
}

/// A canonical Huffman code: shorter codes come first, then lower symbols.
struct Code {
    first: [u32; MAX_CODE + 1],
    count: [u32; MAX_CODE + 1],
    symbols: Vec<u16>,
}

impl Code {
    fn read<R: BufRead>(bits: &mut Bits<R>, symbols: usize) -> io::Result<Self> {
        let mut length = bits.take(5)? as usize;
        let mut lengths = Vec::with_capacity(symbols);
        for _ in 0..symbols {
            loop {
                if !(1..=MAX_CODE).contains(&length) {
                    return Err(damaged());
                }
                if !bits.flag()? {
                    break;
                }
                length = if bits.flag()? { length - 1 } else { length + 1 };
            }
            lengths.push(length);
        }
        let mut code = Self {
            first: [0; MAX_CODE + 1],
            count: [0; MAX_CODE + 1],
            symbols: Vec::with_capacity(symbols),
        };
        for length in 1..=MAX_CODE {
            code.first[length] = (code.first[length - 1] + code.count[length - 1]) << 1;
            let of_length = (0..symbols).filter(|&symbol| lengths[symbol] == length);
            code.symbols.extend(of_length.map(|symbol| symbol as u16));
            code.count[length] =
                code.symbols.len() as u32 - code.count[..length].iter().sum::<u32>();
        }
        Ok(code)
    }

    fn next<R: BufRead>(&self, bits: &mut Bits<R>) -> io::Result<usize> {
        // At least the 80 bits that end the data follow the last code.
        let ahead = bits.peek(MAX_CODE as u32)? as u32;
        let mut before = 0;
        for length in 1..=MAX_CODE {
            let value = ahead >> (MAX_CODE - length);
            if let Some(index) = value.checked_sub(self.first[length])
                && index < self.count[length]
            {
                bits.take(length as u32)?;
                return Ok(self.symbols[(before + index) as usize].into());
            }
            before += self.count[length];
        }
        Err(damaged())
    }
}

/// One block after the sorting step was undone. Its bytes are still run-length coded.
#[derive(Default)]
struct Block {
    /// The next position in the upper 24 bits and a byte in the lower 8.
    chain: Vec<u32>,
    at: u32,
    left: usize,
    last: u8,
    equal: u8,
    repeat: u8,
    crc: u32,
    expected: u32,
}

impl Block {
    fn read<R: BufRead>(bits: &mut Bits<R>, size: usize, mut chain: Vec<u32>) -> io::Result<Self> {
        let expected = bits.take(32)? as u32;
        // Writers stopped scrambling blocks in 1999.
        if bits.flag()? {
            return Err(damaged());
        }
        let start = bits.take(24)? as usize;
        let ranges = bits.take(16)?;
        let mut recent = Vec::with_capacity(256);
        for range in (0..16_u8).filter(|range| ranges >> (15 - range) & 1 == 1) {
            let used = bits.take(16)?;
            let used = (0..16_u8).filter(|byte| used >> (15 - byte) & 1 == 1);
            recent.extend(used.map(|byte| range << 4 | byte));
        }
        let end = recent.len() + 1;
        let codes = bits.take(3)? as usize;
        let selectors = bits.take(15)? as usize;
        if recent.is_empty() || !(2..=6).contains(&codes) || selectors == 0 {
            return Err(damaged());
        }
        let mut order: Vec<usize> = (0..codes).collect();
        let mut chosen = Vec::with_capacity(selectors.min(MAX_SELECTORS));
        for index in 0..selectors {
            let mut place = 0;
            while bits.flag()? {
                place += 1;
                if place == codes {
                    return Err(damaged());
                }
            }
            order[..=place].rotate_right(1);
            if index < MAX_SELECTORS {
                chosen.push(order[0]);
            }
        }
        let codes = (0..codes)
            .map(|_| Code::read(bits, end + 1))
            .collect::<io::Result<Vec<_>>>()?;

        chain.clear();
        let (mut run, mut weight) = (0, 1);
        'block: for code in chosen {
            for _ in 0..GROUP {
                let symbol = codes[code].next(bits)?;
                if symbol < 2 {
                    run += weight << symbol;
                    weight <<= 1;
                    if run > size {
                        return Err(damaged());
                    }
                    continue;
                }
                if chain.len() + run + usize::from(symbol != end) > size {
                    return Err(damaged());
                }
                chain.resize(chain.len() + run, recent[0].into());
                (run, weight) = (0, 1);
                if symbol == end {
                    break 'block;
                }
                recent[..symbol].rotate_right(1);
                chain.push(recent[0].into());
            }
        }
        // Running out of selectors leaves the end symbol unread and the next magic number wrong.
        if start >= chain.len() {
            return Err(damaged());
        }
        let mut places = [0; 256];
        for &byte in &chain {
            places[byte as usize] += 1;
        }
        let mut sum = 0;
        for place in &mut places {
            sum += std::mem::replace(place, sum);
        }
        for index in 0..chain.len() {
            let place = &mut places[(chain[index] & 0xff) as usize];
            chain[*place] |= (index as u32) << 8;
            *place += 1;
        }
        Ok(Self {
            at: chain[start] >> 8,
            left: chain.len(),
            chain,
            crc: !0,
            expected,
            ..Self::default()
        })
    }

    fn next(&mut self) -> Option<u8> {
        if self.repeat > 0 {
            self.repeat -= 1;
            return Some(self.last);
        }
        let byte = self.step()?;
        if self.equal > 0 && byte == self.last {
            self.equal += 1;
        } else {
            (self.last, self.equal) = (byte, 1);
        }
        // Four equal bytes are followed by the number of further ones.
        if self.equal == 4 {
            self.repeat = self.step().unwrap_or(0);
            self.equal = 0;
        }
        Some(byte)
    }

    fn step(&mut self) -> Option<u8> {
        self.left = self.left.checked_sub(1)?;
        let entry = self.chain[self.at as usize];
        self.at = entry >> 8;
        Some(entry as u8)
    }
}

pub(super) struct Decoder<R> {
    bits: Bits<R>,
    /// The largest block of the open stream, or `None` between streams.
    size: Option<usize>,
    block: Option<Block>,
    chain: Vec<u32>,
    crc: u32,
}

impl<R: BufRead> Decoder<R> {
    pub fn new(data: R) -> Self {
        Self {
            bits: Bits {
                data,
                held: 0,
                count: 0,
            },
            size: None,
            block: None,
            chain: Vec::new(),
            crc: 0,
        }
    }

    /// Opens the next block and returns whether there is one.
    fn advance(&mut self) -> io::Result<bool> {
        if let Some(block) = self.block.take() {
            if !block.crc != block.expected {
                return Err(damaged());
            }
            self.crc = self.crc.rotate_left(1) ^ block.expected;
            self.chain = block.chain;
        }
        loop {
            let Some(size) = self.size else {
                self.bits.count -= self.bits.count % 8;
                if self.bits.count == 0 && !self.bits.more()? {
                    return Ok(false);
                }
                let level = self.bits.take(32)?.wrapping_sub(0x425a_6830);
                if !(1..=9).contains(&level) {
                    return Err(damaged());
                }
                (self.size, self.crc) = (Some(level as usize * 100_000), 0);
                continue;
            };
            match self.bits.take(48)? {
                BLOCK => {
                    let chain = std::mem::take(&mut self.chain);
                    self.block = Some(Block::read(&mut self.bits, size, chain)?);
                    return Ok(true);
                }
                END if self.bits.take(32)? as u32 == self.crc => self.size = None,
                _ => return Err(damaged()),
            }
        }
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(block) = &mut self.block {
                let mut count = 0;
                while count < out.len()
                    && let Some(byte) = block.next()
                {
                    out[count] = byte;
                    block.crc = (block.crc << 8) ^ CRC[((block.crc >> 24) as u8 ^ byte) as usize];
                    count += 1;
                }
                if count > 0 {
                    return Ok(count);
                }
            }
            if !self.advance()? {
                return Ok(0);
            }
        }
    }
}

#[cfg(test)]
mod tests;
