---
name: video-game-music
description: How to write video game music in Nota with built-in devices - seamless loops, adaptive layers and stems, chiptune and orchestral palettes, memorable short themes, stingers and game-ready loudness.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [video-game-music, game-audio, chiptune, loop, adaptive]
targets:
  genre: video-game-music
---

# Video Game Music

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** by context — exploration 70–100, action 130–180, menus 90–120.
- **Swing:** per style.
- **Feel:** supports gameplay; memorable but not distracting.

## Form

Loop-based:

| Part | Length | What happens |
|---|---|---|
| Intro (optional) | 2–4 bars | Plays once, then into the loop |
| Loop A | 16–32 bars | Main theme |
| Loop B | 16–32 bars | Contrast, then back to A |
| Loop point | — | The end flows seamlessly into the start |
| Stingers | 1–4 s | Short cues for events |

**Adaptive layers:** compose one piece in stems (base, percussion, tension, melody) that the
game mixes in and out; keep them in the same tempo and key.

## Mix and loudness targets

- **Leave room** for sound effects and dialogue: avoid constant density in 1–4 kHz.
- **Loudness:** about −23 to −18 LUFS integrated for in-game music (game engines mix it
  further); soundtrack releases −14 to −10. True peak ≤ −1 dBTP. Check with `nota-level`.
