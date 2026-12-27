---
name: hyperpop
description: How to write hyperpop in Nota with built-in devices - 140-170 BPM maximalist pop with pitched-up autotuned vocals, distorted 808s, bright supersaws, glitches, bitcrush and sudden genre switches.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [hyperpop, pop, electronic, glitch, maximalist]
targets:
  genre: hyperpop
---

# Hyperpop

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 140–170 BPM (often felt half-time); some tracks 100–130.
- **Swing:** straight; trap-style hat rolls.
- **Feel:** chaotic, euphoric and emotional; loud, bright and playful.

## Form

Pop song form compressed into 2–3 minutes.

| Section | Bars | What happens |
|---|---|---|
| Intro | 4–8 | A glitchy vocal or a synth hook |
| Verse | 8–16 | Sparse beat, autotuned vocal |
| Pre-chorus | 4–8 | Build, filter, pitch rises |
| Chorus / drop | 8–16 | Full, distorted, maximal |
| Switch-up | 8–16 | A sudden genre change (drum and bass, emo guitar, chiptune) |
| Chorus | 8–16 | The biggest version |
| Outro | 2–8 | Abrupt end or a glitch |

## Mix and loudness targets

- **Loud and bright:** intentional clipping and distortion, but keep the vocal intelligible.
- **Vocals:** the loudest and brightest element; heavy compression.
- **Low end:** the distorted 808 mono below 120 Hz.
- **Master:** hard limiting with `nota-ceiling` at −1 dBTP.
- **Loudness:** −6 to −4 LUFS integrated. Check with `nota-level`.
