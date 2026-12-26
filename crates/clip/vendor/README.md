# Signalsmith Stretch

The five pitch-preserving warp modes use Signalsmith Stretch 1.3.2. Nota
`ea4778c2d0b1048340542d955fdaec28642636e7` used the same upstream revisions.

- `signalsmith-stretch/` contains the unmodified upstream root
  `signalsmith-stretch.h` and `LICENSE.txt`. [Stretch revision `57b93f4e9206a089a45387eaa39bdc9f310d3308`](https://github.com/Signalsmith-Audio/signalsmith-stretch/tree/57b93f4e9206a089a45387eaa39bdc9f310d3308)
- `signalsmith-linear/` contains the unmodified upstream root `stft.h`, `fft.h`
  and `LICENSE.txt`. [Linear revision `7f53cdd1ccd52b409dacf2af24e7ff838c5580cd`](https://github.com/Signalsmith-Audio/linear/tree/7f53cdd1ccd52b409dacf2af24e7ff838c5580cd)

Both upstream license files are MIT. The NDMS bridge is AGPL-3.0-only and
compiles the vendored headers into a static library with the target C++20
compiler. The build uses local source files. Clip warp uses a cache builder that destroys its DSP handle before playback.
The sampler uses the same static bridge with four DSP handles configured on the
control thread and reused throughout playback. Its feed and window geometry
follow Nota's `SamplerStretch.cpp` at the pinned commit.
