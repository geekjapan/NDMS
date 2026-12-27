---
name: lo-fi-hip-hop
description: How to write lo-fi hip-hop in Nota with built-in devices - 70-90 BPM swung boom bap drums, jazzy 7th and 9th chords on a worn Rhodes, a soft bass, vinyl and tape colour, and a quiet, warm mix.
kind: genre
version: 1.0.0
author: Nota contributors
license: CC-BY-4.0
tags: [hip-hop, lo-fi, chill, beats, jazz]
targets:
  genre: lo-fi-hip-hop
---

# Lo-Fi Hip-Hop

*Excerpt adapted by NDMS from the Nota skill registry (CC BY 4.0).*

## Tempo and feel

- **Tempo:** 70–90 BPM; 80–85 is typical. Meter 4/4 (some tracks feel like half-time at
  140–170).
- **Swing:** heavy, 58–66 % on 1/16 notes — the "drunk" or "lazy" feel. Hats and ghost notes
  drag behind the beat; the snare may sit 10–25 ms late.
- **Humanise:** velocity variation on everything (±10–20), timing variation 5–15 ms on hats
  and percussion. Quantise the kick less than 100 % (60–80 %) for a played feel.
- **Feel:** laid-back and intimate. Nothing hits hard.

## Form

Lo-fi pieces are short and loop-based — 1:30 to 3 minutes — built from a 4- or 8-bar loop
with small variations:

| Section | Bars | What happens |
|---|---|---|
| Intro | 4–8 | Chords alone, often filtered or with only vinyl noise; sometimes a spoken sample |
| Beat | 16 | Drums and bass enter under the chord loop |
| Variation | 8–16 | A melody or counter-line, a drum change, or the chords drop out |
| Beat | 16 | Back to the main loop, maybe with an added layer |
| Outro | 4–8 | Drums drop or the whole loop fades and filters away |

Variation comes from dropping and adding parts, not from new sections. A tape-stop or a
filtered breakdown marks the turn.

## Mix and loudness targets

- **Tone:** warm and dark. Roll off above 10–12 kHz on the bus; nothing should sound bright.
- **Low end:** a soft kick and bass, not booming; both mono below 120 Hz (`nota-utility` with
  `nota-utility.Mono Below`). Avoid a big sub.
- **Drums:** sit slightly behind the chords; the snare is not the loudest element.
- **Saturation:** a little everywhere (tape, gentle drive) instead of a lot in one place.
- **Master:** light bus compression (`nota-compressor.Ratio` 2:1, 1–2 dB of reduction) and a
  gentle limiter (`nota-ceiling.Ceiling` −1 dBTP).
- **Loudness:** quieter than most genres: −14 to −11 LUFS integrated, true peak ≤ −1 dBTP.
  Check with `nota-level` on the master (`nota-level.outputLufs`, `nota-level.truePeakDbtp`) or
  `nota-lens`.
