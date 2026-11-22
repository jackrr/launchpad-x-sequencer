use crate::clock::{PPQN, Tick};
use crate::launchpad::{Button, Control, Input, Led, LedColour, Output, Pad};
use crate::midi_port::{MidiError, MidiPort};
use crate::scheduler::Scheduler;

/// The program on the other end of the Launchpad, writing to a Launchpad port and an instrument port.
pub trait App {
    /// Handles every waiting Launchpad message.
    fn poll(&mut self) -> Result<(), MidiError>;

    /// Called once per clock tick, in order.
    fn tick(&mut self, now: Tick) -> Result<(), MidiError>;

    /// Returns the Launchpad to live mode.
    fn shutdown(&mut self) -> Result<(), MidiError>;
}

pub const HELD: LedColour = LedColour::Static(21);
pub const OFF: LedColour = LedColour::Static(0);
pub const PLAYING: LedColour = LedColour::Static(21);
pub const STOPPED: LedColour = LedColour::Static(1);
pub const BPM: f64 = 120.0;
const CHANNEL: u8 = 0;
const VELOCITY: u8 = 100;
const CLOCK: u8 = 0xF8;
const START: u8 = 0xFA;
const STOP: u8 = 0xFC;
/// Placeholder until tracks exist: C3 on every beat, a 1/16 long.
const PULSE_NOTE: u8 = 60;
const PULSE_LENGTH: Tick = PPQN / 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    /// Start goes out on the next tick.
    Starting,
    Playing {
        started_at: Tick,
    },
}

/// Sends clock continuously, plays and stops with Session, and plays held pads live.
pub struct Sequencer<L: MidiPort, I: MidiPort> {
    launchpad: L,
    instrument: I,
    scheduler: Scheduler,
    transport: Transport,
    position: Option<Tick>,
}

impl<L: MidiPort, I: MidiPort> Sequencer<L, I> {
    pub fn start(mut launchpad: L, instrument: I) -> Result<Self, MidiError> {
        launchpad.send(&Output::EnterProgrammerMode.encode())?;
        let mut sequencer = Sequencer {
            launchpad,
            instrument,
            scheduler: Scheduler::new(),
            transport: Transport::Stopped,
            position: None,
        };
        sequencer.light(Control::Button(Button::Session), STOPPED)?;
        Ok(sequencer)
    }

    /// Ticks since play; 0 is step 1. `None` while stopped.
    pub fn position(&self) -> Option<Tick> {
        self.position
    }

    fn light(&mut self, control: Control, colour: LedColour) -> Result<(), MidiError> {
        self.launchpad
            .send(&Output::Leds(vec![Led { control, colour }]).encode())
    }

    fn play_or_stop(&mut self) -> Result<(), MidiError> {
        match self.transport {
            Transport::Stopped => {
                self.transport = Transport::Starting;
                self.light(Control::Button(Button::Session), PLAYING)
            }
            Transport::Starting => {
                self.transport = Transport::Stopped;
                self.light(Control::Button(Button::Session), STOPPED)
            }
            Transport::Playing { .. } => {
                self.stop()?;
                self.light(Control::Button(Button::Session), STOPPED)
            }
        }
    }

    fn stop(&mut self) -> Result<(), MidiError> {
        self.transport = Transport::Stopped;
        self.position = None;
        self.instrument.send(&[STOP])?;
        self.scheduler.all_notes_off(&mut self.instrument)
    }
}

/// Pad (1, 1) is note 36, rising left to right then bottom to top.
pub fn live_note(pad: Pad) -> u8 {
    36 + 8 * (pad.row() - 1) + (pad.col() - 1)
}

impl<L: MidiPort, I: MidiPort> App for Sequencer<L, I> {
    fn poll(&mut self) -> Result<(), MidiError> {
        while let Some(message) = self.launchpad.try_recv()? {
            match Input::decode(&message) {
                Some(Input::PadPressed { pad, .. }) => {
                    self.light(Control::Pad(pad), HELD)?;
                    self.instrument
                        .send(&[0x90 | CHANNEL, live_note(pad), VELOCITY])?;
                }
                Some(Input::PadReleased(pad)) => {
                    self.light(Control::Pad(pad), OFF)?;
                    self.instrument.send(&[0x80 | CHANNEL, live_note(pad), 0])?;
                }
                Some(Input::ButtonPressed(Button::Session)) => self.play_or_stop()?,
                Some(Input::ButtonReleased(Button::Session)) => {}
                Some(Input::ButtonPressed(button)) => self.light(Control::Button(button), HELD)?,
                Some(Input::ButtonReleased(button)) => self.light(Control::Button(button), OFF)?,
                Some(Input::Aftertouch { .. }) | None => {}
            }
        }
        Ok(())
    }

    fn tick(&mut self, now: Tick) -> Result<(), MidiError> {
        if self.transport == Transport::Starting {
            self.instrument.send(&[START])?;
            self.transport = Transport::Playing { started_at: now };
        }
        self.instrument.send(&[CLOCK])?;
        self.scheduler.release_due(&mut self.instrument, now)?;
        if let Transport::Playing { started_at } = self.transport {
            let position = now - started_at;
            self.position = Some(position);
            if position.is_multiple_of(PPQN) {
                self.scheduler.note(
                    &mut self.instrument,
                    now,
                    CHANNEL,
                    PULSE_NOTE,
                    VELOCITY,
                    PULSE_LENGTH,
                )?;
            }
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), MidiError> {
        if let Transport::Playing { .. } = self.transport {
            self.stop()?;
        }
        self.launchpad.send(&Output::ExitProgrammerMode.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_port::MemoryPort;
    use crate::simulator::Simulator;
    use crate::testing::{FakeClock, RecordingPort, note, note_off, note_on};

    const SESSION: Control = Control::Button(Button::Session);

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    struct Rig {
        sim: Simulator<MemoryPort>,
        app: Sequencer<MemoryPort, RecordingPort>,
        clock: FakeClock,
        instrument: RecordingPort,
    }

    impl Rig {
        fn new() -> Rig {
            let (app_lp, device) = MemoryPort::pair();
            let clock = FakeClock::new();
            let instrument = clock.recording_port();
            let mut rig = Rig {
                sim: Simulator::new(device),
                app: Sequencer::start(app_lp, instrument.clone()).unwrap(),
                clock,
                instrument,
            };
            rig.sync();
            rig
        }

        fn sync(&mut self) {
            self.app.poll().unwrap();
            self.sim.poll().unwrap();
        }

        fn advance(&mut self, ticks: Tick) {
            let app = &mut self.app;
            self.clock.advance(ticks, &mut |t| app.tick(t).unwrap());
        }

        fn session(&mut self) {
            self.sim.press_button(Button::Session).unwrap();
            self.sim.release_button(Button::Session).unwrap();
            self.sync();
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
    fn clock_is_sent_every_tick_while_stopped() {
        let mut rig = Rig::new();
        rig.advance(PPQN);
        let sent = rig.instrument.sent();
        assert_eq!(sent.len(), 24);
        assert!(sent.iter().all(|(_, m)| m == &[CLOCK]));
        assert_eq!(rig.app.position(), None);
    }

    #[test]
    fn play_sends_start_on_the_next_tick_before_its_clock_and_step_1() {
        let mut rig = Rig::new();
        rig.advance(5);
        rig.instrument.clear();
        rig.session();
        assert!(rig.instrument.sent().is_empty(), "nothing until the tick");
        rig.advance(1);
        assert_eq!(
            rig.instrument.sent(),
            vec![
                (6, vec![START]),
                (6, vec![CLOCK]),
                (6, note_on(1, note("C3"), 100))
            ]
        );
        assert_eq!(rig.app.position(), Some(0));
    }

    #[test]
    fn playing_pulses_c3_each_beat_for_a_sixteenth() {
        let mut rig = Rig::new();
        rig.session();
        rig.advance(2 * PPQN);
        assert_eq!(
            rig.instrument.notes(),
            vec![
                (1, note_on(1, 60, 100)),
                (7, note_off(1, 60)),
                (25, note_on(1, 60, 100)),
                (31, note_off(1, 60)),
            ]
        );
        assert_eq!(rig.app.position(), Some(2 * PPQN - 1));
    }

    #[test]
    fn stop_sends_stop_ends_sounding_notes_and_clock_continues() {
        let mut rig = Rig::new();
        rig.session();
        rig.advance(3);
        rig.instrument.clear();
        rig.session();
        assert_eq!(
            rig.instrument.sent(),
            vec![
                (3, vec![STOP]),
                (3, note_off(1, 60)),
                (3, vec![0xB0, 123, 0])
            ]
        );
        assert_eq!(rig.app.position(), None);
        rig.instrument.clear();
        rig.advance(PPQN);
        assert_eq!(rig.instrument.sent().len(), 24);
        assert!(rig.instrument.sent_without_clock().is_empty());
    }

    #[test]
    fn play_again_restarts_at_step_1() {
        let mut rig = Rig::new();
        rig.session();
        rig.advance(30);
        rig.session();
        rig.advance(7);
        rig.session();
        rig.instrument.clear();
        rig.advance(1);
        assert_eq!(rig.app.position(), Some(0));
        assert_eq!(
            rig.instrument.sent(),
            vec![
                (38, vec![START]),
                (38, vec![CLOCK]),
                (38, note_on(1, 60, 100))
            ]
        );
    }

    #[test]
    fn stopping_before_the_next_tick_cancels_play() {
        let mut rig = Rig::new();
        rig.session();
        rig.session();
        rig.advance(PPQN);
        assert!(rig.instrument.sent_without_clock().is_empty());
        assert_eq!(rig.sim.led(SESSION), STOPPED);
    }

    #[test]
    fn session_lights_green_while_playing_and_dim_while_stopped() {
        let mut rig = Rig::new();
        assert_eq!(rig.sim.led(SESSION), STOPPED);
        rig.session();
        rig.advance(1);
        rig.sim.poll().unwrap();
        assert_eq!(rig.sim.led(SESSION), PLAYING);
        rig.session();
        assert_eq!(rig.sim.led(SESSION), STOPPED);
    }

    #[test]
    fn shutdown_while_playing_stops_first() {
        let mut rig = Rig::new();
        rig.session();
        rig.advance(1);
        rig.instrument.clear();
        rig.app.shutdown().unwrap();
        assert_eq!(
            rig.instrument.sent(),
            vec![
                (1, vec![STOP]),
                (1, note_off(1, 60)),
                (1, vec![0xB0, 123, 0])
            ]
        );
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
            rig.instrument.notes(),
            vec![
                (0, note_on(1, note("C1"), 100)),
                (0, note_off(1, note("C1")))
            ]
        );
    }

    #[test]
    fn notes_rise_across_then_up() {
        assert_eq!(live_note(pad(1, 1)), 36);
        assert_eq!(live_note(pad(1, 8)), 43);
        assert_eq!(live_note(pad(2, 1)), 44);
        assert_eq!(live_note(pad(8, 8)), 99);
    }

    #[test]
    fn other_held_buttons_light_without_playing() {
        let mut rig = Rig::new();
        let b = Button::CaptureMidi;
        rig.sim.press_button(b).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Button(b)), HELD);
        rig.sim.release_button(b).unwrap();
        rig.sync();
        assert_eq!(rig.sim.led(Control::Button(b)), OFF);
        assert!(rig.instrument.sent().is_empty());
    }
}
