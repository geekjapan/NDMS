// SPDX-License-Identifier: AGPL-3.0-only

use std::io::Read;

use super::Decoder;

/// `bzip2 -9` of nothing, of a line and of three million letters.
const EMPTY: &[u8] = b"BZh9\x17rE8P\x90\x00\x00\x00\x00";
const HELLO: &[u8] = b"BZh91AY&SYw\x033\x8a\x00\x00\x02W\x00\x00\x10@\x04\x04C\x08\x00\x02\x04\xa0\x00\x22\x00\xd3M\x08\x06\x9ah\xdaF\xc0'\x93x\xbb\x92)\xc2\x84\x83\xb8\x19\x9cP";
const RUN: &[u8] = b"BZh91AY&SY\xa4)\xd0j\x00\x16\xfa\x01\x08\xa0\x00@\x00\x00\x08 \x000\xcc\x09\xaai\xa9\x02-\xa9 E\xe2\xeeH\xa7\x0a\x12\x14\x85:\x0d@";
/// `bzip2 -1` of `words()`, which is two blocks.
const WORDS: &[u8] = include_bytes!("words.bz2");

fn words() -> Vec<u8> {
    let mut seed = 1_u32;
    let mut out = Vec::new();
    while out.len() < 150_000 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        let word = seed >> 16;
        out.extend(format!("w{}", word % 97).bytes());
        if word.is_multiple_of(5) {
            out.extend(std::iter::repeat_n(b'-', (word % 23) as usize));
        }
        out.push(if word.is_multiple_of(7) { b'\n' } else { b' ' });
    }
    out.truncate(150_000);
    out
}

fn read(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    Decoder::new(data).read_to_end(&mut out)?;
    Ok(out)
}

#[test]
fn f1687_bzip2_files_of_the_reference_tool_read_back() {
    assert_eq!(read(EMPTY).unwrap(), b"");
    assert_eq!(read(HELLO).unwrap(), b"Hello, NDMS\n");
    assert_eq!(read(RUN).unwrap(), vec![b'a'; 3_000_000]);
    assert!(read(WORDS).unwrap() == words());
    let joined = [HELLO, WORDS, EMPTY, HELLO].concat();
    let expected = [b"Hello, NDMS\n", &words()[..], b"Hello, NDMS\n"].concat();
    assert!(read(&joined).unwrap() == expected);

    let mut slow = Decoder::new(std::io::BufReader::with_capacity(1, WORDS));
    let mut out = Vec::<u8>::new();
    let mut part = [0; 7];
    loop {
        let count = slow.read(&mut part).unwrap();
        if count == 0 {
            break;
        }
        out.extend(&part[..count]);
    }
    assert!(out == words());
}

#[test]
fn f1687_damaged_bzip2_data_is_refused() {
    for end in 1..HELLO.len() {
        assert!(read(&HELLO[..end]).is_err(), "cut at {end}");
    }
    for at in 0..HELLO.len() * 8 {
        let mut data = HELLO.to_vec();
        data[at / 8] ^= 0x80 >> (at % 8);
        // Some bits do not matter, such as those of a code table that no symbol uses.
        if let Ok(out) = read(&data) {
            assert_eq!(out, b"Hello, NDMS\n", "bit {at}");
        }
    }
    for at in (0..WORDS.len()).step_by(WORDS.len() / 60) {
        let mut data = WORDS.to_vec();
        data[at] ^= 0x55;
        assert!(read(&data).is_err(), "byte {at}");
    }
    let mut garbage = EMPTY.to_vec();
    garbage.extend(b"more");
    assert!(read(&garbage).is_err());
}
