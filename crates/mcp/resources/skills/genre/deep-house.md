---
name: deep-house
description: How to write deep house in Nota with built-in devices - 120-124 BPM four-on-the-floor, swung hats, minor 7th and 9th chord stabs, warm Rhodes, a round sub bass and a long DJ-friendly form.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [house, deep-house, electronic, dance, four-on-the-floor]
targets:
  genre: deep-house
---

# Deep House

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 120–124 BPM; 122 is a safe middle. Meter 4/4.
- **Swing:** 54–58 % on 1/16 notes (hats, shakers, percussion). The kick and clap stay straight.
- **Humanise:** small velocity variation on hats and percussion (±8–12), none on the kick.
  Timing variation of 2–5 ms on percussion only.
- **Feel:** relaxed and rolling, never aggressive. Dynamics come from filters and layering,
  not from loud transitions.

## Form

House tracks are built from 8- and 16-bar blocks so DJs can mix them. A typical 6–7 minute
club track at 122 BPM:

| Section | Bars | What happens |
|---|---|---|
| Intro | 16–32 | Kick and hats only, for mixing in; add percussion after 8 bars |
| Groove A | 16 | Bass enters; clap on 2 and 4 |
| Chords in | 16 | Chord stabs or pad, filtered at first |
| Breakdown | 8–16 | Kick out; chords, pad, vocal or a lead line in front |
| Groove B (main) | 32 | Everything; the fullest part |
| Variation | 16 | Drop a layer, change the hat pattern or the bass rhythm |
| Outro | 16–32 | Strip back to kick and hats for mixing out |

Change something every 8 bars (a percussion layer, a filter position, a fill on bar 8), and
something bigger every 16 or 32.

## Mix and loudness targets

- **Kick and bass:** the kick owns 50–60 Hz, the bass sits around it (sidechain or
  EQ carving). Both mono below 120 Hz; use `nota-utility` with `nota-utility.Mono Below` on
  the bass bus.
- **Clarity:** high-pass everything except kick and bass at 100–150 Hz. Pads and chords get a
  gentle dip at 250–400 Hz with `nota-eq-8` (`nota-eq-8.band[3].gainDb` −2…−3).
- **Width:** drums and bass centred; chords, pads and percussion wide.
- **Master:** a gentle bus compressor (`nota-compressor.Ratio` 2:1, slow attack, 1–2 dB of
  reduction), then a limiter (`nota-ceiling`, `nota-ceiling.Ceiling` −1 dBTP).
- **Loudness:** club masters around −8 to −7 LUFS integrated; streaming masters −10 to −9
  LUFS with true peak ≤ −1 dBTP. Check with `nota-level` on the master (`nota-level.mode`
  Manual, read `nota-level.outputLufs` and `nota-level.truePeakDbtp`) or `nota-lens`.
- **Dynamics:** keep the crest factor healthy (short-term LUFS within about 3 LU between
  sections); deep house should breathe.
