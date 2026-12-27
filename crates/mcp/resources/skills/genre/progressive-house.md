---
name: progressive-house
description: How to write progressive house in Nota with built-in devices - 122-128 BPM, long evolving builds, layered arpeggios and pads, emotional minor progressions and slow filter journeys.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [house, progressive-house, electronic, dance, melodic]
targets:
  genre: progressive-house
---

# Progressive House

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 122–128 BPM (festival style 126–128). Meter 4/4.
- **Swing:** little or none (50–52 %); the arpeggios drive the groove.
- **Feel:** rolling, hypnotic and emotional; never abrupt.

## Form

Long — 6–9 minutes in the extended mix.

| Section | Bars | What happens |
|---|---|---|
| Intro | 32 | Kick, hats, a percussion loop; a filtered arp enters |
| Build 1 | 32 | Bass, more arp layers, the pad; filters open slowly |
| Breakdown | 32 | Kick out; pad, chords and the lead melody alone, then a long build |
| Climax | 32 | Everything with the melody, filters fully open |
| Second groove | 16–32 | A layer drops out; a new arp variation |
| Outro | 32 | Layers leave one at a time |

Introduce or remove one element every 8–16 bars; automate filters over 16–64 bars.

## Mix and loudness targets

- **Space:** wide pads and arps, mono low end below 120 Hz (`nota-utility.Mono Below`).
- **Clarity:** many layers — give each arp its own band with `nota-eq-8`; high-pass pads at 200 Hz.
- **Master:** bus glue 2:1, `nota-ceiling` at −1 dBTP.
- **Loudness:** −9 to −7 LUFS integrated for clubs, −10 to −9 for streaming. Check with
  `nota-level`.
