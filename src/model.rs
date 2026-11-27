use serde::{Deserialize, Serialize};

use crate::clock::{PPQN, Tick};

pub const TRACKS: usize = 8;
pub const PATTERNS: usize = 8;
pub const MAX_STEPS: usize = 64;
/// Note lengths are in 1/`UNITS_PER_STEP` of a step.
pub const UNITS_PER_STEP: u16 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub pitch: u8,
    pub velocity: u8,
    /// In 1/`UNITS_PER_STEP` of a step.
    pub length: u16,
}

impl Note {
    /// A note one step long.
    pub fn new(pitch: u8, velocity: u8) -> Note {
        Note {
            pitch,
            velocity,
            length: UNITS_PER_STEP,
        }
    }

    /// Length in ticks, to the nearest tick and at least 1.
    pub fn ticks(&self, step_length: StepLength) -> Tick {
        let units = Tick::from(self.length) * step_length.ticks();
        let per_step = Tick::from(UNITS_PER_STEP);
        ((units + per_step / 2) / per_step).max(1)
    }
}

/// CC values are 14-bit, 0 to `MAX_VALUE`.
pub const MAX_VALUE: i16 = 16383;
pub const CENTRE: i16 = 8192;

/// A parameter sent as a CC or NRPN before a step's notes, as the instrument profile maps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cc {
    /// ±1 octave about `CENTRE`.
    Tune,
    Position,
    Density,
    Grain,
    Spray,
    /// Patch volume.
    Volume,
    PanSpray,
}

impl Cc {
    pub const ALL: [Cc; 7] = [
        Cc::Tune,
        Cc::Position,
        Cc::Density,
        Cc::Grain,
        Cc::Spray,
        Cc::Volume,
        Cc::PanSpray,
    ];
}

/// The tune value for `semitones`, −12 to +12.
pub fn tune(semitones: i16) -> i16 {
    let offset = (f64::from(semitones) * f64::from(CENTRE) / 12.0).round() as i16;
    (CENTRE + offset).clamp(0, MAX_VALUE)
}

/// The nearest semitone to a tune value.
pub fn semitones(tune: i16) -> i16 {
    (f64::from(tune - CENTRE) * 12.0 / f64::from(CENTRE)).round() as i16
}

/// A value per `Cc`, indexed by `Cc as usize`.
pub type CcValues = [Option<i16>; Cc::ALL.len()];

/// Inactive steps keep their notes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Step {
    pub active: bool,
    pub notes: Vec<Note>,
    /// Override the track's base values on this step only.
    pub locks: CcValues,
    /// Percent; `None` uses the track's.
    pub probability: Option<u8>,
}

impl Step {
    pub fn with(notes: Vec<Note>) -> Step {
        Step {
            active: true,
            notes,
            ..Step::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub steps: Vec<Step>,
}

impl Default for Pattern {
    fn default() -> Self {
        Pattern {
            steps: vec![Step::default(); MAX_STEPS],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepLength {
    ThirtySecondTriplet,
    ThirtySecond,
    SixteenthTriplet,
    Sixteenth,
    EighthTriplet,
    Eighth,
    QuarterTriplet,
    Quarter,
}

impl StepLength {
    /// Shortest to longest.
    pub const ALL: [StepLength; 8] = [
        StepLength::ThirtySecondTriplet,
        StepLength::ThirtySecond,
        StepLength::SixteenthTriplet,
        StepLength::Sixteenth,
        StepLength::EighthTriplet,
        StepLength::Eighth,
        StepLength::QuarterTriplet,
        StepLength::Quarter,
    ];

    pub fn ticks(self) -> Tick {
        match self {
            StepLength::ThirtySecondTriplet => PPQN / 12,
            StepLength::ThirtySecond => PPQN / 8,
            StepLength::SixteenthTriplet => PPQN / 6,
            StepLength::Sixteenth => PPQN / 4,
            StepLength::EighthTriplet => PPQN / 3,
            StepLength::Eighth => PPQN / 2,
            StepLength::QuarterTriplet => PPQN * 2 / 3,
            StepLength::Quarter => PPQN,
        }
    }

    /// How late each even-numbered step plays at `swing` percent.
    pub fn swing_delay(self, swing: u8) -> Tick {
        let extra = Tick::from(swing.saturating_sub(50));
        (extra * self.ticks() + 25) / 50
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    Major,
    NaturalMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Locrian,
    HarmonicMinor,
    MelodicMinor,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
    WholeTone,
    Chromatic,
}

impl Scale {
    pub const ALL: [Scale; 14] = [
        Scale::Major,
        Scale::NaturalMinor,
        Scale::Dorian,
        Scale::Phrygian,
        Scale::Lydian,
        Scale::Mixolydian,
        Scale::Locrian,
        Scale::HarmonicMinor,
        Scale::MelodicMinor,
        Scale::MajorPentatonic,
        Scale::MinorPentatonic,
        Scale::Blues,
        Scale::WholeTone,
        Scale::Chromatic,
    ];

    /// Semitones above the root of each degree in one octave.
    pub fn intervals(self) -> &'static [u8] {
        match self {
            Scale::Major => &[0, 2, 4, 5, 7, 9, 11],
            Scale::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            Scale::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Scale::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Scale::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Scale::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Scale::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            Scale::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Scale::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Scale::MajorPentatonic => &[0, 2, 4, 7, 9],
            Scale::MinorPentatonic => &[0, 3, 5, 7, 10],
            Scale::Blues => &[0, 3, 5, 6, 7, 10],
            Scale::WholeTone => &[0, 2, 4, 6, 8, 10],
            Scale::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }

    /// Degrees between keyboard rows: about a fourth.
    pub fn row_degrees(self) -> usize {
        match self.intervals().len() {
            7 => 3,
            12 => 5,
            _ => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// Index into the instrument ports.
    pub port: usize,
    /// 0–15.
    pub channel: u8,
    /// 1–`MAX_STEPS`.
    pub length: usize,
    pub step_length: StepLength,
    pub scale: Scale,
    /// Pitch class 0–11; 0 is C.
    pub root: u8,
    pub patterns: Vec<Pattern>,
    /// Index into `patterns` of the playing pattern.
    pub pattern: usize,
    /// Switches in at the next bar while playing.
    pub queued: Option<usize>,
    /// What tapping an empty step enters.
    pub last_entered: Vec<Note>,
    /// Silences playback only.
    pub muted: bool,
    /// Unset values are never sent.
    pub base: CcValues,
    /// Percent chance each step plays, unless locked.
    pub probability: u8,
}

impl Track {
    pub fn new(channel: u8) -> Track {
        Track {
            port: 0,
            channel,
            length: 16,
            step_length: StepLength::Sixteenth,
            scale: Scale::Major,
            root: 0,
            patterns: vec![Pattern::default(); PATTERNS],
            pattern: 0,
            queued: None,
            last_entered: vec![Note::new(60, 100)],
            muted: false,
            base: CcValues::default(),
            probability: 100,
        }
    }

    /// The step's lock, or else the base value.
    pub fn cc_value(&self, step: &Step, cc: Cc) -> Option<i16> {
        step.locks[cc as usize].or(self.base[cc as usize])
    }

    pub fn step_probability(&self, step: &Step) -> u8 {
        step.probability.unwrap_or(self.probability)
    }

    /// Index of the queued pattern, or else the playing one.
    pub fn edited_index(&self) -> usize {
        self.queued.unwrap_or(self.pattern)
    }

    pub fn edited(&self) -> &Pattern {
        &self.patterns[self.edited_index()]
    }

    pub fn edited_mut(&mut self) -> &mut Pattern {
        let i = self.edited_index();
        &mut self.patterns[i]
    }

    /// Queuing the playing pattern cancels the queue.
    pub fn queue(&mut self, pattern: usize) {
        self.queued = (pattern != self.pattern).then_some(pattern);
    }

    pub fn switch_queued(&mut self) {
        if let Some(queued) = self.queued.take() {
            self.pattern = queued;
        }
    }

    /// Takes `other`'s patterns and settings, keeping its own destination, mute and playing and
    /// queued patterns.
    pub fn copy_from(&mut self, other: &Track) {
        *self = Track {
            port: self.port,
            channel: self.channel,
            pattern: self.pattern,
            queued: self.queued,
            muted: self.muted,
            ..other.clone()
        };
    }

    /// Resets to a new track, as if an empty track were copied onto it.
    pub fn clear(&mut self) {
        self.copy_from(&Track::new(self.channel));
    }

    /// Any step up to the track length holds notes, active or not.
    pub fn has_notes(&self, pattern: usize) -> bool {
        self.patterns[pattern].steps[..self.length]
            .iter()
            .any(|s| !s.notes.is_empty())
    }

    /// The step playing at `position` ticks since play.
    pub fn playhead(&self, position: Tick) -> usize {
        (position / self.step_length.ticks()) as usize % self.length
    }

    /// The step of the playing pattern starting exactly at `position`, if any, with
    /// even-numbered steps delayed by `swing` percent.
    pub fn step_starting(&self, position: Tick, swing: u8) -> Option<&Step> {
        let index = self.playhead(position);
        (position % self.step_length.ticks() == self.swing_delay(index, swing))
            .then(|| &self.patterns[self.pattern].steps[index])
    }

    fn swing_delay(&self, index: usize, swing: u8) -> Tick {
        if index % 2 == 1 {
            self.step_length.swing_delay(swing)
        } else {
            0
        }
    }

    /// Notes of the edited pattern's active steps still sounding at `position`, with their step.
    pub fn sounding(&self, position: Tick, swing: u8) -> Vec<(usize, Note)> {
        let step_ticks = self.step_length.ticks();
        let loop_ticks = step_ticks * self.length as Tick;
        let mut sounding = Vec::new();
        for (i, step) in self.edited().steps[..self.length].iter().enumerate() {
            let start = i as Tick * step_ticks + self.swing_delay(i, swing);
            if !step.active || position < start {
                continue;
            }
            let elapsed = (position - start) % loop_ticks;
            sounding.extend(
                step.notes
                    .iter()
                    .filter(|n| elapsed < n.ticks(self.step_length))
                    .map(|n| (i, *n)),
            );
        }
        sounding
    }
}

pub const MIN_BPM: u16 = 40;
pub const MAX_BPM: u16 = 199;
pub const MIN_SWING: u8 = 50;
pub const MAX_SWING: u8 = 75;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub tracks: Vec<Track>,
    /// `MIN_BPM`–`MAX_BPM`.
    pub bpm: u16,
    /// Percent of each pair of steps the first takes, `MIN_SWING`–`MAX_SWING`.
    pub swing: u8,
}

impl Default for Project {
    /// Track n on channel n, at 120 BPM without swing.
    fn default() -> Self {
        Project {
            tracks: (0..TRACKS as u8).map(Track::new).collect(),
            bpm: 120,
            swing: MIN_SWING,
        }
    }
}

impl Project {
    /// Track 1 plays an 8-step C major arpeggio ending in a rest; track 2 a 6-step bass line in 1/8.
    pub fn demo() -> Project {
        let mut project = Project::default();
        let track = &mut project.tracks[0];
        track.length = 8;
        for (step, pitch) in track.patterns[0].steps.iter_mut().zip(ARPEGGIO) {
            *step = Step::with(vec![Note::new(pitch, 100)]);
        }
        let bass = &mut project.tracks[1];
        bass.length = 6;
        bass.step_length = StepLength::Eighth;
        for (step, pitch) in bass.patterns[0].steps.iter_mut().zip(BASS) {
            *step = Step::with(vec![Note::new(pitch, 90)]);
        }
        project
    }
}

/// C3 E3 G3 C4 G3 E3 C3; step 8 rests.
const ARPEGGIO: [u8; 7] = [60, 64, 67, 72, 67, 64, 60];
/// C2 C2 G2 C2 E2 G2.
const BASS: [u8; 6] = [48, 48, 55, 48, 52, 55];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_has_8_tracks_of_8_patterns_of_64_empty_steps() {
        let project = Project::default();
        assert_eq!((project.bpm, project.swing), (120, 50));
        assert_eq!(project.tracks.len(), 8);
        for (i, track) in project.tracks.iter().enumerate() {
            assert_eq!(track.channel as usize, i);
            assert_eq!(track.patterns.len(), 8);
            assert_eq!(track.pattern, 0);
            for pattern in &track.patterns {
                assert_eq!(pattern.steps.len(), 64);
                assert!(pattern.steps.iter().all(|s| *s == Step::default()));
            }
        }
    }

    #[test]
    fn tracks_default_to_16_sixteenth_steps_in_c_major() {
        let track = Track::new(0);
        assert_eq!(track.length, 16);
        assert_eq!(track.step_length, StepLength::Sixteenth);
        assert_eq!(track.scale, Scale::Major);
        assert_eq!(track.root, 0);
        assert_eq!(track.last_entered, vec![Note::new(60, 100)], "C3");
        assert!(!track.muted);
    }

    #[test]
    fn tune_is_centre_8192_plus_682_67_per_semitone() {
        assert_eq!(
            [-12, -7, -1, 0, 1, 7, 12].map(tune),
            [0, 3413, 7509, 8192, 8875, 12971, 16383]
        );
        for s in -12..=12 {
            assert_eq!(semitones(tune(s)), s);
        }
        assert_eq!(semitones(8192 + 341), 0);
        assert_eq!(semitones(8192 + 342), 1);
    }

    #[test]
    fn major_scale_intervals() {
        assert_eq!(Scale::Major.intervals(), &[0, 2, 4, 5, 7, 9, 11]);
    }

    #[test]
    fn every_scale_starts_on_the_root_and_rises_within_an_octave() {
        for scale in Scale::ALL {
            let i = scale.intervals();
            assert_eq!(i[0], 0, "{scale:?}");
            assert!(i.windows(2).all(|w| w[0] < w[1]), "{scale:?}");
            assert!(*i.last().unwrap() < 12, "{scale:?}");
        }
        assert_eq!(Scale::Dorian.intervals(), &[0, 2, 3, 5, 7, 9, 10]);
        assert_eq!(Scale::Blues.intervals(), &[0, 3, 5, 6, 7, 10]);
    }

    #[test]
    fn keyboard_rows_are_about_a_fourth_apart_in_every_scale() {
        for scale in Scale::ALL {
            let semitones = scale.intervals()[scale.row_degrees()];
            assert!((4..=6).contains(&semitones), "{scale:?}: {semitones}");
        }
        assert_eq!(Scale::Major.row_degrees(), 3);
        assert_eq!(Scale::MinorPentatonic.row_degrees(), 2);
        assert_eq!(Scale::WholeTone.row_degrees(), 2);
        assert_eq!(Scale::Chromatic.row_degrees(), 5);
    }

    #[test]
    fn steps_hold_several_notes_each_with_velocity_and_length() {
        let step = Step::with(vec![
            Note::new(60, 100),
            Note {
                pitch: 64,
                velocity: 30,
                length: 18,
            },
        ]);
        assert!(step.active);
        assert_eq!(step.notes[0].length, 6);
        assert_eq!(step.notes[1].velocity, 30);
    }

    #[test]
    fn step_lengths_span_1_32_triplet_to_1_4() {
        let ticks: Vec<_> = StepLength::ALL.map(StepLength::ticks).into();
        assert_eq!(ticks, vec![8, 12, 16, 24, 32, 48, 64, 96]);
    }

    #[test]
    fn note_length_scales_with_step_length_rounding_to_a_tick() {
        let one_step = Note::new(60, 100);
        assert_eq!(one_step.ticks(StepLength::Sixteenth), 24);
        assert_eq!(one_step.ticks(StepLength::Quarter), 96);
        assert_eq!(one_step.ticks(StepLength::ThirtySecond), 12);
        let note = |length| Note {
            pitch: 60,
            velocity: 100,
            length,
        };
        assert_eq!(note(1).ticks(StepLength::Sixteenth), 4);
        assert_eq!(note(13).ticks(StepLength::Eighth), 104);
        assert_eq!(note(5).ticks(StepLength::SixteenthTriplet), 13, "13.33");
        assert_eq!(note(4).ticks(StepLength::ThirtySecondTriplet), 5, "5.33");
        assert_eq!(note(5).ticks(StepLength::ThirtySecondTriplet), 7, "6.67");
        assert_eq!(note(0).ticks(StepLength::Quarter), 1, "never below 1");
    }

    #[test]
    fn playhead_advances_each_step_and_wraps_at_track_length() {
        let mut track = Track::new(0);
        track.length = 8;
        assert_eq!(track.playhead(0), 0);
        assert_eq!(track.playhead(23), 0);
        assert_eq!(track.playhead(24), 1);
        assert_eq!(track.playhead(191), 7);
        assert_eq!(track.playhead(192), 0);
        track.step_length = StepLength::Eighth;
        assert_eq!(track.playhead(191), 3);
    }

    #[test]
    fn steps_start_only_on_step_boundaries() {
        let project = Project::demo();
        let track = &project.tracks[0];
        assert_eq!(track.step_starting(0, 50).unwrap().notes[0].pitch, 60);
        assert!(track.step_starting(1, 50).is_none());
        assert_eq!(track.step_starting(72, 50).unwrap().notes[0].pitch, 72);
        assert_eq!(track.step_starting(192, 50).unwrap().notes[0].pitch, 60);
    }

    #[test]
    fn swing_delay_is_a_share_of_the_step_rounded_to_a_tick() {
        let delays = [50, 54, 57, 61, 64, 68, 71, 75].map(|s| StepLength::Sixteenth.swing_delay(s));
        assert_eq!(delays, [0, 2, 3, 5, 7, 9, 10, 12]);
        assert_eq!(StepLength::Eighth.swing_delay(75), 24);
        assert_eq!(StepLength::SixteenthTriplet.swing_delay(75), 8);
        assert_eq!(StepLength::Quarter.swing_delay(50), 0);
    }

    #[test]
    fn swing_delays_even_numbered_steps_only() {
        let project = Project::demo();
        let track = &project.tracks[0];
        let starts: Vec<_> = (0..192)
            .filter(|&p| track.step_starting(p, 75).is_some())
            .collect();
        assert_eq!(starts, vec![0, 36, 48, 84, 96, 132, 144, 180]);
        assert_eq!(track.step_starting(36, 75).unwrap().notes[0].pitch, 64);
    }

    #[test]
    fn swing_follows_step_numbers_so_an_odd_length_plays_two_straight_steps_at_the_wrap() {
        let mut track = Project::demo().tracks[0].clone();
        track.length = 3;
        let starts: Vec<_> = (0..144)
            .filter(|&p| track.step_starting(p, 75).is_some())
            .collect();
        assert_eq!(starts, vec![0, 36, 48, 72, 108, 120]);
    }

    #[test]
    fn notes_sound_for_their_length_from_their_swung_start_and_across_the_wrap() {
        let mut track = Track::new(0);
        track.length = 4;
        let long = Note {
            length: UNITS_PER_STEP * 2,
            ..Note::new(60, 100)
        };
        let short = Note {
            length: UNITS_PER_STEP / 2,
            ..Note::new(64, 100)
        };
        track.edited_mut().steps[1] = Step::with(vec![short]);
        track.edited_mut().steps[3] = Step::with(vec![long]);
        let at = |track: &Track, p| track.sounding(p, 75);
        assert_eq!(at(&track, 0), vec![], "step 4 not reached yet");
        assert_eq!(at(&track, 24), vec![], "step 2 swung late");
        assert_eq!(at(&track, 36), vec![(1, short)]);
        assert_eq!(at(&track, 48), vec![]);
        assert_eq!(at(&track, 84), vec![(3, long)]);
        assert_eq!(at(&track, 96 + 35), vec![(3, long)], "held over the wrap");
        assert_eq!(at(&track, 96 + 36), vec![(1, short)]);
        track.edited_mut().steps[3].active = false;
        assert_eq!(at(&track, 84), vec![]);
    }

    #[test]
    fn a_queued_pattern_is_edited_but_plays_only_once_switched() {
        let mut track = Project::demo().tracks[0].clone();
        track.queue(2);
        assert_eq!((track.pattern, track.edited_index()), (0, 2));
        track.edited_mut().steps[0] = Step::with(vec![Note::new(72, 100)]);
        assert_eq!(track.step_starting(0, 50).unwrap().notes[0].pitch, 60);
        track.switch_queued();
        assert_eq!((track.pattern, track.queued), (2, None));
        assert_eq!(track.step_starting(0, 50).unwrap().notes[0].pitch, 72);
    }

    #[test]
    fn queuing_the_playing_pattern_cancels_the_queue() {
        let mut track = Track::new(0);
        track.queue(3);
        track.queue(0);
        assert_eq!(track.queued, None);
        track.switch_queued();
        assert_eq!(track.pattern, 0);
    }

    #[test]
    fn copying_a_track_keeps_the_targets_destination_mute_and_playing_patterns() {
        let mut source = Project::demo().tracks[1].clone();
        source.root = 7;
        source.last_entered = vec![Note::new(50, 20)];
        source.port = 1;
        let mut target = Track::new(5);
        target.muted = true;
        target.pattern = 2;
        target.queued = Some(3);
        target.copy_from(&source);
        assert_eq!(target.patterns, source.patterns);
        assert_eq!(
            (target.length, target.step_length, target.scale, target.root),
            (6, StepLength::Eighth, Scale::Major, 7)
        );
        assert_eq!(target.last_entered, vec![Note::new(50, 20)]);
        assert_eq!(
            (
                target.port,
                target.channel,
                target.muted,
                target.pattern,
                target.queued
            ),
            (0, 5, true, 2, Some(3))
        );
    }

    #[test]
    fn has_notes_counts_inactive_steps_within_the_track_length_only() {
        let mut track = Track::new(0);
        assert!(!track.has_notes(0));
        track.patterns[1].steps[3] = Step {
            active: false,
            notes: vec![Note::new(60, 100)],
            ..Step::default()
        };
        track.patterns[2].steps[16] = Step::with(vec![Note::new(60, 100)]);
        assert!(track.has_notes(1));
        assert!(!track.has_notes(2), "step 17 of 16");
    }

    #[test]
    fn demo_is_an_arpeggio_on_track_1_and_a_bass_line_on_track_2() {
        let project = Project::demo();
        let track = &project.tracks[0];
        assert_eq!(track.channel, 0);
        assert_eq!(track.length, 8);
        let pitches: Vec<_> = track.edited().steps[..8]
            .iter()
            .map(|s| s.notes.iter().map(|n| n.pitch).collect::<Vec<_>>())
            .collect();
        assert_eq!(
            pitches,
            vec![
                vec![60],
                vec![64],
                vec![67],
                vec![72],
                vec![67],
                vec![64],
                vec![60],
                vec![]
            ]
        );
        assert!(!track.edited().steps[7].active);
        let bass = &project.tracks[1];
        assert_eq!(bass.channel, 1);
        assert_eq!((bass.length, bass.step_length), (6, StepLength::Eighth));
        let pitches: Vec<_> = bass.edited().steps[..6]
            .iter()
            .map(|s| s.notes[0].pitch)
            .collect();
        assert_eq!(pitches, vec![48, 48, 55, 48, 52, 55]);
        assert!(
            project.tracks[2..]
                .iter()
                .all(|t| *t == Track::new(t.channel))
        );
    }
}
