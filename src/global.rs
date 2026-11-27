use std::time::Duration;

use crate::clock::{PPQN, Tick};
use crate::edit_view::{ARROW, OFF, by_velocity, dim};
use crate::guide::Guide;
use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{MAX_BPM, MIN_BPM, Project};

/// Swing percent of each pad on row 2, left to right.
pub const SWING_FADER: [u8; 8] = [50, 54, 57, 61, 64, 68, 71, 75];
pub const TAP_PAD: (u8, u8) = (1, 1);
const SWING_ROW: u8 = 2;
/// The digits fill rows 4–8.
const DIGIT_TOP: u8 = 8;
/// A gap this long between taps starts a new tap run.
const TAP_TIMEOUT: Duration = Duration::from_secs(2);
/// Intervals averaged by tap tempo.
const TAP_INTERVALS: usize = 4;
/// How long the tap pad lights at the start of each beat.
const BEAT_FLASH: Tick = PPQN / 4;
const DIGIT: LedColour = LedColour::Static(3);
const DIGIT_ALT: LedColour = LedColour::Static(9);
const TAP_HUE: u8 = 21;
const SWING_HUE: u8 = 37;

/// Rows top to bottom, bits left to right.
const FONT: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// The global page: tempo and swing.
#[derive(Debug, Default)]
pub struct Global {
    /// Times of the current tap run, oldest first.
    taps: Vec<Duration>,
}

impl Global {
    /// Taps tempo or sets swing. `now` is the time since start.
    pub fn press(&mut self, project: &mut Project, pad: Pad, now: Duration) {
        if (pad.row(), pad.col()) == TAP_PAD {
            self.tap(project, now);
        } else if pad.row() == SWING_ROW {
            project.swing = SWING_FADER[usize::from(pad.col() - 1)];
        }
    }

    /// From the second tap, sets the tempo from the mean of the last `TAP_INTERVALS` intervals.
    fn tap(&mut self, project: &mut Project, now: Duration) {
        if self.taps.last().is_some_and(|&t| now - t > TAP_TIMEOUT) {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > TAP_INTERVALS + 1 {
            self.taps.remove(0);
        }
        let intervals = self.taps.len() as u32 - 1;
        if intervals == 0 {
            return;
        }
        let mean = (now - self.taps[0]) / intervals;
        let bpm = (60.0 / mean.as_secs_f64()).round();
        project.bpm = bpm.clamp(f64::from(MIN_BPM), f64::from(MAX_BPM)) as u16;
    }

    /// Up adds 1 BPM, or 10 if `coarse`; down subtracts.
    pub fn nudge(project: &mut Project, up: bool, coarse: bool) {
        let by = if coarse { 10 } else { 1 };
        project.bpm = if up {
            project.bpm.saturating_add(by)
        } else {
            project.bpm.saturating_sub(by)
        }
        .clamp(MIN_BPM, MAX_BPM);
    }

    /// Labels the tap pad, the swing fader and the tempo arrows.
    pub fn guide(project: &Project, shift: bool, g: &mut Guide) {
        g.mode = "Global".to_string();
        g.label(
            Control::Pad(Pad::new(TAP_PAD.0, TAP_PAD.1).unwrap()),
            "Tap",
            "tempo",
        );
        for (col, swing) in (1..=8).zip(SWING_FADER) {
            let current = if swing == project.swing { "◆" } else { "" };
            g.label(
                Control::Pad(Pad::new(SWING_ROW, col).unwrap()),
                format!("Sw {swing}%"),
                current,
            );
        }
        let by = if shift { 10 } else { 1 };
        if project.bpm < MAX_BPM {
            let to = project.bpm.saturating_add(by).min(MAX_BPM);
            g.label(
                Control::Button(Button::Up),
                format!("+{by} BPM"),
                to.to_string(),
            );
        }
        if project.bpm > MIN_BPM {
            let to = project.bpm.saturating_sub(by).max(MIN_BPM);
            g.label(
                Control::Button(Button::Down),
                format!("-{by} BPM"),
                to.to_string(),
            );
        }
        g.status(format!("Rows 4-8 show the tempo: {}", project.bpm));
    }

    /// Every pad and the four arrows. `beat` is ticks since the last beat.
    pub fn leds(project: &Project, beat: Tick) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: colour(project, beat, pad),
            })
            .collect();
        let lit = |on: bool| if on { ARROW } else { OFF };
        leds.extend(
            [
                (Button::Up, lit(project.bpm < MAX_BPM)),
                (Button::Down, lit(project.bpm > MIN_BPM)),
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
}

fn colour(project: &Project, beat: Tick, pad: Pad) -> LedColour {
    if (pad.row(), pad.col()) == TAP_PAD {
        return if beat < BEAT_FLASH {
            by_velocity(TAP_HUE, 127)
        } else {
            dim(TAP_HUE)
        };
    }
    if pad.row() == SWING_ROW {
        return if SWING_FADER[usize::from(pad.col() - 1)] <= project.swing {
            by_velocity(SWING_HUE, 127)
        } else {
            dim(SWING_HUE)
        };
    }
    if pad.row() + 5 <= DIGIT_TOP {
        return OFF;
    }
    let line = usize::from(DIGIT_TOP - pad.row());
    let bpm = usize::from(project.bpm);
    let lit = match pad.col() {
        1 => bpm >= 100,
        2..=4 => FONT[bpm / 10 % 10][line] & (0b100 >> (pad.col() - 2)) != 0,
        5 => false,
        _ => FONT[bpm % 10][line] & (0b100 >> (pad.col() - 6)) != 0,
    };
    match (lit, pad.col()) {
        (false, _) => OFF,
        (true, 2..=4) => DIGIT_ALT,
        (true, _) => DIGIT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    /// Rows 8 to 4 of the digits, '#' lit and '+' lit in the alternate colour.
    fn digits(project: &Project) -> Vec<String> {
        (4..=8)
            .rev()
            .map(|row| {
                (1..=8)
                    .map(|col| match colour(project, BEAT_FLASH, pad(row, col)) {
                        DIGIT => '#',
                        DIGIT_ALT => '+',
                        _ => '.',
                    })
                    .collect()
            })
            .collect()
    }

    fn at_bpm(bpm: u16) -> Project {
        Project {
            bpm,
            ..Project::default()
        }
    }

    #[test]
    fn bpm_is_drawn_as_a_one_column_hundreds_then_two_digits_in_alternating_colours() {
        assert_eq!(
            digits(&at_bpm(128)),
            vec![
                "#+++.###", //
                "#..+.#.#", "#+++.###", "#+...#.#", "#+++.###",
            ]
        );
        assert_eq!(
            digits(&at_bpm(40)),
            vec![
                ".+.+.###", //
                ".+.+.#.#", ".+++.#.#", "...+.#.#", "...+.###",
            ]
        );
        assert_eq!(digits(&at_bpm(107))[4], "#+++...#");
    }

    #[test]
    fn row_3_is_empty() {
        let project = Project::default();
        assert!((1..=8).all(|col| colour(&project, 0, pad(3, col)) == OFF));
    }

    #[test]
    fn up_and_down_nudge_by_1_or_10_within_40_to_199() {
        let mut project = Project::default();
        Global::nudge(&mut project, true, false);
        assert_eq!(project.bpm, 121);
        Global::nudge(&mut project, false, true);
        assert_eq!(project.bpm, 111);
        project.bpm = 195;
        Global::nudge(&mut project, true, true);
        assert_eq!(project.bpm, 199);
        project.bpm = 45;
        Global::nudge(&mut project, false, true);
        assert_eq!(project.bpm, 40);
    }

    #[test]
    fn arrows_light_unless_at_the_limit() {
        let arrow = |project: &Project, button| {
            Global::leds(project, 0)
                .into_iter()
                .find(|l| l.control == Control::Button(button))
                .unwrap()
                .colour
        };
        let project = at_bpm(199);
        assert_eq!(arrow(&project, Button::Up), OFF);
        assert_eq!(arrow(&project, Button::Down), ARROW);
        assert_eq!(arrow(&project, Button::Left), OFF);
        assert_eq!(arrow(&at_bpm(40), Button::Down), OFF);
    }

    #[test]
    fn the_swing_row_is_a_fader_from_50_to_75() {
        let mut project = Project::default();
        let mut global = Global::default();
        global.press(&mut project, pad(2, 5), Duration::ZERO);
        assert_eq!(project.swing, 64);
        let row: Vec<_> = (1..=8).map(|c| colour(&project, 0, pad(2, c))).collect();
        assert_eq!(row[..5], [by_velocity(SWING_HUE, 127); 5]);
        assert_eq!(row[5..], [dim(SWING_HUE); 3]);
        global.press(&mut project, pad(2, 8), Duration::ZERO);
        assert_eq!(project.swing, 75);
        global.press(&mut project, pad(2, 1), Duration::ZERO);
        assert_eq!(project.swing, 50);
    }

    #[test]
    fn the_tap_pad_lights_bright_for_a_sixteenth_at_each_beat() {
        let project = Project::default();
        let tap = |beat| colour(&project, beat, pad(1, 1));
        assert_eq!(tap(0), by_velocity(TAP_HUE, 127));
        assert_eq!(tap(BEAT_FLASH - 1), by_velocity(TAP_HUE, 127));
        assert_eq!(tap(BEAT_FLASH), dim(TAP_HUE));
    }

    fn tap_at(global: &mut Global, project: &mut Project, ms: &[u64]) {
        for t in ms {
            global.press(project, pad(1, 1), Duration::from_millis(*t));
        }
    }

    #[test]
    fn tapping_sets_the_tempo_from_the_second_tap() {
        let mut project = Project::default();
        let mut global = Global::default();
        tap_at(&mut global, &mut project, &[1000]);
        assert_eq!(project.bpm, 120, "one tap changes nothing");
        tap_at(&mut global, &mut project, &[1600]);
        assert_eq!(project.bpm, 100);
    }

    #[test]
    fn tap_tempo_averages_the_last_4_intervals() {
        let mut project = Project::default();
        let mut global = Global::default();
        tap_at(&mut global, &mut project, &[0, 1000, 1500, 2000, 2500]);
        assert_eq!(project.bpm, 96, "mean of 1000, 500, 500, 500 ms");
        tap_at(&mut global, &mut project, &[3000]);
        assert_eq!(project.bpm, 120, "the 1000 ms interval drops out");
    }

    #[test]
    fn a_gap_over_2_s_starts_a_new_tap_run() {
        let mut project = Project::default();
        let mut global = Global::default();
        tap_at(&mut global, &mut project, &[0, 500]);
        tap_at(&mut global, &mut project, &[2501]);
        assert_eq!(project.bpm, 120, "the run restarted");
        tap_at(&mut global, &mut project, &[3251]);
        assert_eq!(project.bpm, 80);
        tap_at(&mut global, &mut project, &[5251]);
        assert_eq!(
            project.bpm, 44,
            "exactly 2 s continues: mean of 750 and 2000 ms"
        );
    }

    #[test]
    fn tap_tempo_clamps_to_40_to_199() {
        let mut project = Project::default();
        let mut global = Global::default();
        tap_at(&mut global, &mut project, &[0, 100]);
        assert_eq!(project.bpm, 199);
        let mut global = Global::default();
        tap_at(&mut global, &mut project, &[0, 1900]);
        assert_eq!(project.bpm, 40);
    }
}
