// SPDX-License-Identifier: AGPL-3.0-only

use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;

const FRAMES: usize = 8192;
const BLOCK: usize = 128;
const RATE: u32 = 48000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [bundle, pcm] = args.as_slice() else {
        return Err("expected BUNDLE PCM".into());
    };
    let document = ProjectDocument::open(Path::new(bundle))?;
    let mut renderer = Renderer::prepare(&document, RATE)?;
    let mut frames = vec![[0.0_f32; 2]; FRAMES];
    for block in frames.chunks_mut(BLOCK) {
        renderer.process(block);
    }
    renderer.seek(0);
    let started = Instant::now();
    for block in frames.chunks_mut(BLOCK) {
        renderer.process(block);
    }
    let elapsed = started.elapsed();
    assert_eq!(renderer.position(), FRAMES as u64);
    let mut output = BufWriter::new(File::create(pcm)?);
    for sample in frames.into_iter().flatten() {
        output.write_all(&sample.to_le_bytes())?;
    }
    output.flush()?;
    println!("{}", elapsed.as_nanos());
    Ok(())
}
