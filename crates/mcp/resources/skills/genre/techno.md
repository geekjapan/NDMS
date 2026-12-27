---
name: techno
description: How to write techno in Nota with built-in devices - 125-140 BPM relentless four-on-the-floor, rumbling kick-bass, hypnotic loops, industrial textures and slow evolution over long DJ-oriented tracks.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [techno, electronic, dance, club, industrial, minimal]
targets:
  genre: techno
---

# Techno

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 125–135 BPM for Detroit and minimal; 130–140 for Berlin and peak-time; up to
  150 for hard and industrial techno. Meter 4/4.
- **Swing:** mostly straight; 52–54 % on percussion for a rolling feel.
- **Feel:** hypnotic and physical; tension from repetition and gradual change.

## Form

Tracks are 6–8 minutes, built for mixing.

| Section | Bars | What happens |
|---|---|---|
| Intro | 32 | Kick and hats, a percussion loop |
| Main loop | 32–64 | Rumble bass, the main synth loop, more percussion |
| Breakdown | 16–32 | Kick out or filtered; a drone, a stab, an atmosphere |
| Build | 8–16 | Filter and resonance rising, a snare or noise riser |
| Peak | 32–64 | Everything, the loop at its most open |
| Outro | 32 | Back to kick and percussion |

Change one parameter every 8–16 bars: a filter, a decay, a delay send, a percussion layer.

## Mix and loudness targets

- **Kick:** the loudest element; the rumble sits under it and ducks out of its way.
- **Low end:** mono below 150 Hz (`nota-utility.Mono Below`).
- **Highs:** hats and rides bright but not harsh; tame 3–5 kHz harshness in industrial sounds
  with `nota-dynamic-eq`.
- **Master:** `nota-ceiling` at −1 dBTP after a light bus compressor.
- **Loudness:** −8 to −6 LUFS integrated for clubs, −9 to −8 for streaming. Check with
  `nota-level`.
