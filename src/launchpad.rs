const SYSEX_HEADER: [u8; 6] = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C];
const SYSEX_END: u8 = 0xF7;
const CMD_LEDS: u8 = 0x03;
const CMD_PROGRAMMER_MODE: u8 = 0x0E;

const NOTE_OFF: u8 = 0x80;
const NOTE_ON: u8 = 0x90;
const POLY_AFTERTOUCH: u8 = 0xA0;
const CONTROL_CHANGE: u8 = 0xB0;

pub const MAX_LEDS_PER_MESSAGE: usize = 81;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pad {
    row: u8,
    col: u8,
}

impl Pad {
    /// Row 1 is the bottom, col 1 the left; both 1–8.
    pub fn new(row: u8, col: u8) -> Option<Pad> {
        ((1..=8).contains(&row) && (1..=8).contains(&col)).then_some(Pad { row, col })
    }

    pub fn row(self) -> u8 {
        self.row
    }

    pub fn col(self) -> u8 {
        self.col
    }

    pub fn index(self) -> u8 {
        self.row * 10 + self.col
    }

    pub fn from_index(index: u8) -> Option<Pad> {
        Pad::new(index / 10, index % 10)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    Session,
    Note,
    Custom,
    CaptureMidi,
    /// Right column, row 1 (bottom) to 8 (top).
    Scene(u8),
}

impl Button {
    pub fn index(self) -> u8 {
        match self {
            Button::Up => 91,
            Button::Down => 92,
            Button::Left => 93,
            Button::Right => 94,
            Button::Session => 95,
            Button::Note => 96,
            Button::Custom => 97,
            Button::CaptureMidi => 98,
            Button::Scene(row) => row * 10 + 9,
        }
    }

    pub fn from_index(index: u8) -> Option<Button> {
        Some(match index {
            91 => Button::Up,
            92 => Button::Down,
            93 => Button::Left,
            94 => Button::Right,
            95 => Button::Session,
            96 => Button::Note,
            97 => Button::Custom,
            98 => Button::CaptureMidi,
            19..=89 if index % 10 == 9 => Button::Scene(index / 10),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Pad(Pad),
    Button(Button),
    Logo,
}

impl Control {
    pub fn index(self) -> u8 {
        match self {
            Control::Pad(pad) => pad.index(),
            Control::Button(button) => button.index(),
            Control::Logo => 99,
        }
    }

    pub fn from_index(index: u8) -> Option<Control> {
        if index == 99 {
            Some(Control::Logo)
        } else if let Some(pad) = Pad::from_index(index) {
            Some(Control::Pad(pad))
        } else {
            Button::from_index(index).map(Control::Button)
        }
    }

    pub fn all() -> impl Iterator<Item = Control> {
        (11..=99).filter_map(Control::from_index)
    }
}

/// Messages the Launchpad sends in programmer mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    PadPressed { pad: Pad, velocity: u8 },
    PadReleased(Pad),
    Aftertouch { pad: Pad, pressure: u8 },
    ButtonPressed(Button),
    ButtonReleased(Button),
}

impl Input {
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Input::PadPressed { pad, velocity } => vec![NOTE_ON, pad.index(), data(velocity)],
            Input::PadReleased(pad) => vec![NOTE_ON, pad.index(), 0],
            Input::Aftertouch { pad, pressure } => {
                vec![POLY_AFTERTOUCH, pad.index(), data(pressure)]
            }
            Input::ButtonPressed(button) => vec![CONTROL_CHANGE, button.index(), 127],
            Input::ButtonReleased(button) => vec![CONTROL_CHANGE, button.index(), 0],
        }
    }

    pub fn decode(message: &[u8]) -> Option<Input> {
        let &[status, index, value] = message else {
            return None;
        };
        match status {
            NOTE_ON if value > 0 => Some(Input::PadPressed {
                pad: Pad::from_index(index)?,
                velocity: value,
            }),
            NOTE_ON | NOTE_OFF => Some(Input::PadReleased(Pad::from_index(index)?)),
            POLY_AFTERTOUCH => Some(Input::Aftertouch {
                pad: Pad::from_index(index)?,
                pressure: value,
            }),
            CONTROL_CHANGE => {
                let button = Button::from_index(index)?;
                Some(if value > 0 {
                    Input::ButtonPressed(button)
                } else {
                    Input::ButtonReleased(button)
                })
            }
            _ => None,
        }
    }
}

/// Palette lighting by note/CC; the MIDI channel selects the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteLight {
    Static(u8),
    Flashing(u8),
    Pulsing(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedColour {
    Static(u8),
    /// Alternates between palette colours `a` and `b`.
    Flashing {
        a: u8,
        b: u8,
    },
    Pulsing(u8),
    /// Each channel 0–127.
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Led {
    pub control: Control,
    pub colour: LedColour,
}

/// Messages the sequencer sends to the Launchpad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    EnterProgrammerMode,
    ExitProgrammerMode,
    Light {
        control: Control,
        light: PaletteLight,
    },
    /// At most `MAX_LEDS_PER_MESSAGE` entries.
    Leds(Vec<Led>),
}

impl Output {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Output::EnterProgrammerMode => sysex(CMD_PROGRAMMER_MODE, &[1]),
            Output::ExitProgrammerMode => sysex(CMD_PROGRAMMER_MODE, &[0]),
            Output::Light { control, light } => {
                let status = match control {
                    Control::Pad(_) => NOTE_ON,
                    _ => CONTROL_CHANGE,
                };
                let (channel, colour) = match *light {
                    PaletteLight::Static(c) => (0, c),
                    PaletteLight::Flashing(c) => (1, c),
                    PaletteLight::Pulsing(c) => (2, c),
                };
                vec![status | channel, control.index(), data(colour)]
            }
            Output::Leds(leds) => {
                debug_assert!(leds.len() <= MAX_LEDS_PER_MESSAGE);
                let mut specs = Vec::with_capacity(leds.len() * 5);
                for led in leds {
                    let index = led.control.index();
                    match led.colour {
                        LedColour::Static(c) => specs.extend([0, index, data(c)]),
                        LedColour::Flashing { a, b } => specs.extend([1, index, data(b), data(a)]),
                        LedColour::Pulsing(c) => specs.extend([2, index, data(c)]),
                        LedColour::Rgb(r, g, b) => {
                            specs.extend([3, index, data(r), data(g), data(b)])
                        }
                    }
                }
                sysex(CMD_LEDS, &specs)
            }
        }
    }

    pub fn decode(message: &[u8]) -> Option<Output> {
        if let Some(body) = sysex_body(message) {
            return match body {
                [CMD_PROGRAMMER_MODE, 1] => Some(Output::EnterProgrammerMode),
                [CMD_PROGRAMMER_MODE, 0] => Some(Output::ExitProgrammerMode),
                [CMD_LEDS, specs @ ..] => decode_leds(specs).map(Output::Leds),
                _ => None,
            };
        }

        let &[status, index, value] = message else {
            return None;
        };
        if value > 0x7F {
            return None;
        }
        let control = Control::from_index(index)?;
        let light = match status {
            NOTE_OFF => PaletteLight::Static(0),
            0x90 | 0xB0 => PaletteLight::Static(value),
            0x91 | 0xB1 => PaletteLight::Flashing(value),
            0x92 | 0xB2 => PaletteLight::Pulsing(value),
            _ => return None,
        };
        Some(Output::Light { control, light })
    }
}

fn decode_leds(mut specs: &[u8]) -> Option<Vec<Led>> {
    let mut leds = Vec::new();
    while let [kind, index, rest @ ..] = specs {
        let control = Control::from_index(*index)?;
        let (colour, len) = match (kind, rest) {
            (0, [c, ..]) => (LedColour::Static(*c), 1),
            (1, [b, a, ..]) => (LedColour::Flashing { a: *a, b: *b }, 2),
            (2, [c, ..]) => (LedColour::Pulsing(*c), 1),
            (3, [r, g, b, ..]) => (LedColour::Rgb(*r, *g, *b), 3),
            _ => return None,
        };
        leds.push(Led { control, colour });
        specs = &rest[len..];
    }
    (specs.is_empty() && leds.len() <= MAX_LEDS_PER_MESSAGE).then_some(leds)
}

fn sysex(command: u8, args: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(SYSEX_HEADER.len() + args.len() + 2);
    message.extend(SYSEX_HEADER);
    message.push(command);
    message.extend(args);
    message.push(SYSEX_END);
    message
}

fn sysex_body(message: &[u8]) -> Option<&[u8]> {
    let body = message
        .strip_prefix(&SYSEX_HEADER)?
        .strip_suffix(&[SYSEX_END])?;
    body.iter().all(|b| *b <= 0x7F).then_some(body)
}

fn data(byte: u8) -> u8 {
    byte & 0x7F
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    #[test]
    fn pad_index_is_row_times_ten_plus_col() {
        assert_eq!(pad(1, 1).index(), 11);
        assert_eq!(pad(1, 8).index(), 18);
        assert_eq!(pad(8, 1).index(), 81);
        assert_eq!(pad(8, 8).index(), 88);
        assert_eq!(Pad::from_index(0x0B), Some(pad(1, 1)));
    }

    #[test]
    fn pads_outside_the_grid_are_rejected() {
        assert_eq!(Pad::new(0, 1), None);
        assert_eq!(Pad::new(9, 1), None);
        assert_eq!(Pad::new(1, 9), None);
        for index in [10, 19, 20, 89, 90, 91, 99] {
            assert_eq!(Pad::from_index(index), None, "{index}");
        }
    }

    #[test]
    fn button_indices_match_the_layout() {
        let top = [
            Button::Up,
            Button::Down,
            Button::Left,
            Button::Right,
            Button::Session,
            Button::Note,
            Button::Custom,
            Button::CaptureMidi,
        ];
        for (button, index) in top.into_iter().zip(91..=98) {
            assert_eq!(button.index(), index);
            assert_eq!(Button::from_index(index), Some(button));
        }
        assert_eq!(Button::Scene(1).index(), 19);
        assert_eq!(Button::Scene(8).index(), 89);
        assert_eq!(Button::from_index(79), Some(Button::Scene(7)));
        assert_eq!(Button::from_index(9), None);
        assert_eq!(Button::from_index(99), None);
        assert_eq!(Button::from_index(88), None);
    }

    #[test]
    fn there_are_81_controls_and_indices_round_trip() {
        let controls: Vec<Control> = Control::all().collect();
        assert_eq!(controls.len(), MAX_LEDS_PER_MESSAGE);
        for control in controls {
            assert_eq!(Control::from_index(control.index()), Some(control));
        }
        assert_eq!(Control::from_index(99), Some(Control::Logo));
    }

    #[test]
    fn pad_press_is_a_note_on() {
        let input = Input::PadPressed {
            pad: pad(1, 1),
            velocity: 100,
        };
        assert_eq!(input.encode(), vec![0x90, 11, 100]);
        assert_eq!(Input::decode(&[0x90, 11, 100]), Some(input));
    }

    #[test]
    fn pad_release_is_a_note_on_with_velocity_zero() {
        let input = Input::PadReleased(pad(8, 8));
        assert_eq!(input.encode(), vec![0x90, 88, 0]);
        assert_eq!(Input::decode(&[0x90, 88, 0]), Some(input));
    }

    #[test]
    fn note_off_also_decodes_as_release() {
        assert_eq!(
            Input::decode(&[0x80, 88, 64]),
            Some(Input::PadReleased(pad(8, 8)))
        );
    }

    #[test]
    fn aftertouch_is_polyphonic_key_pressure() {
        let input = Input::Aftertouch {
            pad: pad(3, 4),
            pressure: 42,
        };
        assert_eq!(input.encode(), vec![0xA0, 34, 42]);
        assert_eq!(Input::decode(&[0xA0, 34, 42]), Some(input));
    }

    #[test]
    fn buttons_are_control_changes() {
        let pressed = Input::ButtonPressed(Button::Session);
        let released = Input::ButtonReleased(Button::Scene(8));
        assert_eq!(pressed.encode(), vec![0xB0, 95, 127]);
        assert_eq!(released.encode(), vec![0xB0, 89, 0]);
        assert_eq!(Input::decode(&[0xB0, 95, 127]), Some(pressed));
        assert_eq!(Input::decode(&[0xB0, 89, 0]), Some(released));
    }

    #[test]
    fn unrelated_input_is_ignored() {
        assert_eq!(Input::decode(&[0x91, 11, 100]), None);
        assert_eq!(Input::decode(&[0x90, 19, 100]), None);
        assert_eq!(Input::decode(&[0xB0, 11, 127]), None);
        assert_eq!(Input::decode(&[0xA0, 95, 10]), None);
        assert_eq!(Input::decode(&[0xD0, 10]), None);
        assert_eq!(Input::decode(&[0xF8]), None);
        assert_eq!(Input::decode(&[]), None);
    }

    #[test]
    fn programmer_mode_sysex() {
        let enter = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01, 0xF7];
        let exit = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x00, 0xF7];
        assert_eq!(Output::EnterProgrammerMode.encode(), enter);
        assert_eq!(Output::ExitProgrammerMode.encode(), exit);
        assert_eq!(Output::decode(&enter), Some(Output::EnterProgrammerMode));
        assert_eq!(Output::decode(&exit), Some(Output::ExitProgrammerMode));
    }

    #[test]
    fn palette_lights_match_reference_examples() {
        let cases = [
            (pad(1, 1), PaletteLight::Static(5), [0x90, 0x0B, 0x05]),
            (pad(8, 1), PaletteLight::Flashing(19), [0x91, 0x51, 0x13]),
            (pad(1, 8), PaletteLight::Pulsing(45), [0x92, 0x12, 0x2D]),
            (pad(1, 8), PaletteLight::Static(0), [0x90, 0x12, 0x00]),
        ];
        for (pad, light, bytes) in cases {
            let output = Output::Light {
                control: Control::Pad(pad),
                light,
            };
            assert_eq!(output.encode(), bytes);
            assert_eq!(Output::decode(&bytes), Some(output));
        }
    }

    #[test]
    fn buttons_and_logo_are_lit_by_control_change() {
        let cases = [
            (
                Control::Button(Button::Up),
                PaletteLight::Static(3),
                [0xB0, 91, 3],
            ),
            (
                Control::Button(Button::Scene(1)),
                PaletteLight::Flashing(21),
                [0xB1, 19, 21],
            ),
            (Control::Logo, PaletteLight::Pulsing(53), [0xB2, 99, 53]),
        ];
        for (control, light, bytes) in cases {
            let output = Output::Light { control, light };
            assert_eq!(output.encode(), bytes);
            assert_eq!(Output::decode(&bytes), Some(output));
        }
    }

    #[test]
    fn note_off_decodes_as_light_off() {
        assert_eq!(
            Output::decode(&[0x80, 0x12, 0x00]),
            Some(Output::Light {
                control: Control::Pad(pad(1, 8)),
                light: PaletteLight::Static(0),
            })
        );
    }

    #[test]
    fn led_sysex_matches_reference_example() {
        let bytes = [
            0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x03, 0x00, 0x0B, 0x0D, 0x01, 0x0C, 0x15, 0x17,
            0x02, 0x0D, 0x25, 0xF7,
        ];
        let output = Output::Leds(vec![
            Led {
                control: Control::Pad(pad(1, 1)),
                colour: LedColour::Static(0x0D),
            },
            Led {
                control: Control::Pad(pad(1, 2)),
                colour: LedColour::Flashing { a: 0x17, b: 0x15 },
            },
            Led {
                control: Control::Pad(pad(1, 3)),
                colour: LedColour::Pulsing(0x25),
            },
        ]);
        assert_eq!(output.encode(), bytes);
        assert_eq!(Output::decode(&bytes), Some(output));
    }

    #[test]
    fn rgb_led_sysex() {
        let bytes = [
            0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x03, 0x03, 0x58, 0x7F, 0x00, 0x40, 0x03, 0x63,
            0x01, 0x02, 0x03, 0xF7,
        ];
        let output = Output::Leds(vec![
            Led {
                control: Control::Pad(pad(8, 8)),
                colour: LedColour::Rgb(127, 0, 64),
            },
            Led {
                control: Control::Logo,
                colour: LedColour::Rgb(1, 2, 3),
            },
        ]);
        assert_eq!(output.encode(), bytes);
        assert_eq!(Output::decode(&bytes), Some(output));
    }

    #[test]
    fn full_surface_redraw_fits_one_message() {
        let leds: Vec<Led> = Control::all()
            .map(|control| Led {
                control,
                colour: LedColour::Rgb(10, 20, 30),
            })
            .collect();
        let output = Output::Leds(leds);
        let bytes = output.encode();
        assert_eq!(bytes.len(), 6 + 1 + 81 * 5 + 1);
        assert_eq!(Output::decode(&bytes), Some(output));
    }

    #[test]
    fn data_bytes_never_have_the_high_bit_set() {
        let output = Output::Leds(vec![Led {
            control: Control::Logo,
            colour: LedColour::Rgb(255, 128, 200),
        }]);
        let bytes = output.encode();
        assert!(bytes[1..bytes.len() - 1].iter().all(|b| *b < 0x80));
    }

    #[test]
    fn malformed_output_is_rejected() {
        let led = |specs: &[u8]| {
            let mut m = vec![0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x03];
            m.extend(specs);
            m.push(0xF7);
            Output::decode(&m)
        };
        assert_eq!(led(&[]), Some(Output::Leds(vec![])));
        assert_eq!(led(&[0x03, 0x0B, 0x01, 0x02]), None);
        assert_eq!(led(&[0x04, 0x0B, 0x01]), None);
        assert_eq!(led(&[0x00, 0x0A, 0x01]), None);
        assert_eq!(
            Output::decode(&[0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x02, 0xF7]),
            None
        );
        assert_eq!(
            Output::decode(&[0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01]),
            None
        );
        assert_eq!(Output::decode(&[0x93, 11, 5]), None);
        assert_eq!(Output::decode(&[0x90, 10, 5]), None);
        assert_eq!(Output::decode(&[0x90, 11, 0x85]), None);
        assert_eq!(led(&[0x00, 0x0B, 0x85]), None);
    }

    #[test]
    fn led_sysex_with_more_than_81_specs_is_rejected() {
        let mut bytes = SYSEX_HEADER.to_vec();
        bytes.push(CMD_LEDS);
        for _ in 0..=MAX_LEDS_PER_MESSAGE {
            bytes.extend([0, 99, 5]);
        }
        bytes.push(SYSEX_END);
        assert_eq!(Output::decode(&bytes), None);
    }
}
