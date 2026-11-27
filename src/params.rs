use crate::edit_view::{ARROW, OFF, by_velocity, dim, pads};
use crate::guide::{Guide, note_name, step_list};
use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{
    CENTRE, Cc, MAX_STEPS, MAX_VALUE, Note, Step, Track, UNITS_PER_STEP, semitones, tune,
};
use crate::profile::Profile;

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
/// n/7 of `MAX_VALUE`.
const CC_LEVELS: [i16; 7] = [2340, 4681, 7021, 9362, 11702, 14042, 16383];
const TUNE_SEMITONES: [i16; 7] = [-12, -7, -5, 0, 5, 7, 12];

impl Fader {
    /// What rows 2–8 set.
    pub fn levels(self) -> [i16; 7] {
        match self {
            Fader::Cc(Cc::Tune) => TUNE_SEMITONES.map(tune),
            Fader::Cc(_) => CC_LEVELS,
            Fader::Velocity => MIDI_LEVELS,
            Fader::Length => [2, 3, 6, 12, 24, 48, 96],
            Fader::Probability => [10, 25, 33, 50, 66, 75, 100],
        }
    }

    pub fn min(self) -> i16 {
        match self {
            Fader::Velocity | Fader::Length => 1,
            Fader::Cc(_) | Fader::Probability => 0,
        }
    }

    pub fn max(self) -> i16 {
        match self {
            Fader::Cc(_) => MAX_VALUE,
            Fader::Velocity => 127,
            Fader::Length => (MAX_STEPS as u16 * UNITS_PER_STEP) as i16,
            Fader::Probability => 100,
        }
    }

    /// Tune nudges in semitones.
    pub fn nudge(self, coarse: bool) -> i16 {
        match (self, coarse) {
            (Fader::Cc(Cc::Tune), false) => 1,
            (Fader::Cc(Cc::Tune), true) => 12,
            (Fader::Cc(_), false) => 128,
            (Fader::Cc(_), true) => 1024,
            (_, false) => 1,
            (Fader::Velocity, true) => 8,
            (Fader::Length, true) => UNITS_PER_STEP as i16,
            (Fader::Probability, true) => 10,
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Fader::Velocity => "Vel",
            Fader::Cc(Cc::Tune) => "Tune",
            Fader::Cc(Cc::Position) => "Pos",
            Fader::Cc(Cc::Density) => "Dens",
            Fader::Cc(Cc::Grain) => "Grain",
            Fader::Cc(Cc::Spray) => "Spray",
            Fader::Length => "Len",
            Fader::Probability => "Prob",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Fader::Velocity => "Velocity",
            Fader::Cc(Cc::Tune) => "Tune",
            Fader::Cc(Cc::Position) => "Position",
            Fader::Cc(Cc::Density) => "Density",
            Fader::Cc(Cc::Grain) => "Grain",
            Fader::Cc(Cc::Spray) => "Spray",
            Fader::Length => "Length",
            Fader::Probability => "Probability",
        }
    }

    /// Tune in semitones, other CCs in percent of `MAX_VALUE`, length in steps.
    pub fn format(self, value: i16) -> String {
        match self {
            Fader::Cc(Cc::Tune) => format!("{:+}", semitones(value)),
            Fader::Cc(_) => {
                let max = i32::from(MAX_VALUE);
                format!("{}%", (i32::from(value) * 100 + max / 2) / max)
            }
            Fader::Velocity => value.to_string(),
            Fader::Length => crate::guide::steps(value.max(0) as u16),
            Fader::Probability => format!("{value}%"),
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Fader::Cc(Cc::Tune) => " st",
            Fader::Length => " steps",
            _ => "",
        }
    }

    /// Where nudging starts with no value to start from.
    fn start(self) -> Option<i16> {
        match self {
            Fader::Cc(_) => Some(CENTRE),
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
    pub fn press(&mut self, track: &mut Track, profile: &Profile, pad: Pad) -> Option<Cc> {
        let fader = FADERS[usize::from(pad.col() - 1)];
        if !is_mapped(profile, fader) {
            return None;
        }
        let value = match pad.row() {
            1 if self.target == Target::Base && fader == Fader::Cc(Cc::Tune) => return None,
            1 => None,
            row => Some(fader.levels()[usize::from(row - 2)]),
        };
        self.touched = Some(fader);
        self.set(track, fader, value)
    }

    /// Moves the last-touched fader up or down, clamped. Returns a base value that changed.
    pub fn nudge(
        &mut self,
        track: &mut Track,
        profile: &Profile,
        up: bool,
        coarse: bool,
    ) -> Option<Cc> {
        let fader = self.touched.filter(|f| is_mapped(profile, *f))?;
        let current = match self.shown(track, fader) {
            Shown::Set(v) | Shown::Base(v) => v,
            Shown::Unset => fader.start()?,
        };
        let by = if up { 1 } else { -1 } * fader.nudge(coarse);
        let value = if fader == Fader::Cc(Cc::Tune) {
            tune((semitones(current) + by).clamp(-12, 12))
        } else {
            (current + by).clamp(fader.min(), fader.max())
        };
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
    pub fn leds(&self, track: &Track, profile: &Profile, hue: u8) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: self.colour(track, profile, hue, pad),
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

    /// Names the target, labels every pad with the level it sets and the arrows with the nudge,
    /// and states each fader's value.
    pub fn guide(&self, track: &Track, profile: &Profile, shift: bool, g: &mut Guide) {
        g.mode = match &self.target {
            Target::Base => "Params: track base".to_string(),
            Target::Steps { steps, note } => {
                let mut mode = format!("Params: step {}", step_list(steps));
                if let Some(pitch) = note {
                    mode += &format!(" note {}", note_name(*pitch));
                }
                mode
            }
        };
        for pad in pads() {
            let fader = FADERS[usize::from(pad.col() - 1)];
            if !is_mapped(profile, fader) {
                continue;
            }
            let value = match (pad.row(), &self.target, fader) {
                (1, Target::Base, Fader::Cc(Cc::Tune)) => continue,
                (1, Target::Base, _) | (1, _, Fader::Velocity | Fader::Length) => {
                    fader.format(fader.min())
                }
                (1, _, _) => "clear".to_string(),
                (row, ..) => fader.format(fader.levels()[usize::from(row - 2)]),
            };
            g.label(Control::Pad(pad), fader.short(), value);
        }
        if let Some(fader) = self.touched.filter(|f| is_mapped(profile, *f)) {
            let by = fader.nudge(shift);
            let by = match fader {
                Fader::Cc(Cc::Tune) | Fader::Velocity => by.to_string(),
                Fader::Probability => format!("{by}%"),
                Fader::Cc(_) => format!("{:.1}%", f64::from(by) * 100.0 / f64::from(MAX_VALUE)),
                Fader::Length => crate::guide::steps(by as u16),
            };
            g.label(Control::Button(Button::Up), fader.short(), format!("+{by}"));
            g.label(
                Control::Button(Button::Down),
                fader.short(),
                format!("-{by}"),
            );
        }
        for fader in FADERS {
            let marker = if self.touched == Some(fader) {
                "▲▼"
            } else {
                "  "
            };
            let value = if !is_mapped(profile, fader) {
                "not mapped".to_string()
            } else {
                match self.shown(track, fader) {
                    Shown::Unset => "unset".to_string(),
                    Shown::Base(v) => format!("{}{} (base)", fader.format(v), fader.unit()),
                    Shown::Set(v) if self.is_locked(track, fader) => {
                        format!("{}{} (locked)", fader.format(v), fader.unit())
                    }
                    Shown::Set(v) => format!("{}{}", fader.format(v), fader.unit()),
                }
            };
            g.status(format!("{marker} {:<11} {value}", fader.name()));
        }
    }

    fn colour(&self, track: &Track, profile: &Profile, hue: u8, pad: Pad) -> LedColour {
        let fader = FADERS[usize::from(pad.col() - 1)];
        if !is_mapped(profile, fader) {
            return OFF;
        }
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

fn is_mapped(profile: &Profile, fader: Fader) -> bool {
    match fader {
        Fader::Cc(cc) => profile.mapping(cc).is_some(),
        Fader::Velocity | Fader::Length | Fader::Probability => true,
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

    fn gr1() -> Profile {
        Profile::gr1()
    }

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
        let leds = page.leds(track, &gr1(), HUE);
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
        let leds = page.leds(track, &gr1(), HUE);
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
                    page.press(track, &gr1(), pad(row, col));
                    page.shown(track, FADERS[usize::from(col - 1)])
                })
                .collect()
        };
        let set = |vs: &[i16]| -> Vec<Shown> { vs.iter().map(|v| Shown::Set(*v)).collect() };
        assert_eq!(
            at(&mut page, &mut track, VELOCITY),
            set(&[18, 36, 54, 73, 91, 109, 127])
        );
        for col in [POSITION, DENSITY, 5, SPRAY] {
            assert_eq!(
                at(&mut page, &mut track, col),
                set(&[2340, 4681, 7021, 9362, 11702, 14042, 16383]),
                "column {col}: n/7 of 14 bits"
            );
        }
        assert_eq!(
            at(&mut page, &mut track, TUNE),
            set(&[-12, -7, -5, 0, 5, 7, 12].map(tune))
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
        assert_eq!(
            page.press(&mut track, &gr1(), pad(4, POSITION)),
            Some(Cc::Position)
        );
        assert_eq!(page.press(&mut track, &gr1(), pad(5, PROBABILITY)), None);
        page.press(&mut track, &gr1(), pad(8, LENGTH));
        page.press(&mut track, &gr1(), pad(5, VELOCITY));
        assert_eq!(track.base[Cc::Position as usize], Some(7021));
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
            page.press(&mut track, &gr1(), pad(1, col));
        }
        assert_eq!(page.press(&mut track, &gr1(), pad(1, TUNE)), None);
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
            page.press(&mut track, &gr1(), pad(8, DENSITY)),
            None,
            "not a base value"
        );
        let step = &track.edited().steps[3];
        assert_eq!(step.locks[Cc::Density as usize], Some(16383));
        assert_eq!(track.cc_value(step, Cc::Density), Some(16383));
        assert_eq!(
            track.cc_value(&track.edited().steps[4], Cc::Density),
            Some(20)
        );
        assert_eq!(track.base[Cc::Density as usize], Some(20));
        page.press(&mut track, &gr1(), pad(1, DENSITY));
        assert_eq!(track.edited().steps[3].locks, [None; 5]);
        assert_eq!(page.shown(&track, Fader::Cc(Cc::Density)), Shown::Base(20));
    }

    #[test]
    fn probability_is_locked_per_step_over_the_tracks_base() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.probability = 75;
        let mut page = page(steps(&[0]));
        assert_eq!(page.shown(&track, Fader::Probability), Shown::Base(75));
        page.press(&mut track, &gr1(), pad(2, PROBABILITY));
        assert_eq!(track.edited().steps[0].probability, Some(10));
        assert_eq!(track.step_probability(&track.edited().steps[0]), 10);
        assert_eq!(track.step_probability(&track.edited().steps[1]), 75);
        page.press(&mut track, &gr1(), pad(1, PROBABILITY));
        assert_eq!(track.edited().steps[0].probability, None);
    }

    #[test]
    fn several_steps_all_take_the_value_and_the_latest_is_shown() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)]), (5, vec![Note::new(60, 40)])]);
        let mut page = page(steps(&[5, 0]));
        assert_eq!(page.shown(&track, Fader::Velocity), Shown::Set(100));
        page.press(&mut track, &gr1(), pad(3, TUNE));
        page.press(&mut track, &gr1(), pad(2, VELOCITY));
        for i in [0, 5] {
            let step = &track.edited().steps[i];
            assert_eq!(step.locks[Cc::Tune as usize], Some(tune(-7)));
            assert_eq!(step.notes[0].velocity, 18);
        }
    }

    #[test]
    fn velocity_scales_every_note_so_the_loudest_takes_the_level() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100), Note::new(64, 50)])]);
        let mut page = page(steps(&[0]));
        page.press(&mut track, &gr1(), pad(8, VELOCITY));
        let v: Vec<u8> = track.edited().steps[0]
            .notes
            .iter()
            .map(|n| n.velocity)
            .collect();
        assert_eq!(v, vec![127, 64]);
        page.press(&mut track, &gr1(), pad(1, VELOCITY));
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
        page.press(&mut track, &gr1(), pad(8, VELOCITY));
        page.press(&mut track, &gr1(), pad(5, LENGTH));
        page.press(&mut track, &gr1(), pad(4, POSITION));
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
            Some(7021),
            "locks are per step"
        );
    }

    #[test]
    fn length_sets_every_note_on_the_step_and_its_bottom_pad_is_the_minimum() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100), Note::new(64, 50)])]);
        let mut page = page(steps(&[0]));
        page.press(&mut track, &gr1(), pad(3, LENGTH));
        assert!(track.edited().steps[0].notes.iter().all(|n| n.length == 3));
        page.press(&mut track, &gr1(), pad(1, LENGTH));
        assert!(track.edited().steps[0].notes.iter().all(|n| n.length == 1));
    }

    #[test]
    fn nudge_steps_the_last_touched_fader_finely_or_coarsely_and_clamps() {
        let mut track = Track::new(0);
        let mut page = page(Target::Base);
        assert_eq!(
            page.nudge(&mut track, &gr1(), true, false),
            None,
            "nothing touched"
        );
        page.press(&mut track, &gr1(), pad(5, POSITION));
        assert_eq!(
            page.nudge(&mut track, &gr1(), true, false),
            Some(Cc::Position)
        );
        assert_eq!(track.base[Cc::Position as usize], Some(9362 + 128));
        page.nudge(&mut track, &gr1(), false, true);
        assert_eq!(track.base[Cc::Position as usize], Some(9362 + 128 - 1024));
        page.press(&mut track, &gr1(), pad(8, POSITION));
        page.nudge(&mut track, &gr1(), true, true);
        assert_eq!(track.base[Cc::Position as usize], Some(16383), "clamped");

        page.press(&mut track, &gr1(), pad(5, TUNE));
        page.nudge(&mut track, &gr1(), true, false);
        assert_eq!(track.base[Cc::Tune as usize], Some(tune(1)));
        page.nudge(&mut track, &gr1(), true, true);
        assert_eq!(track.base[Cc::Tune as usize], Some(tune(12)), "clamped");
        page.nudge(&mut track, &gr1(), false, true);
        assert_eq!(track.base[Cc::Tune as usize], Some(tune(0)));

        let mut sizes = Vec::new();
        for col in [VELOCITY, LENGTH, PROBABILITY] {
            page.press(&mut track, &gr1(), pad(5, col));
            let fader = FADERS[usize::from(col - 1)];
            let value = |p: &ParamPage, t: &Track| match p.shown(t, fader) {
                Shown::Set(v) => v,
                other => panic!("{other:?}"),
            };
            let start = value(&page, &track);
            page.nudge(&mut track, &gr1(), true, false);
            let fine = value(&page, &track) - start;
            page.nudge(&mut track, &gr1(), true, true);
            sizes.push((fine, value(&page, &track) - start - fine));
        }
        assert_eq!(sizes, vec![(1, 8), (1, 6), (1, 10)]);

        page.press(&mut track, &gr1(), pad(2, PROBABILITY));
        for _ in 0..3 {
            page.nudge(&mut track, &gr1(), false, true);
        }
        assert_eq!(track.probability, 0);
    }

    #[test]
    fn nudging_an_unlocked_step_locks_it_from_the_base_or_the_centre_when_unset() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.base[Cc::Spray as usize] = Some(30);
        let mut page = page(steps(&[0]));
        page.press(&mut track, &gr1(), pad(1, SPRAY));
        page.nudge(&mut track, &gr1(), true, false);
        assert_eq!(track.edited().steps[0].locks[Cc::Spray as usize], Some(158));
        assert_eq!(track.base[Cc::Spray as usize], Some(30));
        page.press(&mut track, &gr1(), pad(1, TUNE));
        page.nudge(&mut track, &gr1(), false, false);
        assert_eq!(
            track.edited().steps[0].locks[Cc::Tune as usize],
            Some(tune(-1))
        );
        page.press(&mut track, &gr1(), pad(1, DENSITY));
        page.nudge(&mut track, &gr1(), true, false);
        assert_eq!(
            track.edited().steps[0].locks[Cc::Density as usize],
            Some(8320)
        );
        page.press(&mut track, &gr1(), pad(1, PROBABILITY));
        page.nudge(&mut track, &gr1(), false, false);
        assert_eq!(track.edited().steps[0].probability, Some(99));
    }

    #[test]
    fn velocity_and_length_on_an_empty_step_do_nothing() {
        let mut track = Track::new(0);
        let mut page = page(steps(&[0]));
        page.press(&mut track, &gr1(), pad(5, VELOCITY));
        page.nudge(&mut track, &gr1(), true, false);
        assert_eq!(track.edited().steps[0], Step::default());
        assert_eq!(column(&page, &track, VELOCITY)[1..], [OFF; 7]);
    }

    #[test]
    fn set_values_light_a_bright_bar_base_values_dim_and_unset_nothing() {
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.base[Cc::Position as usize] = Some(7021);
        track.edited_mut().steps[0].locks[Cc::Spray as usize] = Some(9500);
        let page = page(steps(&[0]));
        let bright = by_velocity(HUE, 127);
        assert_eq!(
            column(&page, &track, POSITION),
            vec![OFF, dim(HUE), dim(HUE), dim(HUE), OFF, OFF, OFF, OFF]
        );
        assert_eq!(
            column(&page, &track, SPRAY),
            vec![LOCKED, bright, bright, bright, bright, OFF, OFF, OFF],
            "9500 lights up to 9362"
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
        page.press(&mut track, &gr1(), pad(4, TUNE));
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
    fn nudging_tune_snaps_to_the_nearest_semitone() {
        let mut track = Track::new(0);
        let mut page = page(Target::Base);
        page.press(&mut track, &gr1(), pad(5, TUNE));
        track.base[Cc::Tune as usize] = Some(tune(2) + 200);
        page.nudge(&mut track, &gr1(), false, false);
        assert_eq!(track.base[Cc::Tune as usize], Some(tune(1)));
    }

    #[test]
    fn a_fader_the_profile_leaves_out_is_dark_and_ignored() {
        let profile = Profile::parse("name = \"x\"\nposition = { cc = 1 }").unwrap();
        let mut track = track_with(&[(0, vec![Note::new(60, 100)])]);
        track.base[Cc::Density as usize] = Some(7021);
        let mut page = page(Target::Base);
        assert_eq!(page.press(&mut track, &profile, pad(5, DENSITY)), None);
        assert_eq!(page.nudge(&mut track, &profile, true, false), None);
        assert_eq!(track.base[Cc::Density as usize], Some(7021));
        let leds = page.leds(&track, &profile, HUE);
        for col in [TUNE, DENSITY, 5, SPRAY] {
            for row in 1..=8 {
                let led = leds
                    .iter()
                    .find(|l| l.control == Control::Pad(pad(row, col)));
                assert_eq!(led.unwrap().colour, OFF, "({row}, {col})");
            }
        }
        page.press(&mut track, &profile, pad(5, POSITION));
        page.press(&mut track, &profile, pad(5, DENSITY));
        assert_eq!(
            page.nudge(&mut track, &profile, true, false),
            Some(Cc::Position),
            "still nudges the last mapped fader"
        );
    }
}
