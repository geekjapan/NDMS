---
name: ambient
description: How to write ambient music in Nota with built-in devices - free or slow tempo, evolving pads and drones, long reverbs and delays, generative patterns, slow harmonic change and a quiet, dynamic mix.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [ambient, electronic, drone, generative, atmospheric]
targets:
  genre: ambient
---

# Ambient

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** often no audible pulse. When a grid helps, 60–90 BPM; delays and LFOs are
  synced to it or deliberately free.
- **Swing:** not applicable; timing is loose or generative.
- **Feel:** calm, spacious and immersive. Nothing should startle the listener.

## Form

Through-composed or loop-based, 4–20 minutes; sections blend over 30–90 seconds.

| Section | Length | What happens |
|---|---|---|
| Emergence | 1–2 min | A drone or a texture fades in |
| Development | 3–8 min | Layers enter and leave; harmony shifts slowly |
| Peak (optional) | 1–3 min | The densest or brightest moment |
| Dissolution | 1–3 min | Layers thin out into reverb tails |

Think in minutes, not bars: one harmonic change every 8–32 bars at 70 BPM.

## Mix and loudness targets

- **Dynamics:** keep them; little or no bus compression.
- **Low end:** clean drones below 100 Hz; high-pass reverbs at 150–250 Hz to avoid mud.
- **Width:** wide and immersive, but check mono compatibility with `nota-lens`.
- **Master:** a gentle limiter only (`nota-ceiling.Ceiling` −1 dBTP), catching peaks.
- **Loudness:** −18 to −14 LUFS integrated, true peak ≤ −1 dBTP. Check with `nota-level`.
