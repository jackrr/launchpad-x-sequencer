# Launchpad X: MIDI reference

Distilled from `Launchpad X - Programmers Reference Manual.pdf` (page numbers in brackets) and `launchpad_x_user_guide_v2_en.pdf`. Covers what this project uses: programmer mode over the MIDI port. DAW-mode features (Session layout, DAW faders, drum rack) are omitted; they need the DAW port and are not used.

## USB ports [p6]

The device exposes two USB MIDI port pairs:

| Port | Use |
|---|---|
| `LPX DAW In/Out` (1st) | DAW / Session mode. **Not used.** |
| `LPX MIDI In/Out` (2nd) | Programmer mode input and LED output. **Use this one.** |

Match the port by the substring `LPX MIDI`. Verified ALSA sequencer names: client `Launchpad X` (its number varies), port 0 `Launchpad X LPX DAW In`, port 1 `Launchpad X LPX MIDI In`. Each is one bidirectional port, so the input and output share the `... In` name.

## Programmer mode [p7–8]

All SysEx starts with the header `F0 00 20 29 02 0C`, then a command byte.

| Action | Bytes |
|---|---|
| Enter programmer mode | `F0 00 20 29 02 0C 0E 01 F7` |
| Exit to live mode (do this on shutdown) | `F0 00 20 29 02 0C 0E 00 F7` |
| Read back current mode | `F0 00 20 29 02 0C 0E F7` → device replies `... 0E <mode> F7` |

Verified on the device: setting the mode (enter or exit) also makes it send `... 0E <mode> F7` unprompted. Ignore or drain it before reading the mode back.

- In programmer mode the whole surface goes dark, and every pad and button sends a message and can be lit.
- Programmer mode disables the Setup menu (hold Session). Return to live mode on exit, or the user is stuck until a power cycle.
- The device always powers on in live mode, so **re-enter programmer mode after every reconnect**.
- Device inquiry `F0 7E 7F 06 01 F7` replies `F0 7E 00 06 02 00 20 29 13 01 00 00 <4 version bytes> F7` (bootloader: `13 11` instead of `13 01`).

## Layout and message types [p10]

Every control has an index `10*row + col`. Row 1 is the bottom and col 1 the left:

```
row 9:  91  92  93  94  95  96  97  98 | 99 (logo)     ← top row, CC
row 8:  81  82  83  84  85  86  87  88 | 89            ← right column, CC
 ...                                   |
row 1:  11  12  13  14  15  16  17  18 | 19
```

| Control | Indices | Sent on press |
|---|---|---|
| 8×8 grid | rows 1–8, cols 1–8 (11–88) | Note On, ch 1, velocity 1–127 |
| Right column (scene launch) | 89, 79 … 19 (top → bottom) | CC, ch 1, value 127 press / 0 release |
| Top row | 91–98 | CC, ch 1, value 127 / 0 |
| Logo | 99 | lights only, sends nothing |

Top row, left to right: **91 ▲, 92 ▼, 93 ◄, 94 ►, 95 Session, 96 Note, 97 Custom, 98 Capture MIDI** (user guide p8).

- **A grid release is Note On with velocity 0**, never Note Off (`80`). Treat both as release on input [p6].
- When enabled, polyphonic aftertouch arrives as `A0 <index> <pressure>`. Channel pressure is `D0 <pressure>`.
- For lighting, every control accepts **either** a Note or a CC with its index, whichever type it sends.

## Lighting

### By note/CC [p13–14]

The MIDI channel selects the lighting mode; velocity or CC value selects a palette colour (0 = off).

| Channel | Status (note / CC) | Mode |
|---|---|---|
| 1 | `90` / `B0` | Static |
| 2 | `91` / `B1` | Flashing: alternates between this colour and the static/pulsing colour, 50% duty, 1 beat period |
| 3 | `92` / `B2` | Pulsing: dark to full, 2 beat period |

Flashing and pulsing **sync to MIDI clock received on the LPX MIDI port** (120 BPM or the last clock if none). Send the sequencer clock to the Launchpad as well, and queued-pattern flashing follows the tempo.

Examples: `90 0B 05` lights the bottom-left pad static red. `90 12 00` turns the bottom-right pad off.

### LED SysEx (preferred for redraws) [p15]

```
F0 00 20 29 02 0C 03 <spec> [<spec> …] F7      up to 81 specs per message
```

| Spec type | Bytes | Meaning |
|---|---|---|
| 0 | `00 <index> <palette>` | Static |
| 1 | `01 <index> <colourB> <colourA>` | Flashing between B and A |
| 2 | `02 <index> <palette>` | Pulsing |
| 3 | `03 <index> <r> <g> <b>` | **RGB, each 0–127** |

The project uses type 3 (RGB) for exact per-track hue and velocity brightness. Palette entries are only needed for flashing and pulsing (types 1/2).

### Palette [p12]

128 entries. Useful anchors: 0 off, 3 white, 5 red, 13 yellow, 21 green, 37 cyan/turquoise, 45 blue, 53 magenta. The full table is an image on p12. Render it with `nix shell nixpkgs#poppler-utils -c pdftoppm -f 12 -l 12 -png <pdf> out` if more are needed.

`src/palette.rs` holds approximate RGB for all 128 entries, sampled from that image (the image draws entry 0 grey; the code uses black). The image's colours are brightened for print, so treat them as on-screen approximations, not the device's LED values.

## Configuration SysEx [p25–27]

All take the header `F0 00 20 29 02 0C`. Sending the command with no arguments reads the value back.

| Command | Args | Notes |
|---|---|---|
| `0B` aftertouch | `<type> <threshold>` | type 0 poly, 1 channel, 2 off; threshold 0 low, 1 med, 2 high. **Set poly at startup**; the user's setting may differ. |
| `04` velocity curve | `<curve> <fixed>` | curve 0 low, 1 med, 2 high, 3 fixed (`<fixed>` = velocity, default 7F) |
| `08` brightness | `<0–127>` | |
| `0A` LED feedback | `<internal> <external>` | 0/1 each. Internal feedback lights pads on press by itself. Turn it off so the sequencer owns all LEDs. |
| `09` sleep | `<mode>` | 0 LEDs off, 1 on |
| `07` text scroll | `<loop> <speed> <colourspec> <ascii…>` | Scrolls across the grid and right column; existing lights return afterwards. colourspec `00 <palette>` or `01 <r> <g> <b>`. Speed ≥ 40h scrolls right-to-left (value − 80h). Empty message stops the scroll. A candidate for the BPM display. |

## Faders

The device's built-in faders (`01` DAW fader setup) **only work in DAW mode** on the DAW port. Parameter-page faders in this project are drawn by the sequencer as ordinary pads.
