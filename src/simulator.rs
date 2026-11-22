use std::collections::HashSet;
use std::fmt;

use crate::launchpad::{Button, Control, Input, Led, LedColour, Output, Pad, PaletteLight};
use crate::midi_port::{MidiError, MidiPort};

const OFF: LedColour = LedColour::Static(0);
const REALTIME: [u8; 4] = [0xF8, 0xFA, 0xFB, 0xFC];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimError {
    Midi(MidiError),
    /// The real device would not understand this message.
    Rejected(Vec<u8>),
    /// A lighting message arrived while the device was in live mode.
    NotInProgrammerMode(Vec<u8>),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimError::Midi(e) => e.fmt(f),
            SimError::Rejected(m) => write!(f, "Launchpad rejected {m:02X?}"),
            SimError::NotInProgrammerMode(m) => {
                write!(f, "Launchpad not in programmer mode for {m:02X?}")
            }
        }
    }
}

impl std::error::Error for SimError {}

impl From<MidiError> for SimError {
    fn from(e: MidiError) -> Self {
        SimError::Midi(e)
    }
}

/// An in-memory Launchpad X in programmer mode, on the device end of a `MidiPort`.
/// Live mode is not modelled: in live mode presses send nothing.
pub struct Simulator<P: MidiPort> {
    port: P,
    programmer_mode: bool,
    /// `[row - 1][col - 1]`; row 9 is the top row, col 9 the right column.
    frame: [[LedColour; 9]; 9],
    held: HashSet<Control>,
}

impl<P: MidiPort> Simulator<P> {
    pub fn new(port: P) -> Self {
        Simulator {
            port,
            programmer_mode: false,
            frame: [[OFF; 9]; 9],
            held: HashSet::new(),
        }
    }

    pub fn is_programmer_mode(&self) -> bool {
        self.programmer_mode
    }

    pub fn led(&self, control: Control) -> LedColour {
        let (row, col) = position(control);
        self.frame[row][col]
    }

    pub fn is_held(&self, control: Control) -> bool {
        self.held.contains(&control)
    }

    /// Handles every waiting message, stopping at the first one the device would reject.
    pub fn poll(&mut self) -> Result<(), SimError> {
        while let Some(message) = self.port.try_recv()? {
            self.handle(message)?;
        }
        Ok(())
    }

    fn handle(&mut self, message: Vec<u8>) -> Result<(), SimError> {
        if let [byte] = message[..]
            && REALTIME.contains(&byte)
        {
            return Ok(());
        }
        let Some(output) = Output::decode(&message) else {
            return Err(SimError::Rejected(message));
        };
        match output {
            Output::EnterProgrammerMode => {
                self.programmer_mode = true;
                self.frame = [[OFF; 9]; 9];
            }
            Output::ExitProgrammerMode => {
                self.programmer_mode = false;
                self.frame = [[OFF; 9]; 9];
            }
            _ if !self.programmer_mode => return Err(SimError::NotInProgrammerMode(message)),
            Output::Light { control, light } => {
                let colour = match light {
                    PaletteLight::Static(c) => LedColour::Static(c),
                    PaletteLight::Pulsing(c) => LedColour::Pulsing(c),
                    PaletteLight::Flashing(b) => {
                        let a = match self.led(control) {
                            LedColour::Static(a)
                            | LedColour::Pulsing(a)
                            | LedColour::Flashing { a, .. } => a,
                            LedColour::Rgb(..) => 0,
                        };
                        LedColour::Flashing { a, b }
                    }
                };
                self.set(control, colour);
            }
            Output::Leds(leds) => {
                for Led { control, colour } in leds {
                    self.set(control, colour);
                }
            }
        }
        Ok(())
    }

    fn set(&mut self, control: Control, colour: LedColour) {
        let (row, col) = position(control);
        self.frame[row][col] = colour;
    }

    /// Velocity 1–127.
    pub fn press(&mut self, pad: Pad, velocity: u8) -> Result<(), MidiError> {
        assert!((1..=127).contains(&velocity), "velocity {velocity}");
        self.press_control(Control::Pad(pad), Input::PadPressed { pad, velocity })
    }

    pub fn release(&mut self, pad: Pad) -> Result<(), MidiError> {
        self.release_control(Control::Pad(pad), Input::PadReleased(pad))
    }

    /// Pressure 0–127, on a held pad.
    pub fn aftertouch(&mut self, pad: Pad, pressure: u8) -> Result<(), MidiError> {
        assert!(pressure <= 127, "pressure {pressure}");
        assert!(self.is_held(Control::Pad(pad)), "{pad:?} is not held");
        self.send(Input::Aftertouch { pad, pressure })
    }

    pub fn press_button(&mut self, button: Button) -> Result<(), MidiError> {
        self.press_control(Control::Button(button), Input::ButtonPressed(button))
    }

    pub fn release_button(&mut self, button: Button) -> Result<(), MidiError> {
        self.release_control(Control::Button(button), Input::ButtonReleased(button))
    }

    fn press_control(&mut self, control: Control, input: Input) -> Result<(), MidiError> {
        assert!(self.held.insert(control), "{control:?} is already held");
        self.send(input)
    }

    fn release_control(&mut self, control: Control, input: Input) -> Result<(), MidiError> {
        assert!(self.held.remove(&control), "{control:?} is not held");
        self.send(input)
    }

    fn send(&mut self, input: Input) -> Result<(), MidiError> {
        if self.programmer_mode {
            self.port.send(&input.encode())?;
        }
        Ok(())
    }
}

fn position(control: Control) -> (usize, usize) {
    let index = control.index() as usize;
    (index / 10 - 1, index % 10 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_port::MemoryPort;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn setup() -> (MemoryPort, Simulator<MemoryPort>) {
        let (app, device) = MemoryPort::pair();
        (app, Simulator::new(device))
    }

    fn programmer_mode() -> (MemoryPort, Simulator<MemoryPort>) {
        let (mut app, mut sim) = setup();
        app.send(&Output::EnterProgrammerMode.encode()).unwrap();
        sim.poll().unwrap();
        (app, sim)
    }

    fn received(app: &mut MemoryPort) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| app.try_recv().unwrap()).collect()
    }

    #[test]
    fn starts_in_live_mode_with_every_led_off() {
        let (_app, sim) = setup();
        assert!(!sim.is_programmer_mode());
        assert!(Control::all().all(|c| sim.led(c) == OFF));
    }

    #[test]
    fn programmer_mode_sysex_switches_mode() {
        let (mut app, mut sim) = programmer_mode();
        assert!(sim.is_programmer_mode());
        app.send(&Output::ExitProgrammerMode.encode()).unwrap();
        sim.poll().unwrap();
        assert!(!sim.is_programmer_mode());
    }

    #[test]
    fn palette_note_and_cc_light_the_frame() {
        let (mut app, mut sim) = programmer_mode();
        app.send(&[0x90, 11, 5]).unwrap();
        app.send(&[0xB2, 99, 53]).unwrap();
        app.send(&[0xB0, 19, 21]).unwrap();
        sim.poll().unwrap();
        assert_eq!(sim.led(Control::Pad(pad(1, 1))), LedColour::Static(5));
        assert_eq!(sim.led(Control::Logo), LedColour::Pulsing(53));
        assert_eq!(
            sim.led(Control::Button(Button::Scene(1))),
            LedColour::Static(21)
        );
    }

    #[test]
    fn flashing_note_alternates_with_the_previous_colour() {
        let (mut app, mut sim) = programmer_mode();
        app.send(&[0x90, 81, 5]).unwrap();
        app.send(&[0x91, 81, 19]).unwrap();
        sim.poll().unwrap();
        assert_eq!(
            sim.led(Control::Pad(pad(8, 1))),
            LedColour::Flashing { a: 5, b: 19 }
        );
    }

    #[test]
    fn led_sysex_lights_every_control() {
        let (mut app, mut sim) = programmer_mode();
        let leds = Control::all()
            .map(|control| Led {
                control,
                colour: LedColour::Rgb(control.index(), 0, 127),
            })
            .collect();
        app.send(&Output::Leds(leds).encode()).unwrap();
        sim.poll().unwrap();
        for control in Control::all() {
            assert_eq!(sim.led(control), LedColour::Rgb(control.index(), 0, 127));
        }
    }

    #[test]
    fn entering_programmer_mode_clears_the_frame() {
        let (mut app, mut sim) = programmer_mode();
        app.send(&[0x90, 11, 5]).unwrap();
        app.send(&Output::EnterProgrammerMode.encode()).unwrap();
        sim.poll().unwrap();
        assert_eq!(sim.led(Control::Pad(pad(1, 1))), OFF);
    }

    #[test]
    fn clock_is_accepted() {
        let (mut app, mut sim) = programmer_mode();
        for byte in REALTIME {
            app.send(&[byte]).unwrap();
        }
        assert_eq!(sim.poll(), Ok(()));
    }

    #[test]
    fn malformed_messages_are_rejected() {
        let (mut app, mut sim) = programmer_mode();
        for message in [
            vec![0x93, 11, 5],
            vec![0x90, 10, 5],
            vec![0x90, 11, 0x85],
            vec![0x90, 11],
            vec![
                0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x03, 0x04, 0x0B, 0x01, 0xF7,
            ],
            vec![0xF0, 0x00, 0x20, 0x29, 0x02, 0x0D, 0x0E, 0x01, 0xF7],
            vec![0xF9],
        ] {
            app.send(&message).unwrap();
            assert_eq!(sim.poll(), Err(SimError::Rejected(message)));
        }
    }

    #[test]
    fn poll_stops_at_a_rejected_message() {
        let (mut app, mut sim) = programmer_mode();
        app.send(&[0x93, 11, 5]).unwrap();
        app.send(&[0x90, 11, 5]).unwrap();
        assert!(sim.poll().is_err());
        assert_eq!(sim.led(Control::Pad(pad(1, 1))), OFF);
        sim.poll().unwrap();
        assert_eq!(sim.led(Control::Pad(pad(1, 1))), LedColour::Static(5));
    }

    #[test]
    fn lighting_in_live_mode_is_rejected() {
        let (mut app, mut sim) = setup();
        app.send(&[0x90, 11, 5]).unwrap();
        assert_eq!(
            sim.poll(),
            Err(SimError::NotInProgrammerMode(vec![0x90, 11, 5]))
        );
    }

    #[test]
    fn pad_press_hold_and_release_send_notes() {
        let (mut app, mut sim) = programmer_mode();
        let p = pad(3, 4);
        sim.press(p, 100).unwrap();
        assert!(sim.is_held(Control::Pad(p)));
        sim.aftertouch(p, 42).unwrap();
        sim.release(p).unwrap();
        assert!(!sim.is_held(Control::Pad(p)));
        assert_eq!(
            received(&mut app),
            vec![vec![0x90, 34, 100], vec![0xA0, 34, 42], vec![0x90, 34, 0]]
        );
    }

    #[test]
    fn buttons_send_control_changes() {
        let (mut app, mut sim) = programmer_mode();
        sim.press_button(Button::Session).unwrap();
        sim.release_button(Button::Session).unwrap();
        assert_eq!(
            received(&mut app),
            vec![vec![0xB0, 95, 127], vec![0xB0, 95, 0]]
        );
    }

    #[test]
    fn several_pads_can_be_held_at_once() {
        let (mut app, mut sim) = programmer_mode();
        sim.press(pad(1, 1), 10).unwrap();
        sim.press(pad(8, 8), 127).unwrap();
        sim.release(pad(1, 1)).unwrap();
        assert!(sim.is_held(Control::Pad(pad(8, 8))));
        assert_eq!(
            received(&mut app),
            vec![vec![0x90, 11, 10], vec![0x90, 88, 127], vec![0x90, 11, 0]]
        );
    }

    #[test]
    fn presses_in_live_mode_send_nothing() {
        let (mut app, mut sim) = setup();
        sim.press(pad(1, 1), 100).unwrap();
        sim.release(pad(1, 1)).unwrap();
        assert!(received(&mut app).is_empty());
    }

    #[test]
    #[should_panic(expected = "is not held")]
    fn aftertouch_needs_a_held_pad() {
        let (_app, mut sim) = programmer_mode();
        sim.aftertouch(pad(1, 1), 10).unwrap();
    }

    #[test]
    #[should_panic(expected = "velocity 0")]
    fn press_needs_a_nonzero_velocity() {
        let (_app, mut sim) = programmer_mode();
        sim.press(pad(1, 1), 0).unwrap();
    }
}
