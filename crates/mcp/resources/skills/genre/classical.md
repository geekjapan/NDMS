---
name: classical
description: How to compose and mock up classical and orchestral music in Nota with built-in devices - orchestration, voice leading, expressive tempo and dynamics, articulations and a natural hall.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [classical, orchestral, orchestra, piano, chamber]
targets:
  genre: classical
---

# Classical

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** wide — Largo 40–60, Adagio 60–76, Andante 76–108, Allegro 120–156, Presto 168+.
- **Rubato:** tempo bends with phrasing; slow down at cadences and phrase ends (automate the
  tempo track or draw tempo changes).
- **Meter:** 4/4, 3/4, 6/8 and changing meters in modern works.
- **Feel:** expressive; dynamics from pp to ff.

## Form

Classical forms, shown with typical lengths for a single movement:

| Form | Shape | Notes |
|---|---|---|
| Binary / ternary | A B / A B A | Dances, short pieces, slow movements |
| Sonata form | Exposition (theme 1, transition, theme 2) – development – recapitulation – coda | First movements |
| Rondo | A B A C A | Finales |
| Theme and variations | A A' A'' … | |
| Film cue | Built to picture: a motif, development, a hit point, resolution | 1–3 minutes |

Phrases are usually 4 or 8 bars, in antecedent–consequent pairs (a question ending on a half
cadence, an answer ending on a full cadence).

## Mix and loudness targets

- **Seating:** pan as the orchestra sits — violins left, violas centre-left, cellos centre-right,
  basses right, winds centre, brass centre-right, percussion at the back (more reverb).
- **Depth:** one shared hall reverb; send more for instruments further back.
- **Dynamics:** keep them; no bus compression or loud limiting.
- **Master:** a transparent limiter catching peaks, `nota-ceiling` at −1 dBTP.
- **Loudness:** −23 to −16 LUFS integrated (classical releases are quiet); film cues −24 LUFS
  for broadcast. Check with `nota-level` (`nota-level.outputLufs`).
