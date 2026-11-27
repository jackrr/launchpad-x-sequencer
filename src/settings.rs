use crate::edit_view::{ARROW, OFF, by_velocity, dim, pads};
use crate::guide::{Guide, root_name, scale_short, step_length_name};
use crate::launchpad::{Button, Control, Led, LedColour, Pad};
use crate::model::{Scale, StepLength, Track};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Length,
    StepLength,
    Destination,
    Scale,
    Clear,
}

const PAGES: [Page; 5] = [
    Page::Length,
    Page::StepLength,
    Page::Destination,
    Page::Scale,
    Page::Clear,
];

/// Palette red, for every pad on the clear page.
const CLEAR_HUE: u8 = 5;

/// Pitch class of each piano pad on the scale page: (row, col, root).
const PIANO: [(u8, u8, u8); 12] = [
    (1, 1, 0),
    (2, 2, 1),
    (1, 2, 2),
    (2, 3, 3),
    (1, 3, 4),
    (1, 4, 5),
    (2, 5, 6),
    (1, 5, 7),
    (2, 6, 8),
    (1, 6, 9),
    (2, 7, 10),
    (1, 7, 11),
];

/// What a pad sets on the current page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    Length(usize),
    StepLength(StepLength),
    Channel(u8),
    Port(usize),
    Scale(Scale),
    Root(u8),
}

/// The track settings pages, switched with ← / →.
#[derive(Debug, Default)]
pub struct Settings {
    page: Page,
}

impl Settings {
    pub fn page(&self) -> Page {
        self.page
    }

    fn index(&self) -> usize {
        PAGES.iter().position(|p| *p == self.page).unwrap()
    }

    pub fn arrow(&mut self, button: Button) {
        let i = self.index();
        match button {
            Button::Left if i > 0 => self.page = PAGES[i - 1],
            Button::Right if i + 1 < PAGES.len() => self.page = PAGES[i + 1],
            _ => {}
        }
    }

    /// Applies the pad's setting to `track`, given `ports` instrument ports. On the clear
    /// page only a Shift press acts, clearing the track; elsewhere Shift does nothing.
    pub fn press(&self, track: &mut Track, pad: Pad, ports: usize, shift: bool) {
        if self.page == Page::Clear {
            if shift {
                track.clear();
            }
            return;
        }
        if shift {
            return;
        }
        match self.setting(pad, ports) {
            Some(Setting::Length(n)) => track.length = n,
            Some(Setting::StepLength(l)) => track.step_length = l,
            Some(Setting::Channel(c)) => track.channel = c,
            Some(Setting::Port(p)) => track.port = p,
            Some(Setting::Scale(s)) => track.scale = s,
            Some(Setting::Root(r)) => track.root = r,
            None => {}
        }
    }

    fn setting(&self, pad: Pad, ports: usize) -> Option<Setting> {
        let n = reading_index(pad);
        match self.page {
            Page::Length => Some(Setting::Length(n + 1)),
            Page::StepLength => (pad.row() == 8)
                .then(|| Setting::StepLength(StepLength::ALL[usize::from(pad.col() - 1)])),
            Page::Destination if n < 16 => Some(Setting::Channel(n as u8)),
            Page::Destination => {
                let port = usize::from(pad.col() - 1);
                (pad.row() == 1 && port < ports).then_some(Setting::Port(port))
            }
            Page::Scale => Scale::ALL.get(n).map(|s| Setting::Scale(*s)).or_else(|| {
                PIANO
                    .iter()
                    .find(|(row, col, _)| (*row, *col) == (pad.row(), pad.col()))
                    .map(|(.., root)| Setting::Root(*root))
            }),
            Page::Clear => None,
        }
    }

    fn is_current(track: &Track, setting: Setting) -> bool {
        match setting {
            Setting::Length(n) => n == track.length,
            Setting::StepLength(l) => l == track.step_length,
            Setting::Channel(c) => c == track.channel,
            Setting::Port(p) => p == track.port,
            Setting::Scale(s) => s == track.scale,
            Setting::Root(r) => r == track.root,
        }
    }

    /// Every pad and the four arrows.
    pub fn leds(&self, track: &Track, hue: u8, ports: usize) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| Led {
                control: Control::Pad(pad),
                colour: self.colour(track, hue, pad, ports),
            })
            .collect();
        let i = self.index();
        let lit = |on: bool| if on { ARROW } else { OFF };
        leds.extend(
            [
                (Button::Left, lit(i > 0)),
                (Button::Right, lit(i + 1 < PAGES.len())),
                (Button::Up, OFF),
                (Button::Down, OFF),
            ]
            .map(|(button, colour)| Led {
                control: Control::Button(button),
                colour,
            }),
        );
        leds
    }

    /// Names the page, labels every pad with the setting it applies, ◆ on the current one, and
    /// the arrows with the pages they go to.
    pub fn guide(&self, track: &Track, ports: usize, shift: bool, g: &mut Guide) {
        g.mode = format!("Settings: {}", page_name(self.page));
        for pad in pads() {
            let control = Control::Pad(pad);
            if self.page == Page::Clear {
                g.label(control, "Clear", if shift { "track" } else { "+Shift" });
                continue;
            }
            let Some(setting) = self.setting(pad, ports) else {
                continue;
            };
            let name = match setting {
                Setting::Length(n) => n.to_string(),
                Setting::StepLength(l) => step_length_name(l).to_string(),
                Setting::Channel(c) => format!("Ch {}", c + 1),
                Setting::Port(p) => format!("Out {}", p + 1),
                Setting::Scale(s) => scale_short(s).to_string(),
                Setting::Root(r) => root_name(r).to_string(),
            };
            let current = if Self::is_current(track, setting) {
                "◆"
            } else {
                ""
            };
            g.label(control, name, current);
        }
        let i = self.index();
        if i > 0 {
            g.label(Control::Button(Button::Left), page_name(PAGES[i - 1]), "");
        }
        if let Some(next) = PAGES.get(i + 1) {
            g.label(Control::Button(Button::Right), page_name(*next), "");
        }
        let pages: Vec<String> = PAGES
            .iter()
            .map(|p| {
                if *p == self.page {
                    format!("[{}]", page_name(*p))
                } else {
                    page_name(*p).to_string()
                }
            })
            .collect();
        g.status(format!("Pages: {}", pages.join(" ")));
        if self.page == Page::Clear {
            g.status("Shift + any pad clears every pattern of the track");
        }
    }

    fn colour(&self, track: &Track, hue: u8, pad: Pad, ports: usize) -> LedColour {
        if self.page == Page::Clear {
            return dim(CLEAR_HUE);
        }
        match self.setting(pad, ports) {
            Some(s) if Self::is_current(track, s) => by_velocity(hue, 127),
            Some(Setting::Length(n)) if n > track.length => OFF,
            Some(_) => dim(hue),
            None => OFF,
        }
    }
}

pub fn page_name(page: Page) -> &'static str {
    match page {
        Page::Length => "Length",
        Page::StepLength => "StepLen",
        Page::Destination => "Dest",
        Page::Scale => "Scale",
        Page::Clear => "Clear",
    }
}

/// 0 at the top left, left to right then down.
fn reading_index(pad: Pad) -> usize {
    usize::from(8 - pad.row()) * 8 + usize::from(pad.col() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_view::HUES;
    use crate::model::{Note, Step};

    const HUE: u8 = HUES[2];

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn on(page: Page) -> Settings {
        Settings { page }
    }

    fn colour(leds: &[Led], control: Control) -> LedColour {
        leds.iter().find(|l| l.control == control).unwrap().colour
    }

    fn pad_colour(leds: &[Led], row: u8, col: u8) -> LedColour {
        colour(leds, Control::Pad(pad(row, col)))
    }

    fn bright() -> LedColour {
        by_velocity(HUE, 127)
    }

    #[test]
    fn left_and_right_step_through_the_five_pages_lit_toward_one_that_exists() {
        let mut settings = Settings::default();
        let track = Track::new(0);
        let arrows = |s: &Settings| {
            let leds = s.leds(&track, HUE, 1);
            [Button::Left, Button::Right, Button::Up, Button::Down]
                .map(|b| colour(&leds, Control::Button(b)))
        };
        assert_eq!(settings.page(), Page::Length);
        assert_eq!(arrows(&settings), [OFF, ARROW, OFF, OFF]);
        settings.arrow(Button::Left);
        assert_eq!(settings.page(), Page::Length);
        settings.arrow(Button::Right);
        assert_eq!(settings.page(), Page::StepLength);
        assert_eq!(arrows(&settings), [ARROW, ARROW, OFF, OFF]);
        settings.arrow(Button::Right);
        settings.arrow(Button::Right);
        assert_eq!(settings.page(), Page::Scale);
        assert_eq!(arrows(&settings), [ARROW, ARROW, OFF, OFF]);
        settings.arrow(Button::Right);
        assert_eq!(settings.page(), Page::Clear);
        assert_eq!(arrows(&settings), [ARROW, OFF, OFF, OFF]);
        settings.arrow(Button::Right);
        settings.arrow(Button::Up);
        assert_eq!(settings.page(), Page::Clear);
    }

    fn filled() -> Track {
        let mut track = Track::new(3);
        track.port = 1;
        track.length = 5;
        track.step_length = StepLength::Quarter;
        track.scale = Scale::Dorian;
        track.root = 4;
        track.patterns[0].steps[0] = Step::with(vec![Note::new(64, 90)]);
        track.patterns[7].steps[2] = Step::with(vec![Note::new(67, 90)]);
        track.pattern = 2;
        track.queued = Some(5);
        track.last_entered = vec![Note::new(72, 50)];
        track.muted = true;
        track.base[0] = Some(10);
        track.probability = 40;
        track
    }

    #[test]
    fn clear_page_shift_press_resets_the_track_keeping_destination_mute_and_patterns_playing() {
        let settings = on(Page::Clear);
        let mut track = filled();
        settings.press(&mut track, pad(4, 5), 2, true);
        let mut expected = Track::new(3);
        expected.port = 1;
        expected.pattern = 2;
        expected.queued = Some(5);
        expected.muted = true;
        assert_eq!(track, expected);
    }

    #[test]
    fn clear_page_plain_press_does_nothing_and_every_pad_is_dim_red() {
        let settings = on(Page::Clear);
        let mut track = filled();
        settings.press(&mut track, pad(8, 1), 2, false);
        assert_eq!(track, filled());
        let leds = settings.leds(&track, HUE, 2);
        for row in 1..=8 {
            for col in 1..=8 {
                assert_eq!(pad_colour(&leds, row, col), dim(CLEAR_HUE));
            }
        }
    }

    #[test]
    fn shift_press_on_other_pages_does_nothing() {
        let settings = on(Page::Length);
        let mut track = Track::new(0);
        settings.press(&mut track, pad(8, 2), 1, true);
        assert_eq!(track.length, 16);
    }

    #[test]
    fn length_page_tapping_pad_n_sets_n_steps_from_the_top_left() {
        let settings = on(Page::Length);
        let mut track = Track::new(0);
        settings.press(&mut track, pad(8, 1), 1, false);
        assert_eq!(track.length, 1);
        settings.press(&mut track, pad(7, 3), 1, false);
        assert_eq!(track.length, 11);
        settings.press(&mut track, pad(1, 8), 1, false);
        assert_eq!(track.length, 64);
    }

    #[test]
    fn length_page_lights_steps_up_to_the_length_dim_and_the_last_bright() {
        let settings = on(Page::Length);
        let mut track = Track::new(0);
        track.length = 10;
        let leds = settings.leds(&track, HUE, 1);
        assert_eq!(pad_colour(&leds, 8, 1), dim(HUE));
        assert_eq!(pad_colour(&leds, 7, 1), dim(HUE), "step 9");
        assert_eq!(pad_colour(&leds, 7, 2), bright(), "step 10");
        assert_eq!(pad_colour(&leds, 7, 3), OFF);
        assert_eq!(pad_colour(&leds, 1, 8), OFF);
    }

    #[test]
    fn step_length_page_is_the_top_row_shortest_to_longest() {
        let settings = on(Page::StepLength);
        let mut track = Track::new(0);
        settings.press(&mut track, pad(8, 1), 1, false);
        assert_eq!(track.step_length, StepLength::ThirtySecondTriplet);
        settings.press(&mut track, pad(8, 8), 1, false);
        assert_eq!(track.step_length, StepLength::Quarter);
        settings.press(&mut track, pad(7, 1), 1, false);
        assert_eq!(
            track.step_length,
            StepLength::Quarter,
            "other rows do nothing"
        );
        settings.press(&mut track, pad(8, 5), 1, false);
        assert_eq!(track.step_length, StepLength::EighthTriplet);
        let leds = settings.leds(&track, HUE, 1);
        assert_eq!(pad_colour(&leds, 8, 5), bright());
        assert_eq!(pad_colour(&leds, 8, 4), dim(HUE));
        assert_eq!(pad_colour(&leds, 7, 5), OFF);
    }

    #[test]
    fn destination_page_has_16_channels_on_top_and_configured_ports_on_the_bottom_row() {
        let settings = on(Page::Destination);
        let mut track = Track::new(0);
        settings.press(&mut track, pad(7, 8), 3, false);
        assert_eq!(track.channel, 15);
        settings.press(&mut track, pad(8, 2), 3, false);
        assert_eq!(track.channel, 1);
        settings.press(&mut track, pad(1, 3), 3, false);
        assert_eq!(track.port, 2);
        settings.press(&mut track, pad(1, 4), 3, false);
        assert_eq!(track.port, 2, "no 4th port");
        settings.press(&mut track, pad(6, 1), 3, false);
        assert_eq!((track.channel, track.port), (1, 2));
        let leds = settings.leds(&track, HUE, 3);
        assert_eq!(pad_colour(&leds, 8, 2), bright());
        assert_eq!(pad_colour(&leds, 7, 8), dim(HUE));
        assert_eq!(pad_colour(&leds, 1, 3), bright());
        assert_eq!(pad_colour(&leds, 1, 1), dim(HUE));
        assert_eq!(pad_colour(&leds, 1, 4), OFF);
        assert_eq!(pad_colour(&leds, 4, 4), OFF);
    }

    #[test]
    fn scale_page_has_14_scales_on_top_and_a_piano_root_on_the_bottom() {
        let settings = on(Page::Scale);
        let mut track = Track::new(0);
        settings.press(&mut track, pad(8, 3), 1, false);
        assert_eq!(track.scale, Scale::Dorian);
        settings.press(&mut track, pad(7, 6), 1, false);
        assert_eq!(track.scale, Scale::Chromatic);
        settings.press(&mut track, pad(7, 7), 1, false);
        assert_eq!(track.scale, Scale::Chromatic, "no 15th scale");
        for (row, col, root) in [(1, 1, 0), (2, 2, 1), (1, 3, 4), (2, 5, 6), (1, 7, 11)] {
            settings.press(&mut track, pad(row, col), 1, false);
            assert_eq!(track.root, root, "({row}, {col})");
        }
        settings.press(&mut track, pad(2, 4), 1, false);
        settings.press(&mut track, pad(1, 8), 1, false);
        assert_eq!(track.root, 11, "gaps in the piano do nothing");
        let leds = settings.leds(&track, HUE, 1);
        assert_eq!(pad_colour(&leds, 7, 6), bright());
        assert_eq!(pad_colour(&leds, 8, 1), dim(HUE));
        assert_eq!(pad_colour(&leds, 7, 7), OFF);
        assert_eq!(pad_colour(&leds, 1, 7), bright());
        assert_eq!(pad_colour(&leds, 2, 2), dim(HUE));
        assert_eq!(pad_colour(&leds, 2, 1), OFF);
        assert_eq!(pad_colour(&leds, 2, 4), OFF);
        assert_eq!(pad_colour(&leds, 4, 1), OFF);
    }
}
