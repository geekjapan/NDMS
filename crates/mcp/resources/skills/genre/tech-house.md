---
name: tech-house
description: How to write tech house in Nota with built-in devices - 124-128 BPM rolling four-on-the-floor, tight percussion grooves, a punchy rolling bassline, sparse stabs and vocal chops.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [house, tech-house, techno, electronic, dance, club]
targets:
  genre: tech-house
---

# Tech House

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 124–128 BPM; 126 is typical. Meter 4/4.
- **Swing:** 52–56 % on 1/16 percussion; the kick and bass grid stay straight or very lightly swung.
- **Humanise:** small velocity changes on hats and percussion (±6–10).
- **Feel:** tight, bouncy and hypnotic; the groove has to work with drums and bass alone.

## Form

| Section | Bars | What happens |
|---|---|---|
| Intro | 32 | Kick, hats, percussion; bass teased after 16 bars |
| Groove A | 32 | Full bassline, percussion layers, a vocal snippet |
| Breakdown | 16 | Kick out; a stab, a filtered loop, a vocal hook |
| Build | 8 | Snare or percussion roll, filter rising |
| Groove B (drop) | 32 | The full groove with the hook or a new percussion layer |
| Outro | 32 | Strip back for mixing out |

Something changes every 8 bars: a percussion layer, a bass variation, a filter or effect move.

## Mix and loudness targets

- **Kick and bass:** the kick owns 50–60 Hz and the click; the bass sits 60–120 Hz and
  around the kick in time. Sidechain or `nota-dynamic-eq` keyed from the kick on the bass.
- **Percussion:** panned wide (±30–70 %), high-passed at 300–500 Hz.
- **Master:** `nota-ceiling` at −1 dBTP after a light bus compressor.
- **Loudness:** −7 to −6 LUFS integrated for clubs, −9 to −8 for streaming; true peak ≤ −1 dBTP.
  Check with `nota-level`.
