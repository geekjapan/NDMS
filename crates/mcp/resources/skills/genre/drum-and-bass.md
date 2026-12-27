---
name: drum-and-bass
description: How to write drum and bass in Nota with built-in devices - 170-176 BPM two-step breakbeats, chopped Amen-style breaks, deep sub or Reese basses, half-time pads and a 16-bar DJ form.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [drum-and-bass, dnb, jungle, electronic, breakbeat, bass]
targets:
  genre: drum-and-bass
---

# Drum and Bass

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 170–176 BPM; 174 is the standard. Meter 4/4. Jungle sits at 160–170.
- **Swing:** straight drums with small timing offsets; ghost snares and hats add the shuffle.
- **Humanise:** velocity on hats and ghost notes (±15); the main kick and snare stay steady.
- **Feel:** fast and rolling on top, slow and heavy underneath. Pads and vocals move as if at
  87 BPM.

## Form

Phrases of 16 bars; tracks of 5–6 minutes.

| Section | Bars | What happens |
|---|---|---|
| Intro | 32 | Atmosphere and filtered drums, for mixing; the hook teased |
| Build | 16 | Drums and a riser, a vocal or a stab |
| Drop 1 | 32 | Full beat and the main bass |
| Breakdown | 16–32 | Drums out; pads, a melody, a vocal |
| Build | 8–16 | Snare roll, filter rise |
| Drop 2 | 32 | Main bass with variations or a new bass |
| Outro | 32 | Stripped drums for mixing out |

## Mix and loudness targets

- **Sub:** mono, clean and steady; check it in mono below 100 Hz (`nota-utility.Mono Below`).
- **Kick and sub:** short kick, sidechained sub; or EQ the kick's low end around the sub.
- **Snare:** the loudest transient; it defines the groove.
- **Reese:** wide above 200 Hz, mono below.
- **Master:** `nota-ceiling` at −1 dBTP after a bus compressor and gentle saturation.
- **Loudness:** −7 to −5 LUFS integrated for club tracks, −9 to −8 for liquid and streaming.
  Check with `nota-level`.
