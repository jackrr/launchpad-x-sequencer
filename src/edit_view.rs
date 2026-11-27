use std::time::Duration;

use crate::guide::{Guide, chord, describe_notes, note_name, step_list};
use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{MAX_STEPS, Note, Step, Track, UNITS_PER_STEP};
use crate::palette;
use crate::params::Target;

/// Longest press that counts as a tap.
pub const TAP: Duration = Duration::from_millis(250);

pub const STEPS_PER_PAGE: usize = 32;
/// The bottom rows are keys, the rest steps.
pub const KEY_ROWS: u8 = 4;
/// Pitch of a C root at octave 3.
const ROOT_PITCH: i16 = 60;

/// Palette entry of each track's hue.
pub const HUES: [u8; 8] = [5, 9, 13, 21, 37, 45, 49, 53];
const WHITE: u8 = 3;
pub const PLAYHEAD: LedColour = LedColour::Rgb(127, 127, 127);
pub const PRESSED_KEY: LedColour = LedColour::Rgb(127, 127, 127);
pub const SCALE_KEY: LedColour = LedColour::Rgb(12, 12, 12);
pub const INACTIVE_STEP: LedColour = LedColour::Rgb(20, 20, 20);
pub const ARROW: LedColour = LedColour::Static(1);
/// The octave arrow pointing away from home, by octaves from it: green, yellow, orange, red.
pub const OCTAVE_AWAY: [LedColour; 4] = [
    LedColour::Static(21),
    LedColour::Static(13),
    LedColour::Static(9),
    LedColour::Static(5),
];
pub const OFF: LedColour = LedColour::Static(0);
/// Brightness in 1/1000.
const DIM: u32 = 150;
const FAINT: u32 = 40;

/// Palette `entry` at `per_mille` brightness.
fn shade(entry: u8, per_mille: u32) -> LedColour {
    let (r, g, b) = palette::rgb(entry);
    let c = |v: u8| (u32::from(v) * per_mille / 2000) as u8;
    LedColour::Rgb(c(r), c(g), c(b))
}

/// Palette `entry` from `DIM` at velocity 1 up to full at 127.
pub fn by_velocity(entry: u8, velocity: u8) -> LedColour {
    let v = u32::from(velocity.clamp(1, 127)) - 1;
    shade(entry, DIM + (1000 - DIM) * v / 126)
}

pub fn dim(entry: u8) -> LedColour {
    shade(entry, DIM)
}

pub fn faint(entry: u8) -> LedColour {
    shade(entry, FAINT)
}

pub fn held_step(hue: u8) -> LedColour {
    LedColour::Flashing { a: hue, b: WHITE }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Step(usize),
    Key,
}

#[derive(Debug, Clone, Copy)]
struct HeldStep {
    pad: Pad,
    step: usize,
    pressed_at: Duration,
    /// Nothing else was held when it was pressed.
    alone: bool,
    /// Something else was pressed while it was held, so its release is not a tap.
    used: bool,
    /// Pressed with Shift: a copy source, and its tap clears.
    shift: bool,
}

/// The split edit view: steps on top, a scale keyboard below.
#[derive(Debug, Default)]
pub struct EditView {
    page: usize,
    octave: i8,
    held_steps: Vec<HeldStep>,
    pressed_keys: Vec<PressedKey>,
}

#[derive(Debug, Clone)]
struct PressedKey {
    pad: Pad,
    pitch: u8,
    channel: u8,
    /// It played a note-on.
    sounding: bool,
    /// Steps it removes its note from on release.
    remove_from: Vec<usize>,
}

impl EditView {
    /// 0 shows steps 1–32.
    pub fn page(&self) -> usize {
        self.page
    }

    /// Octaves above the root at octave 3.
    pub fn octave(&self) -> i8 {
        self.octave
    }

    pub fn area(&self, pad: Pad) -> Area {
        if pad.row() > KEY_ROWS {
            let offset = usize::from(8 - pad.row()) * 8 + usize::from(pad.col() - 1);
            Area::Step(self.page * STEPS_PER_PAGE + offset)
        } else {
            Area::Key
        }
    }

    /// `None` for step pads and keys outside MIDI 0–127.
    pub fn pitch(&self, track: &Track, pad: Pad) -> Option<u8> {
        key_pitch(track, self.octave, pad)
    }

    /// The most recently held step still held.
    pub fn held_step(&self) -> Option<usize> {
        self.held_steps.last().map(|h| h.step)
    }

    /// Copies a held Shift step onto it if there is one, or else holds it. Steps past the
    /// track length are ignored.
    pub fn press_step(
        &mut self,
        track: &mut Track,
        pad: Pad,
        step: usize,
        now: Duration,
        shift: bool,
    ) {
        if step >= track.length {
            return;
        }
        let alone = self.held_steps.is_empty() && self.pressed_keys.is_empty();
        let source = self
            .held_steps
            .iter()
            .rev()
            .find(|h| h.shift)
            .map(|h| h.step);
        self.interrupt();
        if let Some(source) = source {
            let copied = track.edited().steps[source].clone();
            track.edited_mut().steps[step] = copied;
            return;
        }
        self.held_steps.push(HeldStep {
            pad,
            step,
            pressed_at: now,
            alone,
            used: false,
            shift,
        });
    }

    /// A tap toggles the step, or with Shift clears it, or extends every other held step to it.
    pub fn release_step(&mut self, track: &mut Track, pad: Pad, now: Duration) {
        let Some(i) = self.held_steps.iter().position(|h| h.pad == pad) else {
            return;
        };
        let released = self.held_steps.remove(i);
        if released.used || now - released.pressed_at > TAP {
            return;
        }
        if self.held_steps.is_empty() {
            if released.alone && released.shift {
                track.edited_mut().steps[released.step] = Step::default();
            } else if released.alone {
                toggle(track, released.step);
            }
        } else {
            for held in &self.held_steps {
                extend(track, held.step, released.step);
            }
        }
    }

    /// Something else was pressed: no held step's release is a tap.
    pub fn interrupt(&mut self) {
        for held in &mut self.held_steps {
            held.used = true;
        }
    }

    /// Adds the key's note to every held step, or removes it on release, or with none held
    /// plays live and sets the last-entered notes. Returns the pitch to sound.
    pub fn press_key(&mut self, track: &mut Track, pad: Pad, velocity: u8) -> Option<u8> {
        let pitch = self.pitch(track, pad)?;
        if let Some(latest) = self.held_step() {
            self.interrupt();
            let remove = track.edited().steps[latest]
                .notes
                .iter()
                .any(|n| n.pitch == pitch);
            if remove {
                self.pressed_keys.push(PressedKey {
                    pad,
                    pitch,
                    channel: track.channel,
                    sounding: false,
                    remove_from: self.held_steps.iter().map(|h| h.step).collect(),
                });
                return None;
            }
            for held in &self.held_steps {
                let step = &mut track.edited_mut().steps[held.step];
                set_note(&mut step.notes, pitch, velocity);
                step.active = true;
            }
        } else {
            if self.pressed_keys.is_empty() {
                track.last_entered.clear();
            }
            set_note(&mut track.last_entered, pitch, velocity);
        }
        self.pressed_keys.push(PressedKey {
            pad,
            pitch,
            channel: track.channel,
            sounding: true,
            remove_from: Vec::new(),
        });
        Some(pitch)
    }

    pub fn is_key_pressed(&self, pad: Pad) -> bool {
        self.pressed_keys.iter().any(|k| k.pad == pad)
    }

    /// Removes the key's note from the steps it was pressed on, unless latched since. Returns
    /// the channel and pitch to end if it sounded.
    pub fn release_key(&mut self, track: &mut Track, pad: Pad) -> Option<(u8, u8)> {
        let i = self.pressed_keys.iter().position(|k| k.pad == pad)?;
        let key = self.pressed_keys.remove(i);
        for step in key.remove_from {
            track.edited_mut().steps[step]
                .notes
                .retain(|n| n.pitch != key.pitch);
        }
        key.sounding.then_some((key.channel, key.pitch))
    }

    /// Releases every held step and key, with no taps. Returns the channel and pitch of each
    /// sounding key to end.
    pub fn release_all(&mut self, track: &mut Track) -> Vec<(u8, u8)> {
        self.held_steps.clear();
        let pads: Vec<Pad> = self.pressed_keys.iter().map(|k| k.pad).collect();
        pads.into_iter()
            .filter_map(|pad| self.release_key(track, pad))
            .collect()
    }

    /// What the parameter page edits: the held steps. Keys held now no longer remove their notes.
    pub fn latch(&mut self) -> Target {
        self.keep_notes();
        if self.held_steps.is_empty() {
            return Target::Base;
        }
        Target::Steps {
            steps: self.held_steps.iter().map(|h| h.step).collect(),
        }
    }

    fn keep_notes(&mut self) {
        for key in &mut self.pressed_keys {
            key.remove_from.clear();
        }
    }

    /// Switches to editing `track`: held steps are dropped and the page moves back if needed.
    pub fn select(&mut self, track: &Track) {
        self.held_steps.clear();
        self.keep_notes();
        self.page = self.page.min(pages(track).saturating_sub(1));
    }

    /// Handles ← → ↑ ↓; false for other buttons.
    pub fn arrow(&mut self, track: &Track, button: Button) -> bool {
        match button {
            Button::Left if self.page > 0 => self.page -= 1,
            Button::Right if self.page + 1 < pages(track) => self.page += 1,
            Button::Up if self.can_shift(track, 1) => self.octave += 1,
            Button::Down if self.can_shift(track, -1) => self.octave -= 1,
            Button::Left | Button::Right | Button::Up | Button::Down => {}
            _ => return false,
        }
        true
    }

    fn can_shift(&self, track: &Track, by: i8) -> bool {
        keys().any(|pad| key_pitch(track, self.octave + by, pad).is_some())
    }

    /// Every pad and the four arrows. `sounding` is each note still playing, with its step.
    pub fn leds(
        &self,
        track: &Track,
        hue: u8,
        playhead: Option<usize>,
        sounding: &[(usize, Note)],
    ) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: match self.area(pad) {
                    Area::Step(step) => self.step_colour(track, hue, step, playhead, sounding),
                    Area::Key => self.key_colour(track, hue, pad, playhead, sounding),
                },
            })
            .collect();
        let lit = |on: bool| if on { ARROW } else { OFF };
        let octave = |by: i8| {
            if !self.can_shift(track, by) {
                OFF
            } else if self.octave * by > 0 {
                let away = usize::from(self.octave.unsigned_abs()).min(OCTAVE_AWAY.len());
                OCTAVE_AWAY[away - 1]
            } else {
                ARROW
            }
        };
        leds.extend(
            [
                (Button::Left, lit(self.page > 0)),
                (Button::Right, lit(self.page + 1 < pages(track))),
                (Button::Up, octave(1)),
                (Button::Down, octave(-1)),
            ]
            .map(|(button, colour)| Led {
                control: Control::Button(button),
                colour,
            }),
        );
        leds
    }

    /// Labels every pad and the four arrows, and states the page, octave and held steps.
    pub fn guide(&self, track: &Track, g: &mut Guide) {
        let held = self.held_step().map(|s| &track.edited().steps[s]);
        for pad in pads() {
            let control = Control::Pad(pad);
            match self.area(pad) {
                Area::Step(step) if step < track.length => {
                    let s = &track.edited().steps[step];
                    g.label(control, (step + 1).to_string(), chord(&s.notes, s.active));
                }
                Area::Step(_) => {}
                Area::Key => {
                    let Some(pitch) = self.pitch(track, pad) else {
                        continue;
                    };
                    let velocity = held
                        .and_then(|s| s.notes.iter().find(|n| n.pitch == pitch))
                        .map(|n| format!("v{}", n.velocity));
                    let value = match velocity {
                        Some(v) => v,
                        None if is_root(track, pad) => "root".to_string(),
                        None => String::new(),
                    };
                    g.label(control, note_name(pitch), value);
                }
            }
        }
        let pages = pages(track);
        let range = |page: usize| {
            let first = page * STEPS_PER_PAGE + 1;
            let last = ((page + 1) * STEPS_PER_PAGE).min(track.length);
            format!("{first}-{last}")
        };
        let mut page_arrow = |button, page: usize| {
            g.label(
                Control::Button(button),
                format!("Pg {}", page + 1),
                range(page),
            );
        };
        if self.page > 0 {
            page_arrow(Button::Left, self.page - 1);
        }
        if self.page + 1 < pages {
            page_arrow(Button::Right, self.page + 1);
        }
        for (button, by) in [(Button::Up, 1), (Button::Down, -1)] {
            if self.can_shift(track, by) {
                let octave = self.octave + by;
                let lowest = keys().find_map(|pad| key_pitch(track, octave, pad));
                g.label(
                    Control::Button(button),
                    format!("Oct {octave:+}"),
                    lowest.map(note_name).unwrap_or_default(),
                );
            }
        }

        g.status(format!(
            "Page {}/{pages}: steps {}",
            self.page + 1,
            range(self.page)
        ));
        let lowest = keys().find_map(|pad| self.pitch(track, pad));
        g.status(format!(
            "Octave {:+}: keys from {}",
            self.octave,
            lowest.map(note_name).unwrap_or_default()
        ));
        if let Some(step) = held {
            let held: Vec<usize> = self.held_steps.iter().map(|h| h.step).collect();
            g.status(format!("Held steps {}", step_list(&held)));
            let mut line = format!("  notes: {}", describe_notes(&step.notes));
            if !step.active {
                line += " (off)";
            }
            g.status(line);
        }
        g.status(format!(
            "Last entered: {}",
            describe_notes(&track.last_entered)
        ));
    }

    fn step_colour(
        &self,
        track: &Track,
        hue: u8,
        step: usize,
        playhead: Option<usize>,
        sounding: &[(usize, Note)],
    ) -> LedColour {
        let s = &track.edited().steps[step];
        let loudest = s.notes.iter().map(|n| n.velocity).max();
        if self.held_steps.iter().any(|h| h.step == step) {
            held_step(hue)
        } else if playhead == Some(step) || sounding.iter().any(|(s, _)| *s == step) {
            PLAYHEAD
        } else if step >= track.length {
            OFF
        } else {
            match (s.active, loudest) {
                (true, Some(velocity)) => by_velocity(hue, velocity),
                (false, Some(_)) => INACTIVE_STEP,
                (_, None) => faint(hue),
            }
        }
    }

    fn key_colour(
        &self,
        track: &Track,
        hue: u8,
        pad: Pad,
        playhead: Option<usize>,
        sounding: &[(usize, Note)],
    ) -> LedColour {
        let Some(pitch) = self.pitch(track, pad) else {
            return OFF;
        };
        let steps = &track.edited().steps;
        let loudest = |notes: &mut dyn Iterator<Item = &Note>| {
            notes.filter(|n| n.pitch == pitch).map(|n| n.velocity).max()
        };
        let held = self.held_step().map(|s| &steps[s].notes);
        let playing = playhead
            .filter(|p| steps[*p].active)
            .map(|p| &steps[p].notes);
        if self
            .pressed_keys
            .iter()
            .any(|k| k.sounding && k.pitch == pitch)
        {
            PRESSED_KEY
        } else if let Some(velocity) = loudest(&mut held.into_iter().flatten()) {
            by_velocity(hue, velocity)
        } else if let Some(velocity) = loudest(
            &mut playing
                .into_iter()
                .flatten()
                .chain(sounding.iter().map(|(_, n)| n)),
        ) {
            by_velocity(WHITE, velocity)
        } else if is_root(track, pad) {
            dim(hue)
        } else {
            SCALE_KEY
        }
    }
}

/// Turns a step with notes on or off; an empty step gets the last-entered notes.
fn toggle(track: &mut Track, step: usize) {
    let notes = track.last_entered.clone();
    let s = &mut track.edited_mut().steps[step];
    if s.notes.is_empty() {
        s.notes = notes;
        s.active = true;
    } else {
        s.active = !s.active;
    }
}

/// Lengthens `from`'s notes to end with step `to`, wrapping around the loop.
fn extend(track: &mut Track, from: usize, to: usize) {
    let steps = (to + track.length - from) % track.length + 1;
    let length = steps as u16 * UNITS_PER_STEP;
    let notes = track.last_entered.clone();
    let s = &mut track.edited_mut().steps[from];
    if s.notes.is_empty() {
        s.notes = notes;
    }
    for note in &mut s.notes {
        note.length = length;
    }
    s.active = true;
}

/// Adds a one-step note, or updates the velocity of one already at `pitch`.
fn set_note(notes: &mut Vec<Note>, pitch: u8, velocity: u8) {
    match notes.iter_mut().find(|n| n.pitch == pitch) {
        Some(note) => note.velocity = velocity,
        None => notes.push(Note::new(pitch, velocity)),
    }
}

/// Pages needed for the track's length.
fn pages(track: &Track) -> usize {
    track.length.min(MAX_STEPS).div_ceil(STEPS_PER_PAGE)
}

/// All 64 pads.
pub fn pads() -> impl Iterator<Item = Pad> {
    (1..=8).flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
}

fn keys() -> impl Iterator<Item = Pad> {
    (1..=KEY_ROWS).flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
}

fn degree(track: &Track, pad: Pad) -> usize {
    usize::from(pad.row() - 1) * track.scale.row_degrees() + usize::from(pad.col() - 1)
}

fn is_root(track: &Track, pad: Pad) -> bool {
    degree(track, pad).is_multiple_of(track.scale.intervals().len())
}

fn key_pitch(track: &Track, octave: i8, pad: Pad) -> Option<u8> {
    if pad.row() > KEY_ROWS {
        return None;
    }
    let intervals = track.scale.intervals();
    let degree = degree(track, pad);
    let octaves = i16::from(octave) + (degree / intervals.len()) as i16;
    let pitch = ROOT_PITCH
        + i16::from(track.root)
        + 12 * octaves
        + i16::from(intervals[degree % intervals.len()]);
    u8::try_from(pitch).ok().filter(|p| *p <= 127)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Note, Scale, Step};
    use crate::testing::note;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn colour(leds: &[Led], control: Control) -> LedColour {
        leds.iter().find(|l| l.control == control).unwrap().colour
    }

    fn pad_colour(leds: &[Led], row: u8, col: u8) -> LedColour {
        colour(leds, Control::Pad(pad(row, col)))
    }

    fn track_with(steps: &[(usize, Step)]) -> Track {
        let mut track = Track::new(0);
        for (i, step) in steps {
            track.patterns[0].steps[*i] = step.clone();
        }
        track
    }

    #[test]
    fn top_4_rows_are_32_steps_reading_left_to_right_top_down() {
        let view = EditView::default();
        assert_eq!(view.area(pad(8, 1)), Area::Step(0));
        assert_eq!(view.area(pad(8, 8)), Area::Step(7));
        assert_eq!(view.area(pad(7, 1)), Area::Step(8));
        assert_eq!(view.area(pad(5, 8)), Area::Step(31));
        assert_eq!(view.area(pad(4, 1)), Area::Key);
        assert_eq!(view.area(pad(1, 8)), Area::Key);
    }

    #[test]
    fn right_and_left_page_to_steps_33_to_64_only_when_the_track_reaches_them() {
        let mut view = EditView::default();
        let mut track = Track::new(0);
        assert!(view.arrow(&track, Button::Right));
        assert_eq!(view.page(), 0, "16 steps: one page");
        track.length = 33;
        view.arrow(&track, Button::Right);
        assert_eq!(view.page(), 1);
        assert_eq!(view.area(pad(8, 1)), Area::Step(32));
        assert_eq!(view.area(pad(5, 8)), Area::Step(63));
        view.arrow(&track, Button::Right);
        assert_eq!(view.page(), 1, "no third page");
        view.arrow(&track, Button::Left);
        view.arrow(&track, Button::Left);
        assert_eq!(view.page(), 0);
    }

    #[test]
    fn page_arrows_light_only_toward_an_existing_page() {
        let mut view = EditView::default();
        let mut track = Track::new(0);
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(colour(&leds, Control::Button(Button::Left)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Right)), OFF);
        track.length = 64;
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(colour(&leds, Control::Button(Button::Left)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Right)), ARROW);
        view.arrow(&track, Button::Right);
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(colour(&leds, Control::Button(Button::Left)), ARROW);
        assert_eq!(colour(&leds, Control::Button(Button::Right)), OFF);
    }

    #[test]
    fn keys_are_the_scale_with_rows_a_fourth_apart_from_c3() {
        let view = EditView::default();
        let track = Track::new(0);
        let row = |r| -> Vec<u8> {
            (1..=8)
                .map(|c| view.pitch(&track, pad(r, c)).unwrap())
                .collect()
        };
        let names = |ns: &[&str]| -> Vec<u8> { ns.iter().map(|n| note(n)).collect() };
        assert_eq!(
            row(1),
            names(&["C3", "D3", "E3", "F3", "G3", "A3", "B3", "C4"])
        );
        assert_eq!(
            row(2),
            names(&["F3", "G3", "A3", "B3", "C4", "D4", "E4", "F4"])
        );
        assert_eq!(
            row(3),
            names(&["B3", "C4", "D4", "E4", "F4", "G4", "A4", "B4"])
        );
        assert_eq!(
            row(4),
            names(&["E4", "F4", "G4", "A4", "B4", "C5", "D5", "E5"])
        );
        assert_eq!(
            view.pitch(&track, pad(5, 1)),
            None,
            "step pads have no pitch"
        );
    }

    #[test]
    fn keyboard_follows_the_track_root() {
        let view = EditView::default();
        let mut track = Track::new(0);
        track.root = 7;
        assert_eq!(view.pitch(&track, pad(1, 1)), Some(note("G3")));
        assert_eq!(view.pitch(&track, pad(1, 7)), Some(note("F#4")));
    }

    #[test]
    fn keyboard_follows_the_track_scale_with_rows_about_a_fourth_apart() {
        let view = EditView::default();
        let mut track = Track::new(0);
        let row = |track: &Track, r| -> Vec<u8> {
            (1..=4)
                .map(|c| view.pitch(track, pad(r, c)).unwrap())
                .collect()
        };
        let names = |ns: &[&str]| -> Vec<u8> { ns.iter().map(|n| note(n)).collect() };
        track.scale = Scale::MinorPentatonic;
        track.root = 9;
        assert_eq!(row(&track, 1), names(&["A3", "C4", "D4", "E4"]));
        assert_eq!(row(&track, 2), names(&["D4", "E4", "G4", "A4"]));
        track.scale = Scale::Chromatic;
        track.root = 0;
        assert_eq!(row(&track, 1), names(&["C3", "C#3", "D3", "D#3"]));
        assert_eq!(row(&track, 2), names(&["F3", "F#3", "G3", "G#3"]));
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(pad_colour(&leds, 3, 3), dim(HUES[0]), "C4 is a root");
    }

    #[test]
    fn up_and_down_shift_an_octave_until_no_key_is_in_range() {
        let mut view = EditView::default();
        let track = Track::new(0);
        view.arrow(&track, Button::Up);
        assert_eq!(view.pitch(&track, pad(1, 1)), Some(note("C4")));
        for _ in 0..10 {
            view.arrow(&track, Button::Up);
        }
        assert_eq!(
            view.octave(),
            5,
            "C8 is the highest root with a key in range"
        );
        assert_eq!(view.pitch(&track, pad(1, 1)), Some(note("C8")));
        assert_eq!(view.pitch(&track, pad(1, 6)), None, "A8 is above 127");
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(colour(&leds, Control::Button(Button::Up)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Down)), ARROW);
        assert_eq!(pad_colour(&leds, 1, 6), OFF, "out-of-range keys are unlit");
        for _ in 0..20 {
            view.arrow(&track, Button::Down);
        }
        assert_eq!(view.octave(), -7);
        assert_eq!(view.pitch(&track, pad(1, 1)), None, "below 0");
        assert_eq!(view.pitch(&track, pad(4, 8)), Some(note("E-2")));
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(colour(&leds, Control::Button(Button::Down)), OFF);
    }

    #[test]
    fn the_octave_arrow_pointing_away_from_home_is_coloured_by_distance() {
        let mut view = EditView::default();
        let track = Track::new(0);
        let arrows = |view: &EditView| {
            let leds = view.leds(&track, HUES[0], None, &[]);
            (
                colour(&leds, Control::Button(Button::Up)),
                colour(&leds, Control::Button(Button::Down)),
            )
        };
        assert_eq!(arrows(&view), (ARROW, ARROW), "home");
        let [green, yellow, orange, red] = OCTAVE_AWAY;
        for expected in [green, yellow, orange, red] {
            view.arrow(&track, Button::Up);
            assert_eq!(arrows(&view), (expected, ARROW), "+{}", view.octave());
        }
        view.arrow(&track, Button::Up);
        assert_eq!(arrows(&view), (OFF, ARROW), "+5 is the top: no ▲");
        for _ in 0..5 {
            view.arrow(&track, Button::Down);
        }
        assert_eq!(arrows(&view), (ARROW, ARROW), "home again");
        for expected in [green, yellow, orange, red, red, red] {
            view.arrow(&track, Button::Down);
            assert_eq!(arrows(&view), (ARROW, expected), "{}", view.octave());
        }
        view.arrow(&track, Button::Down);
        assert_eq!(arrows(&view), (ARROW, OFF), "-7 is the bottom: no ▼");
    }

    #[test]
    fn octave_arrows_are_green_yellow_orange_red() {
        assert_eq!(
            OCTAVE_AWAY,
            [21, 13, 9, 5].map(LedColour::Static),
            "the palette entries of the track hues"
        );
    }

    #[test]
    fn other_buttons_are_not_arrows() {
        let mut view = EditView::default();
        assert!(!view.arrow(&Track::new(0), Button::Session));
    }

    #[test]
    fn idle_keys_are_dim_white_with_roots_in_dim_hue() {
        let view = EditView::default();
        let leds = view.leds(&Track::new(0), HUES[3], None, &[]);
        for (row, col) in [(1, 1), (1, 8), (2, 5), (3, 2), (4, 6)] {
            assert_eq!(
                pad_colour(&leds, row, col),
                dim(HUES[3]),
                "C at ({row}, {col})"
            );
        }
        assert_eq!(pad_colour(&leds, 1, 2), SCALE_KEY);
        assert_eq!(pad_colour(&leds, 4, 8), SCALE_KEY);
    }

    #[test]
    fn steps_show_hue_by_loudest_velocity_grey_when_off_and_faint_when_empty() {
        let mut track = track_with(&[
            (0, Step::with(vec![Note::new(60, 30), Note::new(64, 127)])),
            (1, Step::with(vec![Note::new(60, 1)])),
            (
                2,
                Step {
                    active: false,
                    notes: vec![Note::new(60, 100)],
                    ..Step::default()
                },
            ),
        ]);
        track.length = 20;
        let hue = HUES[2];
        let leds = EditView::default().leds(&track, hue, None, &[]);
        assert_eq!(pad_colour(&leds, 8, 1), by_velocity(hue, 127));
        assert_eq!(pad_colour(&leds, 8, 2), by_velocity(hue, 1));
        assert_eq!(pad_colour(&leds, 8, 3), INACTIVE_STEP);
        assert_eq!(pad_colour(&leds, 8, 4), faint(hue));
        assert_eq!(pad_colour(&leds, 6, 4), faint(hue), "step 20");
        assert_eq!(pad_colour(&leds, 6, 5), OFF, "step 21 is past the length");
    }

    #[test]
    fn brightness_rises_with_velocity_from_15_percent() {
        assert_eq!(by_velocity(WHITE, 127), LedColour::Rgb(127, 127, 127));
        assert_eq!(by_velocity(WHITE, 1), LedColour::Rgb(19, 19, 19));
        assert_eq!(by_velocity(5, 127), LedColour::Rgb(127, 48, 48));
        let LedColour::Rgb(mid, ..) = by_velocity(WHITE, 64) else {
            panic!()
        };
        assert!(19 < mid && mid < 127);
    }

    #[test]
    fn track_hues_are_red_orange_yellow_green_cyan_blue_purple_pink() {
        assert_eq!(HUES, [5, 9, 13, 21, 37, 45, 49, 53]);
    }

    #[test]
    fn playhead_is_white_and_a_held_step_flashes_hue_and_white() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(60, 100)]))]);
        let mut view = EditView::default();
        let leds = view.leds(&track, HUES[0], Some(1), &[]);
        assert_eq!(pad_colour(&leds, 8, 2), PLAYHEAD);
        view.press_step(&mut track, pad(8, 1), 0, T0, false);
        let leds = view.leds(&track, HUES[0], Some(0), &[]);
        assert_eq!(pad_colour(&leds, 8, 1), held_step(HUES[0]));
        view.release_step(&mut track, pad(8, 1), LONG);
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn playhead_on_the_other_page_is_not_shown() {
        let mut track = Track::new(0);
        track.length = 64;
        let leds = EditView::default().leds(&track, HUES[0], Some(40), &[]);
        assert!(leds.iter().all(|l| l.colour != PLAYHEAD));
    }

    #[test]
    fn keyboard_lights_held_step_notes_in_hue_and_playing_notes_in_white() {
        let mut track = track_with(&[
            (
                0,
                Step::with(vec![Note::new(note("C3"), 127), Note::new(note("E3"), 40)]),
            ),
            (
                1,
                Step::with(vec![Note::new(note("E3"), 100), Note::new(note("G3"), 60)]),
            ),
        ]);
        let hue = HUES[1];
        let mut view = EditView::default();
        view.press_step(&mut track, pad(8, 1), 0, T0, false);
        let leds = view.leds(&track, hue, Some(1), &[]);
        assert_eq!(pad_colour(&leds, 1, 1), by_velocity(hue, 127), "C3 held");
        assert_eq!(
            pad_colour(&leds, 1, 3),
            by_velocity(hue, 40),
            "E3: held wins"
        );
        assert_eq!(
            pad_colour(&leds, 1, 5),
            by_velocity(WHITE, 60),
            "G3 playing"
        );
        assert_eq!(pad_colour(&leds, 2, 2), by_velocity(WHITE, 60), "G3 again");
        assert_eq!(pad_colour(&leds, 1, 2), SCALE_KEY);
    }

    #[test]
    fn keyboard_ignores_an_inactive_playing_step() {
        let track = track_with(&[(
            0,
            Step {
                active: false,
                notes: vec![Note::new(note("D3"), 100)],
                ..Step::default()
            },
        )]);
        let leds = EditView::default().leds(&track, HUES[0], Some(0), &[]);
        assert_eq!(pad_colour(&leds, 1, 2), SCALE_KEY);
    }

    #[test]
    fn a_sounding_note_keeps_its_step_and_key_lit_white_after_the_playhead_moves_on() {
        let d3 = Note {
            length: UNITS_PER_STEP * 3,
            ..Note::new(note("D3"), 100)
        };
        let track = track_with(&[(0, Step::with(vec![d3]))]);
        let leds = EditView::default().leds(&track, HUES[0], Some(2), &[(0, d3)]);
        assert_eq!(pad_colour(&leds, 8, 1), PLAYHEAD);
        assert_eq!(pad_colour(&leds, 8, 3), PLAYHEAD);
        assert_eq!(pad_colour(&leds, 1, 2), by_velocity(WHITE, 100));
        let leds = EditView::default().leds(&track, HUES[0], Some(3), &[]);
        assert_eq!(pad_colour(&leds, 8, 1), by_velocity(HUES[0], 100));
        assert_eq!(pad_colour(&leds, 1, 2), SCALE_KEY);
    }

    #[test]
    fn pressed_keys_light_white_and_release_their_original_pitch() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        assert_eq!(view.press_key(&mut track, pad(1, 1), 100), Some(note("C3")));
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(pad_colour(&leds, 1, 1), PRESSED_KEY);
        assert_eq!(pad_colour(&leds, 1, 8), dim(HUES[0]), "C4 not pressed");
        view.arrow(&track, Button::Up);
        assert_eq!(
            view.release_key(&mut track, pad(1, 1)),
            Some((0, note("C3")))
        );
        assert_eq!(view.release_key(&mut track, pad(1, 1)), None);
    }

    #[test]
    fn a_key_releases_on_the_channel_it_played_on() {
        let mut view = EditView::default();
        let mut first = Track::new(0);
        view.press_key(&mut first, pad(1, 1), 100);
        view.select(&Track::new(5));
        assert_eq!(
            view.release_key(&mut first, pad(1, 1)),
            Some((0, note("C3")))
        );
    }

    #[test]
    fn selecting_a_track_drops_held_steps_without_a_tap() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        view.select(&Track::new(1));
        assert_eq!(view.held_step(), None);
        view.release_step(&mut track, pad(8, 1), T0);
        assert_eq!(steps_at(&track, &[0]), vec![Step::default()]);
    }

    #[test]
    fn selecting_a_shorter_track_moves_back_to_its_last_page() {
        let mut long = Track::new(0);
        long.length = 64;
        let mut view = EditView::default();
        view.arrow(&long, Button::Right);
        view.select(&long);
        assert_eq!(view.page(), 1, "kept");
        view.select(&Track::new(1));
        assert_eq!(view.page(), 0);
    }

    #[test]
    fn a_step_released_after_paging_is_still_released() {
        let mut track = Track::new(0);
        track.length = 64;
        let mut view = EditView::default();
        view.press_step(&mut track, pad(8, 1), 0, T0, false);
        view.arrow(&track, Button::Right);
        view.release_step(&mut track, pad(8, 1), LONG);
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn the_latest_held_step_drives_the_keyboard() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        view.press_step(&mut track, pad(8, 1), 0, T0, false);
        view.press_step(&mut track, pad(8, 3), 2, T0, false);
        assert_eq!(view.held_step(), Some(2));
        view.release_step(&mut track, pad(8, 3), LONG);
        assert_eq!(view.held_step(), Some(0));
    }

    /// Past the tap limit.
    const T0: Duration = Duration::ZERO;
    const LONG: Duration = Duration::from_secs(1);
    const C3: u8 = 60;
    const E3: u8 = 64;
    const G3: u8 = 67;

    fn steps_at(track: &Track, steps: &[usize]) -> Vec<Step> {
        steps
            .iter()
            .map(|s| track.edited().steps[*s].clone())
            .collect()
    }

    fn tap(view: &mut EditView, track: &mut Track, p: Pad) {
        let Area::Step(step) = view.area(p) else {
            panic!("not a step")
        };
        view.press_step(track, p, step, T0, false);
        view.release_step(track, p, T0);
    }

    fn hold(view: &mut EditView, track: &mut Track, p: Pad) {
        let Area::Step(step) = view.area(p) else {
            panic!("not a step")
        };
        view.press_step(track, p, step, T0, false);
    }

    fn tap_key(view: &mut EditView, track: &mut Track, p: Pad, velocity: u8) -> Option<u8> {
        let pitch = view.press_key(track, p, velocity);
        view.release_key(track, p);
        pitch
    }

    #[test]
    fn a_tap_is_250_ms() {
        assert_eq!(TAP, Duration::from_millis(250));
    }

    #[test]
    fn tapping_an_empty_step_enters_the_last_entered_notes() {
        let mut track = Track::new(0);
        track.last_entered = vec![Note::new(C3, 90), Note::new(G3, 40)];
        let mut view = EditView::default();
        tap(&mut view, &mut track, pad(8, 3));
        assert_eq!(
            steps_at(&track, &[2]),
            vec![Step::with(vec![Note::new(C3, 90), Note::new(G3, 40)])]
        );
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn tapping_a_step_with_notes_turns_it_off_and_on_keeping_its_notes() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(E3, 100)]))]);
        let mut view = EditView::default();
        tap(&mut view, &mut track, pad(8, 1));
        assert_eq!(
            steps_at(&track, &[0]),
            vec![Step {
                active: false,
                notes: vec![Note::new(E3, 100)],
                ..Step::default()
            }]
        );
        tap(&mut view, &mut track, pad(8, 1));
        assert_eq!(
            steps_at(&track, &[0]),
            vec![Step::with(vec![Note::new(E3, 100)])]
        );
    }

    #[test]
    fn a_release_after_the_tap_limit_is_a_hold_and_changes_nothing() {
        const MS10: Duration = Duration::from_millis(10);
        let mut track = Track::new(0);
        let mut view = EditView::default();
        view.press_step(&mut track, pad(8, 1), 0, MS10, false);
        view.release_step(&mut track, pad(8, 1), MS10 + TAP + Duration::from_nanos(1));
        view.press_step(&mut track, pad(8, 2), 1, MS10, false);
        view.release_step(&mut track, pad(8, 2), MS10 + TAP);
        assert_eq!(steps_at(&track, &[0]), vec![Step::default()]);
        assert!(track.edited().steps[1].active, "exactly the limit is a tap");
    }

    #[test]
    fn pressing_anything_else_while_a_step_is_held_cancels_its_tap() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        view.interrupt();
        view.release_step(&mut track, pad(8, 1), T0);
        assert_eq!(steps_at(&track, &[0]), vec![Step::default()], "a button");

        view.press_key(&mut track, pad(1, 1), 100);
        tap(&mut view, &mut track, pad(8, 1));
        view.release_key(&mut track, pad(1, 1));
        assert_eq!(steps_at(&track, &[0]), vec![Step::default()], "a held key");
    }

    #[test]
    fn steps_past_the_track_length_ignore_presses() {
        let mut track = Track::new(0);
        track.length = 4;
        let mut view = EditView::default();
        tap(&mut view, &mut track, pad(8, 5));
        assert_eq!(steps_at(&track, &[4]), vec![Step::default()]);
        hold(&mut view, &mut track, pad(8, 1));
        tap(&mut view, &mut track, pad(8, 6));
        assert_eq!(view.held_step(), Some(0));
        view.release_step(&mut track, pad(8, 1), T0);
        assert_eq!(
            steps_at(&track, &[0]),
            vec![Step::with(vec![Note::new(C3, 100)])],
            "step 1 was tapped, not extended"
        );
    }

    #[test]
    fn keys_with_a_step_held_add_notes_at_the_pad_velocity_and_turn_the_step_on() {
        let mut track = track_with(&[(
            0,
            Step {
                active: false,
                notes: vec![Note::new(C3, 100)],
                ..Step::default()
            },
        )]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        assert_eq!(tap_key(&mut view, &mut track, pad(1, 3), 55), Some(E3));
        view.release_step(&mut track, pad(8, 1), T0);
        assert_eq!(
            steps_at(&track, &[0]),
            vec![Step::with(vec![Note::new(C3, 100), Note::new(E3, 55)])]
        );
        assert_eq!(track.last_entered, vec![Note::new(C3, 100)], "unchanged");
    }

    #[test]
    fn a_key_already_in_the_held_step_removes_it_silently_on_release() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(C3, 100)]))]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        assert_eq!(view.press_key(&mut track, pad(1, 1), 100), None);
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(
            pad_colour(&leds, 1, 1),
            by_velocity(HUES[0], 100),
            "still in the step, not lit as pressed"
        );
        assert_eq!(track.edited().steps[0].notes.len(), 1);
        assert_eq!(view.release_key(&mut track, pad(1, 1)), None);
        view.release_step(&mut track, pad(8, 1), T0);
        assert!(track.edited().steps[0].notes.is_empty());
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(pad_colour(&leds, 8, 1), faint(HUES[0]), "now empty");
    }

    #[test]
    fn a_removing_key_released_after_its_step_still_removes_from_that_step() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(C3, 100)]))]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        view.press_key(&mut track, pad(1, 1), 100);
        view.release_step(&mut track, pad(8, 1), T0);
        assert!(view.is_key_pressed(pad(1, 1)));
        view.release_key(&mut track, pad(1, 1));
        assert!(track.edited().steps[0].notes.is_empty());
        assert!(!view.is_key_pressed(pad(1, 1)));
    }

    #[test]
    fn latching_targets_the_held_steps_and_keeps_held_keys_notes() {
        let mut track = track_with(&[(2, Step::with(vec![Note::new(C3, 100)]))]);
        let mut view = EditView::default();
        assert_eq!(view.latch(), Target::Base);
        hold(&mut view, &mut track, pad(8, 1));
        hold(&mut view, &mut track, pad(8, 3));
        view.press_key(&mut track, pad(1, 3), 90);
        view.press_key(&mut track, pad(1, 1), 90);
        assert_eq!(view.latch(), Target::Steps { steps: vec![0, 2] });
        view.select(&track);
        assert_eq!(view.release_key(&mut track, pad(1, 1)), None);
        assert_eq!(view.release_key(&mut track, pad(1, 3)), Some((0, E3)));
        assert_eq!(
            track.edited().steps[2].notes,
            vec![Note::new(C3, 100), Note::new(E3, 90)],
            "C3 kept"
        );
    }

    #[test]
    fn keys_edit_every_held_step_following_the_latest() {
        let mut track = track_with(&[
            (0, Step::with(vec![Note::new(E3, 100)])),
            (1, Step::with(vec![Note::new(C3, 100)])),
        ]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        hold(&mut view, &mut track, pad(8, 2));
        hold(&mut view, &mut track, pad(8, 3));
        tap_key(&mut view, &mut track, pad(1, 3), 70);
        assert_eq!(
            steps_at(&track, &[0, 1, 2]),
            vec![
                Step::with(vec![Note::new(E3, 70)]),
                Step::with(vec![Note::new(C3, 100), Note::new(E3, 70)]),
                Step::with(vec![Note::new(E3, 70)]),
            ],
            "step 3 lacks E3: added everywhere"
        );
        view.release_step(&mut track, pad(8, 3), T0);
        tap_key(&mut view, &mut track, pad(1, 1), 70);
        assert_eq!(
            steps_at(&track, &[0, 1]),
            vec![
                Step::with(vec![Note::new(E3, 70)]),
                Step::with(vec![Note::new(E3, 70)]),
            ],
            "step 2 has C3: removed everywhere"
        );
    }

    #[test]
    fn keys_with_no_step_held_set_the_last_entered_notes_as_a_chord() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        assert_eq!(view.press_key(&mut track, pad(1, 3), 30), Some(E3));
        view.press_key(&mut track, pad(1, 5), 90);
        view.release_key(&mut track, pad(1, 3));
        view.press_key(&mut track, pad(1, 1), 60);
        assert_eq!(
            track.last_entered,
            vec![Note::new(E3, 30), Note::new(G3, 90), Note::new(C3, 60)],
            "joins while any key is held"
        );
        view.release_key(&mut track, pad(1, 5));
        view.release_key(&mut track, pad(1, 1));
        tap_key(&mut view, &mut track, pad(1, 5), 20);
        assert_eq!(track.last_entered, vec![Note::new(G3, 20)], "starts anew");
        assert!(track.edited().steps.iter().all(|s| s.notes.is_empty()));
    }

    #[test]
    fn hold_a_and_tap_b_extends_a_to_the_end_of_b() {
        let mut track = track_with(&[(1, Step::with(vec![Note::new(C3, 100), Note::new(E3, 50)]))]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 2));
        tap(&mut view, &mut track, pad(8, 5));
        let lengths = |t: &Track| -> Vec<u16> {
            t.edited().steps[1].notes.iter().map(|n| n.length).collect()
        };
        assert_eq!(lengths(&track), vec![24, 24], "steps 2–5");
        tap(&mut view, &mut track, pad(8, 3));
        assert_eq!(lengths(&track), vec![12, 12], "a nearer B shortens");
        view.release_step(&mut track, pad(8, 2), T0);
        assert!(
            track.edited().steps[1].active,
            "releasing A changes nothing"
        );
        assert_eq!(
            steps_at(&track, &[2, 4]),
            vec![Step::default(), Step::default()],
            "B is untouched"
        );
    }

    #[test]
    fn extend_wraps_around_the_loop() {
        let mut track = track_with(&[(13, Step::with(vec![Note::new(C3, 100)]))]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(7, 6));
        tap(&mut view, &mut track, pad(8, 2));
        assert_eq!(
            track.edited().steps[13].notes[0].length,
            5 * UNITS_PER_STEP,
            "14, 15, 16, 1, 2"
        );
    }

    #[test]
    fn extending_an_empty_step_uses_the_last_entered_notes() {
        let mut track = Track::new(0);
        track.last_entered = vec![Note::new(G3, 80)];
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        tap(&mut view, &mut track, pad(8, 2));
        assert_eq!(
            steps_at(&track, &[0]),
            vec![Step::with(vec![Note {
                pitch: G3,
                velocity: 80,
                length: 2 * UNITS_PER_STEP
            }])]
        );
    }

    #[test]
    fn extend_turns_a_on_and_applies_to_every_held_step() {
        let mut track = track_with(&[(
            0,
            Step {
                active: false,
                notes: vec![Note::new(C3, 100)],
                ..Step::default()
            },
        )]);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        hold(&mut view, &mut track, pad(8, 2));
        tap(&mut view, &mut track, pad(8, 4));
        let s = steps_at(&track, &[0, 1]);
        assert!(s[0].active);
        assert_eq!(s[0].notes[0].length, 4 * UNITS_PER_STEP);
        assert_eq!(s[1].notes[0].length, 3 * UNITS_PER_STEP);
    }

    #[test]
    fn holding_two_steps_and_releasing_them_changes_nothing() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        hold(&mut view, &mut track, pad(8, 2));
        view.release_step(&mut track, pad(8, 2), LONG);
        view.release_step(&mut track, pad(8, 1), LONG);
        assert_eq!(
            steps_at(&track, &[0, 1]),
            vec![Step::default(), Step::default()]
        );
    }

    fn shift_hold(view: &mut EditView, track: &mut Track, p: Pad) {
        let Area::Step(step) = view.area(p) else {
            panic!("not a step")
        };
        view.press_step(track, p, step, T0, true);
    }

    #[test]
    fn shift_tap_clears_a_step() {
        let mut track = track_with(&[(
            2,
            Step {
                active: false,
                notes: vec![Note::new(C3, 100)],
                ..Step::default()
            },
        )]);
        let mut view = EditView::default();
        shift_hold(&mut view, &mut track, pad(8, 3));
        view.release_step(&mut track, pad(8, 3), T0);
        assert_eq!(steps_at(&track, &[2]), vec![Step::default()]);
        shift_hold(&mut view, &mut track, pad(8, 4));
        view.release_step(&mut track, pad(8, 4), T0);
        assert_eq!(
            steps_at(&track, &[3]),
            vec![Step::default()],
            "an empty step stays empty"
        );
    }

    #[test]
    fn a_slow_shift_release_clears_nothing() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(C3, 100)]))]);
        let mut view = EditView::default();
        shift_hold(&mut view, &mut track, pad(8, 1));
        view.release_step(&mut track, pad(8, 1), LONG);
        assert!(!track.edited().steps[0].notes.is_empty());
    }

    #[test]
    fn shift_hold_a_then_tapping_targets_copies_a_onto_each_on_press() {
        let source = Step {
            active: false,
            notes: vec![Note {
                pitch: E3,
                velocity: 30,
                length: 18,
            }],
            ..Step::default()
        };
        let mut track = track_with(&[(0, source.clone()), (2, Step::with(vec![Note::new(G3, 1)]))]);
        let mut view = EditView::default();
        shift_hold(&mut view, &mut track, pad(8, 1));
        view.press_step(&mut track, pad(8, 3), 2, T0, false);
        assert_eq!(steps_at(&track, &[2]), vec![source.clone()], "on press");
        view.release_step(&mut track, pad(8, 3), T0);
        tap(&mut view, &mut track, pad(8, 6));
        view.release_step(&mut track, pad(8, 1), T0);
        assert_eq!(
            steps_at(&track, &[0, 2, 5]),
            vec![source.clone(), source.clone(), source],
            "the source is neither cleared nor changed, and targets are not toggled"
        );
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn copying_works_across_pages_and_ignores_targets_past_the_length() {
        let mut track = track_with(&[(1, Step::with(vec![Note::new(C3, 90)]))]);
        track.length = 40;
        let mut view = EditView::default();
        shift_hold(&mut view, &mut track, pad(8, 2));
        view.arrow(&track, Button::Right);
        tap(&mut view, &mut track, pad(8, 3));
        tap(&mut view, &mut track, pad(7, 3));
        assert_eq!(
            steps_at(&track, &[34, 42]),
            vec![Step::with(vec![Note::new(C3, 90)]), Step::default()],
            "step 35 copied; step 43 is past 40"
        );
    }

    #[test]
    fn a_held_shift_step_flashes_and_lights_its_notes() {
        let mut track = track_with(&[(0, Step::with(vec![Note::new(E3, 100)]))]);
        let mut view = EditView::default();
        shift_hold(&mut view, &mut track, pad(8, 1));
        let leds = view.leds(&track, HUES[0], None, &[]);
        assert_eq!(pad_colour(&leds, 8, 1), held_step(HUES[0]));
        assert_eq!(pad_colour(&leds, 1, 3), by_velocity(HUES[0], 100));
    }

    #[test]
    fn a_step_pressed_while_another_is_held_is_not_toggled_after_it() {
        let mut track = Track::new(0);
        let mut view = EditView::default();
        hold(&mut view, &mut track, pad(8, 1));
        hold(&mut view, &mut track, pad(8, 2));
        view.release_step(&mut track, pad(8, 1), LONG);
        view.release_step(&mut track, pad(8, 2), T0);
        assert_eq!(
            steps_at(&track, &[0, 1]),
            vec![Step::default(), Step::default()]
        );
    }
}
