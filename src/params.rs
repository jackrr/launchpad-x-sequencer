use crate::edit_view::{ARROW, OFF, by_velocity, dim};
use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{Cc, MAX_STEPS, Note, Step, Track, UNITS_PER_STEP};

/// The bottom pad of a column with a lock on the step.
pub const LOCKED: LedColour = LedColour::Rgb(20, 20, 20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fader {
    Velocity,
    Cc(Cc),
    /// In 1/`UNITS_PER_STEP` of a step.
    Length,
    /// Percent.
    Probability,
}

/// Left to right.
pub const FADERS: [Fader; 8] = [
    Fader::Velocity,
    Fader::Cc(Cc::Tune),
    Fader::Cc(Cc::Position),
    Fader::Cc(Cc::Density),
    Fader::Cc(Cc::Grain),
    Fader::Cc(Cc::Spray),
    Fader::Length,
    Fader::Probability,
];

const MIDI_LEVELS: [i16; 7] = [18, 36, 54, 73, 91, 109, 127];

impl Fader {
    /// What rows 2–8 set.
    pub fn levels(self) -> [i16; 7] {
        match self {
            Fader::Cc(Cc::Tune) => [-12, -7, -5, 0, 5, 7, 12],
            Fader::Velocity | Fader::Cc(_) => MIDI_LEVELS,
            Fader::Length => [2, 3, 6, 12, 24, 48, 96],
            Fader::Probability => [10, 25, 33, 50, 66, 75, 100],
        }
    }

    pub fn min(self) -> i16 {
        match self {
            Fader::Cc(Cc::Tune) => -12,
            Fader::Velocity => 1,
            Fader::Cc(_) | Fader::Probability => 0,
            Fader::Length => 1,
        }
    }

    pub fn max(self) -> i16 {
        match self {
            Fader::Cc(Cc::Tune) => 12,
            Fader::Velocity | Fader::Cc(_) => 127,
            Fader::Length => (MAX_STEPS as u16 * UNITS_PER_STEP) as i16,
            Fader::Probability => 100,
        }
    }

    pub fn nudge(self, coarse: bool) -> i16 {
        if !coarse {
            return 1;
        }
        match self {
            Fader::Cc(Cc::Tune) => 12,
            Fader::Velocity | Fader::Cc(_) => 8,
            Fader::Length => UNITS_PER_STEP as i16,
            Fader::Probability => 10,
        }
    }

    /// Where nudging starts with no value to start from.
    fn start(self) -> Option<i16> {
        match self {
            Fader::Cc(Cc::Tune) => Some(0),
            Fader::Cc(_) => Some(64),
            Fader::Velocity | Fader::Length | Fader::Probability => None,
        }
    }
}

/// What the parameter page edits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Target {
    /// The track's base values and last-entered notes.
    #[default]
    Base,
    /// The latest step drives the faders. With a `note`, velocity and length edit that note only.
    Steps { steps: Vec<usize>, note: Option<u8> },
}

/// A fader's value as shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Unset,
    /// The base value, under an unlocked step.
    Base(i16),
    Set(i16),
}

/// One page of 8 pad faders over the selected track.
#[derive(Debug, Default)]
pub struct ParamPage {
    target: Target,
    touched: Option<Fader>,
}

impl ParamPage {
    pub fn open(&mut self, target: Target) {
        self.target = target;
        self.touched = None;
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Sets the pad's level, or clears with the bottom pad. Returns a base value that changed.
    pub fn press(&mut self, track: &mut Track, pad: Pad) -> Option<Cc> {
        let fader = FADERS[usize::from(pad.col() - 1)];
        let value = match pad.row() {
            1 if self.target == Target::Base && fader == Fader::Cc(Cc::Tune) => return None,
            1 => None,
            row => Some(fader.levels()[usize::from(row - 2)]),
        };
        self.touched = Some(fader);
        self.set(track, fader, value)
    }

    /// Moves the last-touched fader up or down, clamped. Returns a base value that changed.
    pub fn nudge(&mut self, track: &mut Track, up: bool, coarse: bool) -> Option<Cc> {
        let fader = self.touched?;
        let current = match self.shown(track, fader) {
            Shown::Set(v) | Shown::Base(v) => v,
            Shown::Unset => fader.start()?,
        };
        let by = fader.nudge(coarse);
        let value = (current + if up { by } else { -by }).clamp(fader.min(), fader.max());
        self.set(track, fader, Some(value))
    }

    /// `None` clears a lock, or sets the minimum where there is no lock.
    fn set(&self, track: &mut Track, fader: Fader, value: Option<i16>) -> Option<Cc> {
        let level = value.unwrap_or(fader.min());
        match &self.target {
            Target::Base => {
                match fader {
                    Fader::Velocity => set_velocity(track.last_entered.iter_mut(), level),
                    Fader::Length => set_length(track.last_entered.iter_mut(), level),
                    Fader::Cc(cc) => {
                        track.base[cc as usize] = Some(level);
                        return Some(cc);
                    }
                    Fader::Probability => track.probability = level as u8,
                }
                None
            }
            Target::Steps { steps, note } => {
                for &i in steps {
                    let step = &mut track.edited_mut().steps[i];
                    match fader {
                        Fader::Velocity => set_velocity(notes(step, *note), level),
                        Fader::Length => set_length(notes(step, *note), level),
                        Fader::Cc(cc) => step.locks[cc as usize] = value,
                        Fader::Probability => step.probability = value.map(|v| v as u8),
                    }
                }
                None
            }
        }
    }

    pub fn shown(&self, track: &Track, fader: Fader) -> Shown {
        let set = |v: Option<i16>| v.map_or(Shown::Unset, Shown::Set);
        let loudest = |ns: &[Note]| ns.iter().map(|n| i16::from(n.velocity)).max();
        let longest = |ns: &[Note]| ns.iter().map(|n| n.length as i16).max();
        match &self.target {
            Target::Base => match fader {
                Fader::Velocity => set(loudest(&track.last_entered)),
                Fader::Length => set(longest(&track.last_entered)),
                Fader::Cc(cc) => set(track.base[cc as usize]),
                Fader::Probability => Shown::Set(i16::from(track.probability)),
            },
            Target::Steps { steps, note } => {
                let step = &track.edited().steps[*steps.last().unwrap()];
                let selected: Vec<Note> = step
                    .notes
                    .iter()
                    .filter(|n| note.is_none_or(|p| n.pitch == p))
                    .copied()
                    .collect();
                match fader {
                    Fader::Velocity => set(loudest(&selected)),
                    Fader::Length => set(longest(&selected)),
                    Fader::Cc(cc) => match (step.locks[cc as usize], track.base[cc as usize]) {
                        (Some(v), _) => Shown::Set(v),
                        (None, Some(v)) => Shown::Base(v),
                        (None, None) => Shown::Unset,
                    },
                    Fader::Probability => match step.probability {
                        Some(p) => Shown::Set(i16::from(p)),
                        None => Shown::Base(i16::from(track.probability)),
                    },
                }
            }
        }
    }

    fn is_locked(&self, track: &Track, fader: Fader) -> bool {
        let Target::Steps { steps, .. } = &self.target else {
            return false;
        };
        let step = &track.edited().steps[*steps.last().unwrap()];
        match fader {
            Fader::Cc(cc) => step.locks[cc as usize].is_some(),
            Fader::Probability => step.probability.is_some(),
            Fader::Velocity | Fader::Length => false,
        }
    }

    /// Every pad and the four arrows.
    pub fn leds(&self, track: &Track, hue: u8) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: self.colour(track, hue, pad),
            })
            .collect();
        let nudge = if self.touched.is_some() { ARROW } else { OFF };
        leds.extend(
            [
                (Button::Up, nudge),
                (Button::Down, nudge),
                (Button::Left, OFF),
                (Button::Right, OFF),
            ]
            .map(|(button, colour)| Led {
                control: Control::Button(button),
                colour,
            }),
        );
        leds
    }

    fn colour(&self, track: &Track, hue: u8, pad: Pad) -> LedColour {
        let fader = FADERS[usize::from(pad.col() - 1)];
        if pad.row() == 1 {
            return match self.target {
                Target::Base if fader == Fader::Cc(Cc::Tune) => OFF,
                Target::Base => dim(hue),
                Target::Steps { .. } if self.is_locked(track, fader) => LOCKED,
                Target::Steps { .. } => OFF,
            };
        }
        let (value, lit) = match self.shown(track, fader) {
            Shown::Unset => return OFF,
            Shown::Base(v) => (v, dim(hue)),
            Shown::Set(v) => (v, by_velocity(hue, 127)),
        };
        let levels = fader.levels();
        let i = usize::from(pad.row() - 2);
        if levels[i] > value {
            OFF
        } else if self.touched == Some(fader) && levels.get(i + 1).is_none_or(|l| *l > value) {
            LedColour::Flashing { a: hue, b: 0 }
        } else {
            lit
        }
    }
}

fn notes(step: &mut Step, note: Option<u8>) -> impl Iterator<Item = &mut Note> {
    step.notes
        .iter_mut()
        .filter(move |n| note.is_none_or(|p| n.pitch == p))
}

/// The loudest note goes to `velocity` and the rest scale with it.
fn set_velocity<'a>(notes: impl Iterator<Item = &'a mut Note>, velocity: i16) {
    let mut notes: Vec<&mut Note> = notes.collect();
    let Some(loudest) = notes.iter().map(|n| i32::from(n.velocity)).max() else {
        return;
    };
    for note in &mut notes {
        let scaled = (i32::from(note.velocity) * i32::from(velocity) + loudest / 2) / loudest;
        note.velocity = scaled.clamp(1, 127) as u8;
    }
}

fn set_length<'a>(notes: impl Iterator<Item = &'a mut Note>, length: i16) {
    for note in notes {
        note.length = length as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_view::HUES;

    const HUE: u8 = HUES[0];
    const VELOCITY: u8 = 1;
    const TUNE: u8 = 2;
    const POSITION: u8 = 3;
    const DENSITY: u8 = 4;
    const SPRAY: u8 = 6;
    const LENGTH: u8 = 7;
    const PROBABILITY: u8 = 8;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn page(target: Target) -> ParamPage {
        let mut page = ParamPage::default();
        page.open(target);
        page
    }

    fn steps(steps: &[usize]) -> Target {
        Target::Steps {
            steps: steps.to_vec(),
            note: None,
        }
    }

    fn track_with(steps: &[(usize, Vec<Note>)]) -> Track {
        let mut track = Track::new(0);
        for (i, notes) in steps {
            track.patterns[0].steps[*i] = Step::with(notes.clone());
        }
        track
    }

    fn column(page: &ParamPage, track: &Track, col: u8) -> Vec<LedColour> {
        let leds = page.leds(track, HUE);
        (1..=8)
            .map(|row| {
                leds.iter()
                    .find(|l| l.control == Control::Pad(pad(row, col)))
                    .unwrap()
                    .colour
            })
            .collect()
    }

    fn arrow(page: &ParamPage, track: &Track, button: Button) -> LedColour {
        let leds = page.leds(track, HUE);
        leds.iter()
            .find(|l| l.control == Control::Button(button))
            .unwrap()
            .colour
    }

    #[test]
    fn faders_run_velocity_tune_position_density_grain_spray_length_probability() {
        assert_eq!(
            FADERS,
            [
                Fader::Velocity,
                Fader::Cc(Cc::Tune),
                Fader::Cc(Cc::Position),
                Fader::Cc(Cc::Density),
                Fader::Cc(Cc::Grain),
                Fader::Cc(Cc::Spray),
                Fader::Length,
                Fader::Probability
            ]
        );
    }

    #[test]
    fn rows_2_to_8_set_each_faders_levels_on_the_base_page() {
        let mut track = Track::new(0);
        let mut page = page(Target::Base);
        let at = |page: &mut ParamPage, track: &mut Track, col: u8| -> Vec<Shown> {
            (2..=8)
                .map(|row| {
                    page.press(track, pad(row, col));
                    page.shown(track, FADERS[usize::from(col - 1)])
                })
                .collect()
        };
        let set = |vs: &[i16]| -> Vec<Shown> { vs.iter().map(|v| Shown::Set(*v)).collect() };
        for col in [VELOCITY, POSITION, DENSITY, 5, SPRAY] {
            assert_eq!(
                at(&mut page, &mut track, col),
                set(&[18, 36, 54, 73, 91, 109, 127]),
                "column {col}"
            );
        }
        assert_eq!(
            at(&mut page, &mut track, TUNE),
            set(&[-12, -7, -5, 0, 5, 7, 12])
        );
        assert_eq!(
            at(&mut page, &mut track, LENGTH),
            set(&[2, 3, 6, 12, 24, 48, 96]),
            "⅓ to 16 steps"
        );
        assert_eq!(
            at(&mut page, &mut track, PROBABILITY),
            set(&[10, 25, 33, 50, 66, 75, 100])
        );
    }

    #[test]
    fn base_values_go_to_the_track_and_its_last_entered_notes() {
        let mut track = Track::new(0);
        track.last_entered = vec![Note::new(60, 100), Note::new(64, 50)];
        let mut page = page(Target::Base);
        assert_eq!(page.press(&mut track, pad(4, POSITION)), Some(Cc::Position));
        assert_eq!(page.press(&mut track, pad(5, PROBABILITY)), None);
        page.press(&mut track, pad(8, LENGTH));
        page.press(&mut track, pad(5, VELOCITY));
        assert_eq!(track.base[Cc::Position as usize], Some(54));
        assert_eq!(track.probability, 50);
        assert_eq!(
            track.last_entered,
            vec![
                Note {
                    pitch: 60,
                    velocity: 73,
                    length: 96
                },
                Note {
                    pitch: 64,
                    velocity: 37,
                    length: 96
                }
            ]
        );
        assert!(track.edited().steps.iter().all(|s| *s == Step::default()));
    }

    #[test]
    fn the_base_pages_bottom_pad_is_the_minimum_except_tune_which_does_nothing() {
        let mut track = Track::new(0);
        let mut page = page(Target::Base);
        for col in [VELOCITY, POSITION, LENGTH, PROBABILITY] {
            page.press(&mut track, pad(1, col));
        }
        assert_eq!(page.press(&mut track, pad(1, TUNE)), None);
        assert_eq!(track.base, [None, Some(0), None, None, None]);
        assert_eq!(track.probability, 0);
        assert_eq!(
            track.last_entered,
            vec![Note {
                pitch: 60,
                velocity: 1,
                length: 1
            }]
        );
        assert_eq!(column(&page, &track, TUNE)[0], OFF);
        assert_eq!(column(&page, &track, POSITION)[0], dim(HUE));
    }

    #[test]
    fn a_lock_overrides_the_base_on_its_step_and_the_bottom_pad_clears_it() {
        let mut track = track_with(&[(3, vec![Note::new(60, 100)])]);
        track.base[Cc::Density as usize] = Some(20);
        let mut page = page(steps(&[3]));
        assert_eq!(page.shown(&track, Fader::Cc(Cc::Density)), Shown::Base(20));
        assert_eq!(
            page.press(&mut track, pad(8, DENSITY)),
            None,
            "not a base value"
        );
        let step = &track.edited().steps[3];
        assert_eq!(step.locks[Cc::Density as usize], Some(127));
        assert_eq!(track.cc_value(step, Cc::Density), Some(127));
        assert_eq!(
            track.cc_value(&track.edited().steps[4], Cc::Density),
            Some(20)
        );
        assert_eq!(track.base[Cc::Density as usize], Some(20));
        page.press(&mut track, pad(1, DENSITY));
        assert_eq!(track.edited().steps[3].locks, [None; 5]);
        assert_eq!(page.shown(&track, Fader::Cc(Cc::Density)), Shown::Base(20));
    }

    #[test]
    fn probability_is_locked_per_step_over_the_tracks_base() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.probability = 75;
        let mut page = page(steps(&[0]));
        assert_eq!(page.shown(&track, Fader::Probability), Shown::Base(75));
        page.press(&mut track, pad(2, PROBABILITY));
        assert_eq!(track.edited().steps[0].probability, Some(10));
        assert_eq!(track.step_probability(&track.edited().steps[0]), 10);
        assert_eq!(track.step_probability(&track.edited().steps[1]), 75);
        page.press(&mut track, pad(1, PROBABILITY));
        assert_eq!(track.edited().steps[0].probability, None);
    }

    #[test]
    fn several_steps_all_take_the_value_and_the_latest_is_shown() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)]), (5, vec![Note::new(60, 40)])]);
        let mut page = page(steps(&[5, 0]));
        assert_eq!(page.shown(&track, Fader::Velocity), Shown::Set(100));
        page.press(&mut track, pad(3, TUNE));
        page.press(&mut track, pad(2, VELOCITY));
        for i in [0, 5] {
            let step = &track.edited().steps[i];
            assert_eq!(step.locks[Cc::Tune as usize], Some(-7));
            assert_eq!(step.notes[0].velocity, 18);
        }
    }

    #[test]
    fn velocity_scales_every_note_so_the_loudest_takes_the_level() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100), Note::new(64, 50)])]);
        let mut page = page(steps(&[0]));
        page.press(&mut track, pad(8, VELOCITY));
        let v: Vec<u8> = track.edited().steps[0]
            .notes
            .iter()
            .map(|n| n.velocity)
            .collect();
        assert_eq!(v, vec![127, 64]);
        page.press(&mut track, pad(1, VELOCITY));
        let v: Vec<u8> = track.edited().steps[0]
            .notes
            .iter()
            .map(|n| n.velocity)
            .collect();
        assert_eq!(v, vec![1, 1], "bottom pad is the minimum, never below 1");
    }

    #[test]
    fn with_a_note_selected_velocity_and_length_edit_only_that_note() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100), Note::new(64, 50)])]);
        let mut page = page(Target::Steps {
            steps: vec![0],
            note: Some(64),
        });
        assert_eq!(page.shown(&track, Fader::Velocity), Shown::Set(50));
        page.press(&mut track, pad(8, VELOCITY));
        page.press(&mut track, pad(5, LENGTH));
        page.press(&mut track, pad(4, POSITION));
        let step = &track.edited().steps[0];
        assert_eq!(step.notes[0], Note::new(60, 100));
        assert_eq!(
            step.notes[1],
            Note {
                pitch: 64,
                velocity: 127,
                length: 12
            }
        );
        assert_eq!(
            step.locks[Cc::Position as usize],
            Some(54),
            "locks are per step"
        );
    }

    #[test]
    fn length_sets_every_note_on_the_step_and_its_bottom_pad_is_the_minimum() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100), Note::new(64, 50)])]);
        let mut page = page(steps(&[0]));
        page.press(&mut track, pad(3, LENGTH));
        assert!(track.edited().steps[0].notes.iter().all(|n| n.length == 3));
        page.press(&mut track, pad(1, LENGTH));
        assert!(track.edited().steps[0].notes.iter().all(|n| n.length == 1));
    }

    #[test]
    fn nudge_steps_the_last_touched_fader_finely_or_coarsely_and_clamps() {
        let mut track = Track::new(0);
        let mut page = page(Target::Base);
        assert_eq!(page.nudge(&mut track, true, false), None, "nothing touched");
        page.press(&mut track, pad(5, POSITION));
        assert_eq!(page.nudge(&mut track, true, false), Some(Cc::Position));
        assert_eq!(track.base[Cc::Position as usize], Some(74));
        page.nudge(&mut track, false, true);
        assert_eq!(track.base[Cc::Position as usize], Some(66));
        page.press(&mut track, pad(8, POSITION));
        page.nudge(&mut track, true, true);
        assert_eq!(track.base[Cc::Position as usize], Some(127), "clamped");

        let mut sizes = Vec::new();
        for col in [VELOCITY, TUNE, LENGTH, PROBABILITY] {
            page.press(&mut track, pad(5, col));
            let fader = FADERS[usize::from(col - 1)];
            let value = |p: &ParamPage, t: &Track| match p.shown(t, fader) {
                Shown::Set(v) => v,
                other => panic!("{other:?}"),
            };
            let start = value(&page, &track);
            page.nudge(&mut track, true, false);
            let fine = value(&page, &track) - start;
            page.nudge(&mut track, true, true);
            sizes.push((fine, value(&page, &track) - start - fine));
        }
        assert_eq!(
            sizes,
            vec![(1, 8), (1, 11), (1, 6), (1, 10)],
            "tune clamps at +12"
        );

        page.press(&mut track, pad(2, PROBABILITY));
        for _ in 0..3 {
            page.nudge(&mut track, false, true);
        }
        assert_eq!(track.probability, 0);
    }

    #[test]
    fn nudging_an_unlocked_step_locks_it_from_the_base_or_the_centre_when_unset() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.base[Cc::Spray as usize] = Some(30);
        let mut page = page(steps(&[0]));
        page.press(&mut track, pad(1, SPRAY));
        page.nudge(&mut track, true, false);
        assert_eq!(track.edited().steps[0].locks[Cc::Spray as usize], Some(31));
        assert_eq!(track.base[Cc::Spray as usize], Some(30));
        page.press(&mut track, pad(1, TUNE));
        page.nudge(&mut track, false, false);
        assert_eq!(track.edited().steps[0].locks[Cc::Tune as usize], Some(-1));
        page.press(&mut track, pad(1, DENSITY));
        page.nudge(&mut track, true, false);
        assert_eq!(
            track.edited().steps[0].locks[Cc::Density as usize],
            Some(65)
        );
        page.press(&mut track, pad(1, PROBABILITY));
        page.nudge(&mut track, false, false);
        assert_eq!(track.edited().steps[0].probability, Some(99));
    }

    #[test]
    fn velocity_and_length_on_an_empty_step_do_nothing() {
        let mut track = Track::new(0);
        let mut page = page(steps(&[0]));
        page.press(&mut track, pad(5, VELOCITY));
        page.nudge(&mut track, true, false);
        assert_eq!(track.edited().steps[0], Step::default());
        assert_eq!(column(&page, &track, VELOCITY)[1..], [OFF; 7]);
    }

    #[test]
    fn set_values_light_a_bright_bar_base_values_dim_and_unset_nothing() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.base[Cc::Position as usize] = Some(54);
        track.edited_mut().steps[0].locks[Cc::Spray as usize] = Some(80);
        let page = page(steps(&[0]));
        let bright = by_velocity(HUE, 127);
        assert_eq!(
            column(&page, &track, POSITION),
            vec![OFF, dim(HUE), dim(HUE), dim(HUE), OFF, OFF, OFF, OFF]
        );
        assert_eq!(
            column(&page, &track, SPRAY),
            vec![LOCKED, bright, bright, bright, bright, OFF, OFF, OFF],
            "80 lights up to 73"
        );
        assert_eq!(column(&page, &track, DENSITY), vec![OFF; 8], "unset");
        assert_eq!(
            column(&page, &track, VELOCITY),
            vec![OFF, bright, bright, bright, bright, bright, OFF, OFF],
            "100 lights up to 91; the bottom pad is never a lock"
        );
        assert_eq!(column(&page, &track, PROBABILITY)[1..], [dim(HUE); 7]);
        assert_eq!(column(&page, &track, TUNE)[0], OFF);
    }

    #[test]
    fn the_last_touched_faders_top_lit_pad_flashes_and_up_down_light_once_touched() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        let mut page = page(steps(&[0]));
        assert_eq!(arrow(&page, &track, Button::Up), OFF);
        assert_eq!(arrow(&page, &track, Button::Down), OFF);
        page.press(&mut track, pad(4, TUNE));
        let flash = LedColour::Flashing { a: HUE, b: 0 };
        let bright = by_velocity(HUE, 127);
        assert_eq!(
            column(&page, &track, TUNE),
            vec![LOCKED, bright, bright, flash, OFF, OFF, OFF, OFF]
        );
        assert_eq!(arrow(&page, &track, Button::Up), ARROW);
        assert_eq!(arrow(&page, &track, Button::Down), ARROW);
        assert_eq!(arrow(&page, &track, Button::Left), OFF);
        assert_ne!(column(&page, &track, VELOCITY)[5], flash);
        page.open(steps(&[0]));
        assert_eq!(arrow(&page, &track, Button::Up), OFF, "reopening forgets");
    }

    #[test]
    fn tune_is_cc_67_at_64_plus_5_33_per_semitone_and_the_rest_are_cc_2_to_5() {
        assert_eq!(
            Cc::ALL.map(Cc::number),
            [67, 2, 3, 4, 5],
            "tune, position, density, grain, spray"
        );
        assert_eq!(
            [-12, -7, -1, 0, 1, 5, 12].map(|s| Cc::Tune.midi(s)),
            [0, 27, 59, 64, 69, 91, 127]
        );
        assert_eq!(Cc::Position.midi(54), 54);
    }
}
