---
name: electro
description: How to write electro in Nota with built-in devices - 110-135 BPM syncopated drum-machine funk, robotic basslines, vocoder vocals, sci-fi synth stabs and a dry, punchy machine sound.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [electro, electro-funk, electronic, drum-machine, breakbeat]
targets:
  genre: electro
---

# Electro

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 110–135 BPM; classic electro-funk 110–120, Detroit electro 125–135. Meter 4/4.
- **Swing:** light (52–56 %) or straight.
- **Feel:** robotic and funky at the same time; precise machine timing.

## Form

| Section | Bars | What happens |
|---|---|---|
| Intro | 8–16 | Drum machine alone |
| Groove | 16 | Bassline, stabs |
| Vocoder / hook | 16 | Vocoder vocal or the main riff |
| Break | 8 | Drums only or a breakdown of percussion |
| Groove | 16–32 | Variations |
| Outro | 8–16 | Drum machine |

## Mix and loudness targets

- **Dry and punchy:** little reverb; the machine sound is upfront.
- **Kick boom:** the long kick decay and the bass share 50–100 Hz; shorten bass notes or
  sidechain.
- **Low end:** mono below 120 Hz (`nota-utility.Mono Below`).
- **Master:** `nota-ceiling` at −1 dBTP after light compression.
- **Loudness:** −9 to −7 LUFS integrated; −10 to −9 for streaming. Check with `nota-level`.
