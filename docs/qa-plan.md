# QA plan

Manual checks that the automated suite can't make: real hardware, real timing, and the binary's startup. Everything else in the spec (P-JAC-11, JAC-88–106) is covered by `cargo test`, which drives the whole app through the simulator; see "Automated coverage" below.

Tick a section when it passes on the named setup. Record port names, measurements and surprises in `docs/launchpad-x.md`, `docs/gr1-midi.md` or `docs/timing.md`.

## 0. Before every run

- [ ] `cargo test`, `cargo clippy --all-targets`, `cargo fmt --check` pass.
- [ ] `cargo test -- --ignored` passes on a machine with ALSA (virtual-port round trip, real Launchpad programmer mode).
- [ ] Use a throwaway `--project` file unless the check is about the default path.

## 1. Startup and shutdown (desktop, simulator)

Smoke-tested 2026-11-22: rows marked ✓ passed.

- [x] Unknown flag: prints the usage line, exits 1. ✓
- [x] Bad config file: names the file and the error, exits 1. ✓
- [x] Unloadable project file: names the file, exits 1, file untouched. ✓
- [x] Unknown profile in config: exits 1. ✓
- [x] `--launchpad sim` with no config: TUI opens; `q` quits with exit 0. ✓
- [ ] Ctrl-C quits like `q`, and the terminal is restored (cursor, mouse capture off).
- [ ] No `--project`: the project lands in `$XDG_DATA_HOME/launchpad-sequencer/project.toml`, else `~/.local/share/...`.
- [ ] No `--config`: `$XDG_CONFIG_HOME/launchpad-sequencer/config.toml` is read if it exists.
- [ ] Make an edit, quit within 1 s: the edit is in the file on restart (quit flushes the saver).
- [ ] Make an edit, wait 1 s: file written; no `project.toml.tmp` left behind.
- [ ] Make the project directory read-only, edit: the save error shows in the TUI log; restore permissions, edit again: it saves.
- [ ] Restart: tracks, patterns, mute, playing pattern, BPM, swing and base values return. Transport is stopped, track 1 selected, edit view, octave and page reset.

## 2. Launchpad X (real device)

`--launchpad real`, Launchpad on USB.

- [ ] Startup enters programmer mode; grid draws the edit view.
- [ ] `q` returns the Launchpad to its normal mode.
- [ ] Unplugged at startup: app starts, TUI shows the Launchpad as waiting; plugging it in draws the grid.
- [ ] Unplug while playing, replug: the log shows one disconnect and one reconnect line, the grid redraws fully, playback never stopped, nothing stays held.
- [ ] Hold a step while unplugging: after replug, no stuck flashing step and no stuck note.
- [ ] Velocity: soft and hard key hits give visibly different step brightness and audibly different note velocity.
- [ ] Tap feel: a quick tap toggles a step; a deliberate hold (>250 ms) doesn't. Repeat at 60 and 180 BPM; it should feel the same.
- [ ] Held-step flash and queued-pattern flash follow the sequencer tempo (Launchpad syncs to the clock we send).
- [ ] LED colours: the 8 track hues are distinguishable; velocity brightness is visible down to low velocities; dim grey (inactive steps) is distinguishable from faint hue (empty steps).
- [ ] Mash many pads quickly while playing: no missed LED updates, no lag in the grid.

## 3. Gestures walkthrough (simulator or Launchpad)

One pass through the whole design, to catch anything that is correct in isolation but awkward in use.

- [ ] Edit: tap empty step enters last-entered notes; tap active step turns it off keeping notes; hold step + keys adds/removes; hold A + tap B extends (also across the loop wrap); keys alone play live and set the chord.
- [ ] ← / → paging at length > 32; ↑ / ↓ octave, arrows dim out at the limits.
- [ ] Tracks: right column selects; Shift + tap mutes; muted button faint grey; track button white while sounding.
- [ ] Pattern view (Note): tap queues for the next bar while playing, switches at once while stopped; tapping the playing pattern cancels a queue; Stop applies queued patterns.
- [ ] Copy (Shift + hold source, tap targets) and clear (Shift + tap) for steps, patterns and tracks.
- [ ] Track settings (Shift + Custom): length, step length, destination, scale/root; changes while playing apply at once.
- [ ] Parameter page (Custom): base values with no step held; locks with one or several steps held; hold step + key + Custom edits one note; ↑ / ↓ fine nudge, Shift coarse; bottom pad clears a lock.
- [ ] Global page (Shift + Session): tap tempo, ↑ / ↓ BPM, digits readable, swing fader audibly swings.

## 4. GR-1 (JAC-109, JAC-108)

Needs the USB-MIDI cable: plug marked OUT into the GR-1's MIDI IN. Config: one `[[output]]` with the cable's port name and `profile = "gr1"`. Read `docs/gr1-midi.md` first.

- [ ] Output connects; the TUI shows it connected. Unplug/replug the cable: one log line each; clock resumes without a Start.
- [ ] GR-1 follows MIDI clock: its tempo display matches the sequencer BPM; Start/Stop follow Session.
- [ ] Tracks 1–4 play GR-1 parts 1–4 in multitimbral mode, each on its own channel.
- [ ] Stop silences everything (all-notes-off); no hung notes after stop, mute, channel change or cable replug.
- [ ] Each fader moves the right GR-1 parameter: position (NRPN), tune (NRPN), density CC3, grain size CC4, spray CC5.
- [ ] CCs/NRPNs on one part's channel affect only that part.
- [ ] Tune: −12/−7/−5/0/+5/+7/+12 sound like those intervals (14-bit centre 8192, 682.67 per semitone). Adjust the profile if not.
- [ ] A lock is heard on its step only, then the base value returns.
- [ ] Probability: a 50% step plays about half its loops.
- [ ] Lock lag (JAC-108): lock all five CC parameters on the same step on all four tracks; measure the delay of that step against an unlocked one (record both, e.g. into a DAW). Expect ~60–75 ms worst case; decide on the USB bridge from the number.
- [ ] Note timing over DIN: a dense 4-track 1/16 chord pattern at 160 BPM shows no audible flam beyond the DIN estimate.

## 5. Other instruments

- [ ] A second `[[output]]` (another synth, USB or DIN via GR-1 THRU) appears as pad 2 on the Destination page; a track moved there plays it; transport and clock reach both.
- [ ] `profile = "generic"`: faders send CC 16–20.
- [ ] A custom `profiles/<name>.toml` overrides a built-in; a profile that leaves a fader out shows it dark.

## 6. Timing (desktop now, Pi with JAC-107)

- [ ] `cargo run --release --example jitter 30` idle and under load; compare against `docs/timing.md`.
- [ ] Run 1 h playing the demo: no drift against a reference (e.g. GR-1 or DAW slaved to our clock), no growth in memory.

## 7. Raspberry Pi (JAC-107)

- [ ] aarch64 build runs; sections 1, 2 and 4 pass on the Pi.
- [ ] systemd service starts on boot with no terminal; Launchpad and GR-1 work without logging in.
- [ ] Power-cycle while editing: on boot the project loads (atomic rename leaves either the old or the new file, never a broken one).
- [ ] Jitter measured on the Pi, idle and under load; realtime priority added if p99 is poor.

## Automated coverage (2026-11-22)

310 tests (2 ignored, need ALSA), all passing. Line coverage 95.6% (`cargo llvm-cov`). Every logic module is at 94–100%. The gaps:

| File | Lines | Why |
|---|---|---|
| `main.rs` | 0% | CLI wiring and terminal loop; covered by section 1 above. |
| `midir_port.rs` | 24% | Real ALSA ports; covered by the ignored tests and section 2. |

Every point in the Linear issues and their grilled decisions maps to at least one named test, apart from the gap below.

### Spec gap

- **Clearing a track.** JAC-100 says "clearing a track lives in track settings", but JAC-101's four settings pages don't include it and nothing implements it. Today a track can only be emptied by clearing its patterns one by one, or by copying an empty track onto it.
