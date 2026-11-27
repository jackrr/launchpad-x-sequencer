# Tasty Chips GR-1: MIDI reference

Distilled from `User-manual-GR-1-v3.4.c.pdf`. `User-manual-GR-1-v3.4.c.txt` in the repo root is a full text extract; line numbers below refer to it.

## Connecting [L1244–1263, FAQ L4596–4606]

- The GR-1 is a **USB host**: its 4 USB-A ports accept controllers, so a computer cannot connect to it over plain USB.
- This project sends to the GR-1's **DIN MIDI IN** through a USB-MIDI cable. The GR-1's MIDI THRU chains to other synths.
- Only one USB MIDI device is supported on the GR-1 at a time. DIN and USB together must use different channels.
- GR-1 MIDI OUT exists only over USB with a host-to-host interface. **This project receives nothing from the GR-1.**

## DIN bandwidth: the main constraint

DIN runs at 31.25 kbit/s, about **3125 bytes/s, so ~0.32 ms per byte**. The manual warns DIN is "not the best if you want a lot of smooth automations".

| Message | Bytes | Time |
|---|---|---|
| Note On/Off | 3 | ~1 ms |
| CC | 3 | ~1 ms |
| NRPN (4 CCs) | 12 (9 with running status) | ~3.8 ms (~2.9 ms) |
| Clock tick | 1 | 0.3 ms |

Five NRPN locks on one step cost about 15–19 ms. With four GR-1 tracks locking on the same step, that is about 60–75 ms of lag. Mitigations:
- Send only locks whose value changed.
- Use running status.
- Send 7-bit CC where 14-bit precision is not needed.
- Send lock CCs just *before* the note on the step, so the note is not delayed behind them.

The sequencer does all four. `profiles/gr1.toml` sends tune and position as NRPN and the rest as 7-bit CC. Each track's locks on a step are built as one running-status buffer. midir's ALSA backend sends only the first message of a buffer, so `MidirPort` splits it into whole messages first; ALSA and the cable decide whether running status reaches DIN.

## Channels and parts [L2217–2220, L2699–2731]

- **Monotimbral by default**: one patch.
- **Multitimbral**: up to 4 parts, each playing one patch. Enable on the device with Shift + preset 1–4. The same patch cannot be in two parts.
- Each part's MIDI channel is set on the device (system menu "Midi Channels", or Shift+Perf). Turning it fully left disables MIDI for that part.
- Per-part over MIDI, NRPN only because the numbers are above 127:
  - 166–169: map MIDI channel (0 off, 1–16) to part 1–4.
  - 175–178: map preset to part 1–4.
  - 138 / 174: enable / disable part (value 0–3 = part 1–4).
  - 139: focus a part.
- **Unverified:** whether parameter CCs on a part's channel affect only that part. The manual doesn't say. Test on hardware before relying on per-track locks in multitimbral mode.
- MPE mode (performance menu) overrides channel selection. If the GR-1 responds on unexpected channels, MPE is on.

## Polyphony [L2735–2760]

- **11 voices** total, with 128 grains per voice. Beyond that the oldest note is stolen, preferably one already in release.
- One stereo filter per part, so a part is paraphonic for filtering.
- Long releases (up to ~45 s) use up voices quickly.

## Parameters this project locks [MIDI table L3204–4440]

| Parameter | CC / NRPN | Range | Curve |
|---|---|---|---|
| Position (sample play position) | 2 | start .. end of sample | linear |
| Density | 3 | 0.1 .. 1000 grains/s | cubic |
| Grain size | 4 | 5 ms .. 5000 ms | cubic |
| Spray | 5 | 0 .. full sample | linear |
| Tune | 67 | −1 .. +1 octave, 64 = 0 | 2^n |
| Pan spray | 10 | mono .. total stereo | linear |
| Volume (preset) | 7 | | |

- **Tune** is exponential across ±1 octave, so a semitone *should* be 1/12 of each half of the range: 7-bit ≈ 5.33 steps, 14-bit centre 8192 ± 682.67 per semitone. Verify by ear before relying on it.
- **Scan (CC11) is playback *speed*** (−2× .. +2×), not position.

Other CCs that may be useful later:
- 8 cutoff, 9 resonance
- 37 grain forward/reverse bias
- 23–26 ADSR (attack, decay, sustain, release)
- 39 master volume, 216 pan
- 64 sustain/hold, 60 pitch bend range
- 66 scan key sync, 71 grain clock sync, 217 grain key sync
- LFO, CV and modulation-matrix depths at 15–22, 27–35, 40–68, 72–117 and above

The full table is at L3204–4440.

## NRPN (14-bit) [L4441–4475]

Every CC with a 0–127 range is also available as NRPN; toggles and triggers are not. Parameters numbered above 127 are **only** reachable via NRPN. The NRPN parameter number is the CC number from the table.

```
B<ch> 63 <param >> 7>      CC 99  parameter MSB
B<ch> 62 <param & 7F>      CC 98  parameter LSB
B<ch> 06 <value >> 7>      CC 6   value MSB
B<ch> 26 <value & 7F>      CC 38  value LSB
```

Manual example, position (2) = 16181 on channel 1: `B0 63 00`, `B0 62 02`, `B0 06 7E`, `B0 26 35`.

The parameter MSB/LSB can probably be skipped when sending the same parameter repeatedly. This is unverified; always sending all four is safe.

## Clock and transport [L4400–4440]

| Message | GR-1 behaviour |
|---|---|
| Clock `F8` | Drives clock-synced features: LFO sync (patch menu, mul/div via CC 212–215), grain clock sync (CC 71), scan clock sync |
| Start `FA` / Continue `FB` / Stop `FC` | **Accepted but ignored** |
| Reset `FF` | Stops all voices |
| CC 120 | All sound off (cuts sound) |
| CC 123 | All notes off |

The GR-1 has no transport, so the sequencer's play/stop only matters for notes. On stop, send CC 123 on each GR-1 channel. For a hard panic, send CC 120.

## Program change [L1282–1290]

Program 0–31 selects preset 1–8 in banks 1–4 (program = (bank−1)·8 + (preset−1)). It is per channel, so per part in multitimbral mode.

## Setup tip

Turn off "MIDI CC updates visuals" in the system menu when sequencing heavy CC/NRPN. It reduces the GR-1's own display load [L2261].
