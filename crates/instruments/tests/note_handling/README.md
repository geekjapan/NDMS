# How each synthesizer handles notes

`levels.txt` holds the level of every 256 frames that the instruments of Nota
revision `ea4778c2d0b1048340542d955fdaec28642636e7` render for `scripts.txt`:
overlapping notes on one pitch, the sustain pedal, the wheels, per-note
expression, then random playing, for each voice mode.

`scripts.py 4` writes the scripts. `oracle.cpp` plays them. Build it with clang
in C++20 mode against the pinned native sources (the instruments, the effects of
Twin, and the DSP, math, core and media modules) and the HIIR 1.50 headers.

```sh
python3 scripts.py 4 > scripts.txt
./oracle < scripts.txt > levels.txt
```

Sampler, Grain, Mosaic and Rhythm need samples and are not here.
