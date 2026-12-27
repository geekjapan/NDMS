---
name: house
description: How to write classic and modern house in Nota with built-in devices - 120-128 BPM four-on-the-floor, off-beat hats, piano and organ stabs, a bouncing bass and DJ-friendly 8-bar blocks.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [house, electronic, dance, four-on-the-floor, club]
targets:
  genre: house
---

# House

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 120–128 BPM; classic Chicago 120–124, modern club house 124–128. Meter 4/4.
- **Swing:** 52–56 % on 1/16 hats and percussion; the kick and clap stay straight.
- **Humanise:** velocity variation ±10 on hats, shakers and piano; none on the kick.
- **Feel:** upbeat and driving, made for dancing. The off-beat open hat is the pulse.

## Form

Built in 8-bar blocks for DJ mixing; 5–7 minutes for a club mix, 3–4 for a radio edit.

| Section | Bars | What happens |
|---|---|---|
| Intro | 16–32 | Kick, hats, percussion; bass after 8–16 bars |
| Verse / groove | 16 | Bass, chords, a vocal or a riff |
| Build | 8 | Filter opens, snare roll or clap build, a riser |
| Drop / chorus | 16–32 | The hook — piano stabs, vocal chorus, full groove |
| Breakdown | 8–16 | Kick out; chords and vocal, a filter sweep |
| Drop 2 | 16–32 | The hook again with an extra layer |
| Outro | 16–32 | Back to drums for mixing out |

## Mix and loudness targets

- **Low end:** kick and bass mono below 120 Hz (`nota-utility` with `nota-utility.Mono Below`);
  sidechain the bass to the kick.
- **Mids:** carve 300–500 Hz on stabs and pads with `nota-eq-8` so the vocal sits.
- **Highs:** the open hat and the vocal air live at 8–12 kHz; keep the rest a little darker.
- **Master:** bus compression 2:1 for 1–2 dB, then `nota-ceiling` with `nota-ceiling.Ceiling`
  −1 dBTP.
- **Loudness:** club masters −8 to −6 LUFS integrated; streaming −10 to −8 LUFS, true peak
  ≤ −1 dBTP. Check with `nota-level` (`nota-level.outputLufs`, `nota-level.truePeakDbtp`).
