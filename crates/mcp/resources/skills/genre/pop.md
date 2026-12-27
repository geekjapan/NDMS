---
name: pop
description: How to write modern pop in Nota with built-in devices - 90-130 BPM verse-pre-chorus-chorus songs, a vocal-first mix, four-chord loops, a punchy beat, hooks in every section and loud, polished masters.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [pop, mainstream, songwriting, vocal]
targets:
  genre: pop
---

# Pop

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 90–130 BPM; ballads 60–80; many hits sit at 100–120.
- **Swing:** straight, or light (52–55 %) when the beat leans on R&B or hip-hop.
- **Feel:** immediate and catchy; nothing gets in the way of the vocal.

## Form

2:30–3:30 minutes. Get to the first chorus within 45–60 seconds.

| Section | Bars | What happens |
|---|---|---|
| Intro | 2–8 | The hook in miniature (a riff, a vocal chop) |
| Verse 1 | 8–16 | Sparse beat, lower vocal range, the story |
| Pre-chorus | 4–8 | Rising melody and tension, drums thin or build |
| Chorus | 8 | The title hook, the fullest arrangement, the highest notes |
| Verse 2 | 8 | Shorter; one new element |
| Pre-chorus | 4–8 | |
| Chorus | 8 | |
| Bridge / middle 8 | 8 | New chords or a breakdown; contrast |
| Final chorus | 8–16 | Biggest version; often a key lift or extra vocal lines |
| Outro | 2–8 | The hook again, or a cold ending |

## Mix and loudness targets

- **Vocal first:** the lead vocal is the loudest element; automate it so every word reads.
- **Low end:** kick and bass mono below 120 Hz (`nota-utility.Mono Below`), sidechained or EQ-split.
- **Clarity:** carve 1–4 kHz in pads and guitars under the vocal with `nota-eq-8` or
  `nota-dynamic-eq` keyed from the vocal.
- **Master:** bus compression 2:1 for 1–3 dB, `nota-ceiling` at −1 dBTP.
- **Loudness:** −10 to −8 LUFS integrated for release, true peak ≤ −1 dBTP; streaming services
  turn it down to about −14. Check with `nota-level`.
