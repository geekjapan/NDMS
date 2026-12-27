---
name: uk-garage
description: How to write UK garage and 2-step in Nota with built-in devices - 130-136 BPM shuffled 2-step drums, skippy hats, chopped and pitched vocals, organ and 7th chord stabs, and warm sub basses.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [uk-garage, 2-step, speed-garage, electronic, dance]
targets:
  genre: uk-garage
---

# UK Garage

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 130–136 BPM; 132 or 134 typical. Meter 4/4.
- **Swing:** heavy, 60–66 % on 1/16; it defines the genre.
- **Humanise:** velocity on hats and percussion (±12).
- **Feel:** skippy and bouncy, with gaps in the kick pattern; sexy rather than aggressive.

## Form

| Section | Bars | What happens |
|---|---|---|
| Intro | 16 | Drums and a vocal chop, for mixing |
| Verse | 16 | Bass, chords, vocal verse or chops |
| Chorus / hook | 16 | The vocal hook, full groove |
| Breakdown | 8 | Drums out; chords, vocal |
| Verse / hook | 16–32 | Variation and hook |
| Outro | 16 | Drums for mixing out |

Radio edits are 3–4 minutes with verse–chorus structure.

## Mix and loudness targets

- **Low end:** sub and kick mono below 120 Hz (`nota-utility.Mono Below`), sidechained.
- **Vocals:** upfront, bright, with de-essing (`nota-dynamic-eq` around 6–8 kHz).
- **Hats:** crisp but not harsh; panned slightly.
- **Master:** `nota-ceiling` at −1 dBTP.
- **Loudness:** −8 to −7 LUFS integrated for clubs, −10 to −9 for streaming. Check with
  `nota-level`.
