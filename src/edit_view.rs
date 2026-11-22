use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{MAX_STEPS, Track};
use crate::palette;

pub const STEPS_PER_PAGE: usize = 32;
/// The bottom rows are keys, the rest steps.
pub const KEY_ROWS: u8 = 4;
/// Scale degrees between keyboard rows: a fourth.
const ROW_DEGREES: usize = 3;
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

/// The split edit view: steps on top, a scale keyboard below.
#[derive(Debug, Default)]
pub struct EditView {
    page: usize,
    octave: i8,
    held_steps: Vec<(Pad, usize)>,
    pressed_keys: Vec<(Pad, u8)>,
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
        self.held_steps.last().map(|(_, step)| *step)
    }

    pub fn hold_step(&mut self, pad: Pad, step: usize) {
        self.held_steps.push((pad, step));
    }

    pub fn release_step(&mut self, pad: Pad) {
        self.held_steps.retain(|(p, _)| *p != pad);
    }

    /// The pitch to play, if the key has one.
    pub fn press_key(&mut self, track: &Track, pad: Pad) -> Option<u8> {
        let pitch = self.pitch(track, pad)?;
        self.pressed_keys.push((pad, pitch));
        Some(pitch)
    }

    /// The pitch the key played when pressed.
    pub fn release_key(&mut self, pad: Pad) -> Option<u8> {
        let i = self.pressed_keys.iter().position(|(p, _)| *p == pad)?;
        Some(self.pressed_keys.remove(i).1)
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

    /// Every pad and the four arrows.
    pub fn leds(&self, track: &Track, hue: u8, playhead: Option<usize>) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: match self.area(pad) {
                    Area::Step(step) => self.step_colour(track, hue, step, playhead),
                    Area::Key => self.key_colour(track, hue, pad, playhead),
                },
            })
            .collect();
        let lit = |on: bool| if on { ARROW } else { OFF };
        leds.extend(
            [
                (Button::Left, lit(self.page > 0)),
                (Button::Right, lit(self.page + 1 < pages(track))),
                (Button::Up, lit(self.can_shift(track, 1))),
                (Button::Down, lit(self.can_shift(track, -1))),
            ]
            .map(|(button, colour)| Led {
                control: Control::Button(button),
                colour,
            }),
        );
        leds
    }

    fn step_colour(
        &self,
        track: &Track,
        hue: u8,
        step: usize,
        playhead: Option<usize>,
    ) -> LedColour {
        let s = &track.current().steps[step];
        let loudest = s.notes.iter().map(|n| n.velocity).max();
        if self.held_steps.iter().any(|(_, held)| *held == step) {
            held_step(hue)
        } else if playhead == Some(step) {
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

    fn key_colour(&self, track: &Track, hue: u8, pad: Pad, playhead: Option<usize>) -> LedColour {
        let Some(pitch) = self.pitch(track, pad) else {
            return OFF;
        };
        let loudest = |step: Option<usize>| {
            let s = &track.current().steps[step?];
            s.notes
                .iter()
                .filter(|n| n.pitch == pitch)
                .map(|n| n.velocity)
                .max()
        };
        let playing = playhead.filter(|p| track.current().steps[*p].active);
        if self.pressed_keys.iter().any(|(_, p)| *p == pitch) {
            PRESSED_KEY
        } else if let Some(velocity) = loudest(self.held_step()) {
            by_velocity(hue, velocity)
        } else if let Some(velocity) = loudest(playing) {
            by_velocity(WHITE, velocity)
        } else if is_root(track, pad) {
            dim(hue)
        } else {
            SCALE_KEY
        }
    }
}

/// Pages needed for the track's length.
fn pages(track: &Track) -> usize {
    track.length.min(MAX_STEPS).div_ceil(STEPS_PER_PAGE)
}

fn keys() -> impl Iterator<Item = Pad> {
    (1..=KEY_ROWS).flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
}

fn degree(pad: Pad) -> usize {
    usize::from(pad.row() - 1) * ROW_DEGREES + usize::from(pad.col() - 1)
}

fn is_root(track: &Track, pad: Pad) -> bool {
    degree(pad).is_multiple_of(track.scale.intervals().len())
}

fn key_pitch(track: &Track, octave: i8, pad: Pad) -> Option<u8> {
    if pad.row() > KEY_ROWS {
        return None;
    }
    let intervals = track.scale.intervals();
    let degree = degree(pad);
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
    use crate::model::{Note, Step};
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
        let leds = view.leds(&track, HUES[0], None);
        assert_eq!(colour(&leds, Control::Button(Button::Left)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Right)), OFF);
        track.length = 64;
        let leds = view.leds(&track, HUES[0], None);
        assert_eq!(colour(&leds, Control::Button(Button::Left)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Right)), ARROW);
        view.arrow(&track, Button::Right);
        let leds = view.leds(&track, HUES[0], None);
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
        let leds = view.leds(&track, HUES[0], None);
        assert_eq!(colour(&leds, Control::Button(Button::Up)), OFF);
        assert_eq!(colour(&leds, Control::Button(Button::Down)), ARROW);
        assert_eq!(pad_colour(&leds, 1, 6), OFF, "out-of-range keys are unlit");
        for _ in 0..20 {
            view.arrow(&track, Button::Down);
        }
        assert_eq!(view.octave(), -7);
        assert_eq!(view.pitch(&track, pad(1, 1)), None, "below 0");
        assert_eq!(view.pitch(&track, pad(4, 8)), Some(note("E-2")));
        let leds = view.leds(&track, HUES[0], None);
        assert_eq!(colour(&leds, Control::Button(Button::Down)), OFF);
    }

    #[test]
    fn other_buttons_are_not_arrows() {
        let mut view = EditView::default();
        assert!(!view.arrow(&Track::new(0), Button::Session));
    }

    #[test]
    fn idle_keys_are_dim_white_with_roots_in_dim_hue() {
        let view = EditView::default();
        let leds = view.leds(&Track::new(0), HUES[3], None);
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
                },
            ),
        ]);
        track.length = 20;
        let hue = HUES[2];
        let leds = EditView::default().leds(&track, hue, None);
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
        let track = track_with(&[(0, Step::with(vec![Note::new(60, 100)]))]);
        let mut view = EditView::default();
        let leds = view.leds(&track, HUES[0], Some(1));
        assert_eq!(pad_colour(&leds, 8, 2), PLAYHEAD);
        view.hold_step(pad(8, 1), 0);
        let leds = view.leds(&track, HUES[0], Some(0));
        assert_eq!(pad_colour(&leds, 8, 1), held_step(HUES[0]));
        view.release_step(pad(8, 1));
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn playhead_on_the_other_page_is_not_shown() {
        let mut track = Track::new(0);
        track.length = 64;
        let leds = EditView::default().leds(&track, HUES[0], Some(40));
        assert!(leds.iter().all(|l| l.colour != PLAYHEAD));
    }

    #[test]
    fn keyboard_lights_held_step_notes_in_hue_and_playing_notes_in_white() {
        let track = track_with(&[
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
        view.hold_step(pad(8, 1), 0);
        let leds = view.leds(&track, hue, Some(1));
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
            },
        )]);
        let leds = EditView::default().leds(&track, HUES[0], Some(0));
        assert_eq!(pad_colour(&leds, 1, 2), SCALE_KEY);
    }

    #[test]
    fn pressed_keys_light_white_and_release_their_original_pitch() {
        let track = Track::new(0);
        let mut view = EditView::default();
        assert_eq!(view.press_key(&track, pad(1, 1)), Some(note("C3")));
        let leds = view.leds(&track, HUES[0], None);
        assert_eq!(pad_colour(&leds, 1, 1), PRESSED_KEY);
        assert_eq!(pad_colour(&leds, 1, 8), dim(HUES[0]), "C4 not pressed");
        view.arrow(&track, Button::Up);
        assert_eq!(view.release_key(pad(1, 1)), Some(note("C3")));
        assert_eq!(view.release_key(pad(1, 1)), None);
    }

    #[test]
    fn a_step_released_after_paging_is_still_released() {
        let mut track = Track::new(0);
        track.length = 64;
        let mut view = EditView::default();
        view.hold_step(pad(8, 1), 0);
        view.arrow(&track, Button::Right);
        view.release_step(pad(8, 1));
        assert_eq!(view.held_step(), None);
    }

    #[test]
    fn the_latest_held_step_drives_the_keyboard() {
        let mut view = EditView::default();
        view.hold_step(pad(8, 1), 0);
        view.hold_step(pad(8, 3), 2);
        assert_eq!(view.held_step(), Some(2));
        view.release_step(pad(8, 3));
        assert_eq!(view.held_step(), Some(0));
    }
}
