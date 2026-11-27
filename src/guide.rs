use std::collections::HashMap;

use crate::launchpad::{Control, LedColour};
use crate::model::{Note, Scale, StepLength, UNITS_PER_STEP};

/// What the Launchpad shows and what each control would do, for the TUI to draw.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Guide {
    pub mode: String,
    /// Selected state, one fact per line.
    pub status: Vec<String>,
    pub labels: HashMap<Control, Label>,
    pub leds: HashMap<Control, LedColour>,
}

/// A control's action or meaning, and the value it sets or shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub value: String,
}

impl Guide {
    pub fn label(&mut self, control: Control, name: impl Into<String>, value: impl Into<String>) {
        self.labels.insert(
            control,
            Label {
                name: name.into(),
                value: value.into(),
            },
        );
    }

    pub fn status(&mut self, line: impl Into<String>) {
        self.status.push(line.into());
    }

    /// `None` for an unlabelled control.
    pub fn get(&self, control: Control) -> Option<&Label> {
        self.labels.get(&control)
    }
}

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// C3 = 60.
pub fn note_name(note: u8) -> String {
    format!("{}{}", NAMES[note as usize % 12], note as i32 / 12 - 2)
}

pub fn root_name(root: u8) -> &'static str {
    NAMES[root as usize % 12]
}

pub fn step_length_name(length: StepLength) -> &'static str {
    match length {
        StepLength::ThirtySecondTriplet => "1/32T",
        StepLength::ThirtySecond => "1/32",
        StepLength::SixteenthTriplet => "1/16T",
        StepLength::Sixteenth => "1/16",
        StepLength::EighthTriplet => "1/8T",
        StepLength::Eighth => "1/8",
        StepLength::QuarterTriplet => "1/4T",
        StepLength::Quarter => "1/4",
    }
}

pub fn scale_name(scale: Scale) -> &'static str {
    match scale {
        Scale::Major => "major",
        Scale::NaturalMinor => "natural minor",
        Scale::Dorian => "dorian",
        Scale::Phrygian => "phrygian",
        Scale::Lydian => "lydian",
        Scale::Mixolydian => "mixolydian",
        Scale::Locrian => "locrian",
        Scale::HarmonicMinor => "harmonic minor",
        Scale::MelodicMinor => "melodic minor",
        Scale::MajorPentatonic => "major pentatonic",
        Scale::MinorPentatonic => "minor pentatonic",
        Scale::Blues => "blues",
        Scale::WholeTone => "whole tone",
        Scale::Chromatic => "chromatic",
    }
}

/// At most 7 characters, to fit a pad.
pub fn scale_short(scale: Scale) -> &'static str {
    match scale {
        Scale::Major => "Major",
        Scale::NaturalMinor => "Minor",
        Scale::Dorian => "Dorian",
        Scale::Phrygian => "Phryg",
        Scale::Lydian => "Lydian",
        Scale::Mixolydian => "Mixo",
        Scale::Locrian => "Locrian",
        Scale::HarmonicMinor => "HarmMin",
        Scale::MelodicMinor => "MelMin",
        Scale::MajorPentatonic => "MajPent",
        Scale::MinorPentatonic => "MinPent",
        Scale::Blues => "Blues",
        Scale::WholeTone => "Whole",
        Scale::Chromatic => "Chrom",
    }
}

/// A note length in steps, e.g. "1/3" or "2".
pub fn steps(units: u16) -> String {
    let per = UNITS_PER_STEP;
    if units.is_multiple_of(per) {
        return (units / per).to_string();
    }
    let gcd = (1..=units.min(per))
        .rev()
        .find(|d| units.is_multiple_of(*d) && per.is_multiple_of(*d))
        .unwrap_or(1);
    format!("{}/{}", units / gcd, per / gcd)
}

/// The lowest note, "+n" for the others, in brackets if the step is off. Empty for no notes.
pub fn chord(notes: &[Note], active: bool) -> String {
    let Some(lowest) = notes.iter().map(|n| n.pitch).min() else {
        return String::new();
    };
    let mut text = note_name(lowest);
    if notes.len() > 1 {
        text += &format!("+{}", notes.len() - 1);
    }
    if active { text } else { format!("({text})") }
}

/// e.g. "C3 v100 len 1, E3 v90 len 1/2"
pub fn describe_notes(notes: &[Note]) -> String {
    if notes.is_empty() {
        return "none".to_string();
    }
    notes
        .iter()
        .map(|n| {
            format!(
                "{} v{} len {}",
                note_name(n.pitch),
                n.velocity,
                steps(n.length)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// e.g. "3, 5, 9"
pub fn step_list(steps: &[usize]) -> String {
    steps
        .iter()
        .map(|s| (s + 1).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_put_c3_at_60() {
        assert_eq!(note_name(60), "C3");
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(127), "G8");
    }

    #[test]
    fn lengths_read_in_steps() {
        assert_eq!(steps(6), "1");
        assert_eq!(steps(96), "16");
        assert_eq!(steps(2), "1/3");
        assert_eq!(steps(3), "1/2");
        assert_eq!(steps(9), "3/2");
        assert_eq!(steps(1), "1/6");
    }

    #[test]
    fn chords_show_the_lowest_note_and_how_many_more() {
        let n = |p| Note::new(p, 100);
        assert_eq!(chord(&[], true), "");
        assert_eq!(chord(&[n(64)], true), "E3");
        assert_eq!(chord(&[n(64), n(60), n(67)], true), "C3+2");
        assert_eq!(chord(&[n(61), n(64)], false), "(C#3+1)");
    }

    #[test]
    fn scale_short_names_fit_a_pad() {
        for scale in Scale::ALL {
            assert!(scale_short(scale).chars().count() <= 7, "{scale:?}");
        }
    }

    #[test]
    fn notes_and_steps_are_described() {
        let mut short = Note::new(64, 90);
        short.length = 3;
        assert_eq!(
            describe_notes(&[Note::new(60, 100), short]),
            "C3 v100 len 1, E3 v90 len 1/2"
        );
        assert_eq!(describe_notes(&[]), "none");
        assert_eq!(step_list(&[2, 4, 8]), "3, 5, 9");
    }
}
