---
name: dubstep
description: How to write dubstep in Nota with built-in devices - 140 BPM half-time drums, wobble and growl basses, deep subs, sparse intros and heavy drops, from UK deep dubstep to brostep.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [dubstep, bass-music, electronic, half-time, wobble]
targets:
  genre: dubstep
---

# Dubstep

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 140 BPM (sometimes 138–150). Meter 4/4, felt as half-time (70 BPM).
- **Swing:** UK dubstep swings hats and percussion 54–58 %; brostep is straight.
- **Feel:** heavy and spacious; silence between hits is part of the impact.

## Form

| Section | Bars | What happens |
|---|---|---|
| Intro | 16–32 | Atmosphere, a vocal sample, filtered drums |
| Build | 8–16 | Snare roll, a riser, a vocal shout or count-in |
| Drop 1 | 16–32 | Full drums, sub and the main bass |
| Breakdown | 16 | Melody, pads, atmosphere |
| Build | 8 | Riser, filter rise, a cut before the drop |
| Drop 2 | 16–32 | New basses or a variation on drop 1 |
| Outro | 16 | Strip back |

## Mix and loudness targets

- **Sub:** mono and steady (`nota-utility.Mono Below` 120 Hz); split from the mid-bass at
  100–150 Hz.
- **Mid-bass:** loud and dense, 200 Hz–4 kHz; tame harshness with `nota-dynamic-eq`.
- **Snare:** punches through the bass; carve 2–5 kHz in the bass when it hits.
- **Master:** `nota-ceiling` at −1 dBTP; heavy limiting for brostep.
- **Loudness:** brostep −5 to −4 LUFS integrated; UK dubstep −9 to −7; streaming −9 to −8.
  Check with `nota-level`.
