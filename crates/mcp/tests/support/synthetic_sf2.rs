// SPDX-License-Identifier: AGPL-3.0-only

pub fn synthetic_sf2() -> Vec<u8> {
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = tag.to_vec();
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        if !data.len().is_multiple_of(2) {
            bytes.push(0);
        }
        bytes
    }
    fn list(tag: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
        chunk(b"LIST", &[tag.as_slice(), &chunks.concat()].concat())
    }
    fn named(name: &str, tail: &[u8]) -> Vec<u8> {
        let mut bytes = name.as_bytes().to_vec();
        bytes.resize(20, 0);
        bytes.extend(tail);
        bytes
    }
    fn words(entries: &[u16]) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }
    let frames = 4_800_u32;
    let pcm: Vec<_> = (0..frames)
        .flat_map(|i| (((i % 96) as i16 - 48) * 128).to_le_bytes())
        .collect();
    let phdr = [
        named("Synthetic", &[&words(&[5, 0, 0]), &[0; 12][..]].concat()),
        named("EOP", &[&words(&[0, 0, 1]), &[0; 12][..]].concat()),
    ]
    .concat();
    let mut sample = Vec::new();
    for value in [0, frames, 0, frames, 48_000] {
        sample.extend(value.to_le_bytes());
    }
    sample.extend([60, 0]);
    sample.extend(words(&[0, 1]));
    let shdr = [named("Tone", &sample), named("EOS", &[0; 26])].concat();
    let hydra = [
        chunk(b"phdr", &phdr),
        chunk(b"pbag", &words(&[0, 0, 1, 0])),
        chunk(b"pmod", &[0; 10]),
        chunk(b"pgen", &words(&[41, 0, 0, 0])),
        chunk(
            b"inst",
            &[
                named("Instrument", &words(&[0])),
                named("EOI", &words(&[1])),
            ]
            .concat(),
        ),
        chunk(b"ibag", &words(&[0, 0, 1, 0])),
        chunk(b"imod", &[0; 10]),
        chunk(b"igen", &words(&[53, 0, 0, 0])),
        chunk(b"shdr", &shdr),
    ];
    let form = [
        b"sfbk".to_vec(),
        list(b"INFO", &[chunk(b"ifil", &[2, 0, 4, 0])]),
        list(b"sdta", &[chunk(b"smpl", &pcm)]),
        list(b"pdta", &hydra),
    ]
    .concat();
    chunk(b"RIFF", &form)
}
