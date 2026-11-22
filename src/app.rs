use crate::launchpad::{Control, Input, Led, LedColour, Output, Pad};
use crate::midi_port::{MidiError, MidiPort};

/// The program on the other end of the Launchpad, writing to a Launchpad port and an instrument port.
pub trait App {
    /// Handles every waiting Launchpad message.
    fn poll(&mut self) -> Result<(), MidiError>;

    /// Returns the Launchpad to live mode.
    fn shutdown(&mut self) -> Result<(), MidiError>;
}

const HELD: LedColour = LedColour::Static(21);
const OFF: LedColour = LedColour::Static(0);
const CHANNEL: u8 = 0;
const VELOCITY: u8 = 100;

/// Placeholder until the sequencer exists: lights held pads and plays a note per pad.
pub struct DemoApp<L: MidiPort, I: MidiPort> {
    launchpad: L,
    instrument: I,
}

impl<L: MidiPort, I: MidiPort> DemoApp<L, I> {
    pub fn start(mut launchpad: L, instrument: I) -> Result<Self, MidiError> {
        launchpad.send(&Output::EnterProgrammerMode.encode())?;
        Ok(DemoApp {
            launchpad,
            instrument,
        })
    }

    fn light(&mut self, control: Control, colour: LedColour) -> Result<(), MidiError> {
        self.launchpad
            .send(&Output::Leds(vec![Led { control, colour }]).encode())
    }
}

/// Pad (1, 1) is note 36, rising left to right then bottom to top.
pub fn demo_note(pad: Pad) -> u8 {
    36 + 8 * (pad.row() - 1) + (pad.col() - 1)
}

impl<L: MidiPort, I: MidiPort> App for DemoApp<L, I> {
    fn poll(&mut self) -> Result<(), MidiError> {
        while let Some(message) = self.launchpad.try_recv()? {
            match Input::decode(&message) {
                Some(Input::PadPressed { pad, .. }) => {
                    self.light(Control::Pad(pad), HELD)?;
                    self.instrument
                        .send(&[0x90 | CHANNEL, demo_note(pad), VELOCITY])?;
                }
                Some(Input::PadReleased(pad)) => {
                    self.light(Control::Pad(pad), OFF)?;
                    self.instrument.send(&[0x80 | CHANNEL, demo_note(pad), 0])?;
                }
                Some(Input::ButtonPressed(button)) => self.light(Control::Button(button), HELD)?,
                Some(Input::ButtonReleased(button)) => self.light(Control::Button(button), OFF)?,
                Some(Input::Aftertouch { .. }) | None => {}
            }
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), MidiError> {
        self.launchpad.send(&Output::ExitProgrammerMode.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launchpad::Button;
    use crate::midi_port::MemoryPort;
    use crate::simulator::Simulator;
    use crate::testing::{note, note_off, note_on};

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    struct Rig {
        sim: Simulator<MemoryPort>,
        app: DemoApp<MemoryPort, MemoryPort>,
        instrument: MemoryPort,
    }

    impl Rig {
        fn new() -> Rig {
            let (app_lp, device) = MemoryPort::pair();
            let (app_inst, instrument) = MemoryPort::pair();
            let mut rig = Rig {
                sim: Simulator::new(device),
                app: DemoApp::start(app_lp, app_inst).unwrap(),
                instrument,
            };
            rig.sync();
            rig
        }

        fn sync(&mut self) {
            self.app.poll().unwrap();
            self.sim.poll().unwrap();
        }

        fn played(&mut self) -> Vec<Vec<u8>> {
            std::iter::from_fn(|| self.instrument.try_recv().unwrap()).collect()
        }
    }

    #[test]
    fn start_enters_programmer_mode_and_shutdown_leaves_it() {
        let mut rig = Rig::new();
        assert!(rig.sim.is_programmer_mode());
        rig.app.shutdown().unwrap();
        rig.sync();
        assert!(!rig.sim.is_programmer_mode());
    }

    #[test]
    fn held_pads_light_and_play_a_note() {
        let mut rig = Rig::new();
        let p = pad(1, 1);
        rig.sim.press(p, 127).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Pad(p)), HELD);
        rig.sim.release(p).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Pad(p)), OFF);
        assert_eq!(
            rig.played(),
            vec![note_on(1, note("C1"), 100), note_off(1, note("C1"))]
        );
    }

    #[test]
    fn notes_rise_across_then_up() {
        assert_eq!(demo_note(pad(1, 1)), 36);
        assert_eq!(demo_note(pad(1, 8)), 43);
        assert_eq!(demo_note(pad(2, 1)), 44);
        assert_eq!(demo_note(pad(8, 8)), 99);
    }

    #[test]
    fn held_buttons_light_without_playing() {
        let mut rig = Rig::new();
        let b = Button::CaptureMidi;
        rig.sim.press_button(b).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Button(b)), HELD);
        rig.sim.release_button(b).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Button(b)), OFF);
        assert!(rig.played().is_empty());
    }
}
