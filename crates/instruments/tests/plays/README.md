# Performances

`twin.txt` and `consort.txt` hold short synthetic performances, and the `.bin`
files what the pinned Twin and Consort of Nota at revision
`ea4778c2d0b1048340542d955fdaec28642636e7` made of them: the saved state, then
for each block the stereo PCM and the values the card reads (38 for Twin, 29
for Consort). Blocks of more than 4096 frames only pass time, so their PCM is
left out. The blocks end between the 32-frame control intervals of Twin and the
64-frame spans of Consort.

A performance is a line with its name, rate and parameters, a line of pattern
actions, the number of blocks, and one line per block with the beat, the
samples per beat, whether the song plays (2: the clock runs on from the block
before), the frame count and the events. An event is its type (0 note off,
1 note on, 2 all notes off, 3 controller, 4 note expression, 5 parameter), its
index, its dimension and its value.

Build `capture.cpp` with the compile command in
[the P13 instrument reference instructions](../reference/README.md) and the
HIIR 1.50 headers that Nota uses, against the pinned native code in Release:

    capture 18 38 twin.txt twin.bin
    capture 15 29 consort.txt consort.bin

Then run `cargo test -p ndms-instruments --test plays`.
