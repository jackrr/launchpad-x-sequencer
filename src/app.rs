use crate::clock::Tick;
use crate::launchpad::{Button, Control, Input, Led, LedColour, Output, Pad};
use crate::midi_port::{MidiError, MidiPort};
use crate::model::{Project, Track};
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
pub const STEP_ON: LedColour = LedColour::Static(23);
pub const PLAYHEAD: LedColour = LedColour::Static(3);
pub const BPM: f64 = 120.0;
/// The pad row showing track 1's first 8 steps.
pub const STEP_ROW: u8 = 8;
const CHANNEL: u8 = 0;
const VELOCITY: u8 = 100;
const CLOCK: u8 = 0xF8;
const START: u8 = 0xFA;
const STOP: u8 = 0xFC;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    /// Start goes out on the next tick.
    Starting,
    Playing {
        started_at: Tick,
    },
}

/// Sends clock continuously, plays track 1 while Session is on, and plays held pads live.
pub struct Sequencer<L: MidiPort, I: MidiPort> {
    launchpad: L,
    instrument: I,
    scheduler: Scheduler,
    project: Project,
    transport: Transport,
    position: Option<Tick>,
}

impl<L: MidiPort, I: MidiPort> Sequencer<L, I> {
    pub fn start(mut launchpad: L, instrument: I, project: Project) -> Result<Self, MidiError> {
        launchpad.send(&Output::EnterProgrammerMode.encode())?;
        let mut sequencer = Sequencer {
            launchpad,
            instrument,
            scheduler: Scheduler::new(),
            project,
            transport: Transport::Stopped,
            position: None,
        };
        sequencer.light(Control::Button(Button::Session), STOPPED)?;
        sequencer.draw_steps()?;
        Ok(sequencer)
    }

    /// Ticks since play; 0 is step 1. `None` while stopped.
    pub fn position(&self) -> Option<Tick> {
        self.position
    }

    /// Index of track 1's playing step. `None` while stopped.
    pub fn playhead(&self) -> Option<usize> {
        self.position.map(|p| self.track().playhead(p))
    }

    fn track(&self) -> &Track {
        &self.project.tracks[0]
    }

    fn light(&mut self, control: Control, colour: LedColour) -> Result<(), MidiError> {
        self.launchpad
            .send(&Output::Leds(vec![Led { control, colour }]).encode())
    }

    fn draw_steps(&mut self) -> Result<(), MidiError> {
        let playhead = self.playhead();
        let leds = (0..8)
            .map(|i| Led {
                control: Control::Pad(Pad::new(STEP_ROW, i as u8 + 1).unwrap()),
                colour: self.step_colour(i, playhead),
            })
            .collect();
        self.launchpad.send(&Output::Leds(leds).encode())
    }

    fn step_colour(&self, step: usize, playhead: Option<usize>) -> LedColour {
        let track = self.track();
        if playhead == Some(step) {
            PLAYHEAD
        } else if step < track.length && track.current().steps[step].active {
            STEP_ON
        } else {
            OFF
        }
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
        self.scheduler.all_notes_off(&mut self.instrument)?;
        self.draw_steps()
    }

    fn play_step(&mut self, now: Tick, position: Tick) -> Result<(), MidiError> {
        let track = &self.project.tracks[0];
        let Some(step) = track.step_starting(position).filter(|s| s.active) else {
            return Ok(());
        };
        for note in &step.notes {
            self.scheduler.note(
                &mut self.instrument,
                now,
                track.channel,
                note.pitch,
                note.velocity,
                note.ticks(track.step_length),
            )?;
        }
        Ok(())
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
                Some(Input::PadPressed { pad, .. } | Input::PadReleased(pad))
                    if pad.row() == STEP_ROW => {}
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
            let before = self.playhead();
            let position = now - started_at;
            self.position = Some(position);
            self.play_step(now, position)?;
            if self.playhead() != before {
                self.draw_steps()?;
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
    use crate::clock::PPQN;
    use crate::model::{Note, Step, StepLength};
    use crate::testing::{Frame, Harness, note, note_off, note_on};

    const SESSION: Control = Control::Button(Button::Session);

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn step_row(h: &Harness) -> Vec<LedColour> {
        let frame = Frame::capture(&h.sim);
        (1..=8)
            .map(|col| frame.led(Control::Pad(pad(STEP_ROW, col))))
            .collect()
    }

    #[test]
    fn start_enters_programmer_mode_and_shutdown_leaves_it() {
        let mut h = Harness::new();
        assert!(h.sim.is_programmer_mode());
        h.app.shutdown().unwrap();
        h.sync();
        assert!(!h.sim.is_programmer_mode());
    }

    #[test]
    fn clock_is_sent_every_tick_while_stopped() {
        let mut h = Harness::new();
        h.advance(PPQN);
        let sent = h.instrument.sent();
        assert_eq!(sent.len(), 24);
        assert!(sent.iter().all(|(_, m)| m == &[CLOCK]));
        assert_eq!(h.app.position(), None);
    }

    #[test]
    fn play_sends_start_on_the_next_tick_before_its_clock_and_step_1() {
        let mut h = Harness::new();
        h.advance(5);
        h.instrument.clear();
        h.session();
        assert!(h.instrument.sent().is_empty(), "nothing until the tick");
        h.advance(1);
        assert_eq!(
            h.instrument.sent(),
            vec![
                (6, vec![START]),
                (6, vec![CLOCK]),
                (6, note_on(1, note("C3"), 100))
            ]
        );
        assert_eq!(h.app.position(), Some(0));
    }

    #[test]
    fn session_then_2_beats_plays_the_arpeggio_and_the_playhead_reaches_the_rest() {
        let mut h = Harness::new();
        h.session();
        h.advance_beats(2);
        h.sim.poll().unwrap();
        assert_eq!(h.app.playhead(), Some(7));
        assert_eq!(
            Frame::capture(&h.sim).columns_where(|c| c == PLAYHEAD),
            vec![8]
        );
        let ons: Vec<_> = h
            .instrument
            .notes()
            .into_iter()
            .filter(|(_, m)| m[0] & 0xF0 == 0x90)
            .collect();
        assert_eq!(
            ons,
            ["C3", "E3", "G3", "C4", "G3", "E3", "C3"]
                .iter()
                .enumerate()
                .map(|(i, n)| (1 + 6 * i as Tick, note_on(1, note(n), 100)))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn each_note_lasts_one_step() {
        let mut h = Harness::new();
        h.session();
        h.advance(13);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (1, note_on(1, note("C3"), 100)),
                (7, note_off(1, note("C3"))),
                (7, note_on(1, note("E3"), 100)),
                (13, note_off(1, note("E3"))),
                (13, note_on(1, note("G3"), 100)),
            ]
        );
    }

    #[test]
    fn the_pattern_loops_after_8_steps() {
        let mut h = Harness::new();
        h.session();
        h.advance(48);
        h.instrument.clear();
        h.advance(1);
        assert_eq!(h.app.playhead(), Some(0));
        assert_eq!(
            h.instrument.notes(),
            vec![(49, note_on(1, note("C3"), 100))]
        );
    }

    #[test]
    fn playback_follows_the_track_channel_step_length_and_note_lengths() {
        let mut project = Project::default();
        let track = &mut project.tracks[0];
        track.channel = 3;
        track.length = 2;
        track.step_length = StepLength::Eighth;
        track.patterns[0].steps[0] = Step::with(vec![
            Note::new(60, 90),
            Note {
                pitch: 64,
                velocity: 50,
                length: 3,
            },
        ]);
        let mut h = Harness::with(project);
        h.session();
        h.advance(25);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (1, note_on(4, 60, 90)),
                (1, note_on(4, 64, 50)),
                (7, note_off(4, 64)),
                (13, note_off(4, 60)),
                (25, note_on(4, 60, 90)),
                (25, note_on(4, 64, 50)),
            ]
        );
    }

    #[test]
    fn inactive_steps_keep_their_notes_silent() {
        let mut project = Project::default();
        project.tracks[0].patterns[0].steps[0] = Step {
            active: false,
            notes: vec![Note::new(60, 100)],
        };
        let mut h = Harness::with(project);
        h.session();
        h.advance(PPQN);
        assert!(h.instrument.notes().is_empty());
    }

    #[test]
    fn step_row_shows_active_steps_and_the_playhead() {
        let mut h = Harness::new();
        let mut expected = vec![STEP_ON; 7];
        expected.push(OFF);
        assert_eq!(step_row(&h), expected, "stopped: no playhead");
        h.session();
        h.advance(7);
        h.sim.poll().unwrap();
        expected[1] = PLAYHEAD;
        assert_eq!(step_row(&h), expected);
        h.session();
        expected[1] = STEP_ON;
        assert_eq!(step_row(&h), expected, "stop clears the playhead");
    }

    #[test]
    fn stop_sends_stop_ends_sounding_notes_and_clock_continues() {
        let mut h = Harness::new();
        h.session();
        h.advance(3);
        h.instrument.clear();
        h.session();
        assert_eq!(
            h.instrument.sent(),
            vec![
                (3, vec![STOP]),
                (3, note_off(1, 60)),
                (3, vec![0xB0, 123, 0])
            ]
        );
        assert_eq!(h.app.position(), None);
        h.instrument.clear();
        h.advance(PPQN);
        assert_eq!(h.instrument.sent().len(), 24);
        assert!(h.instrument.sent_without_clock().is_empty());
    }

    #[test]
    fn play_again_restarts_at_step_1() {
        let mut h = Harness::new();
        h.session();
        h.advance(30);
        h.session();
        h.advance(7);
        h.session();
        h.instrument.clear();
        h.advance(1);
        assert_eq!(h.app.position(), Some(0));
        assert_eq!(
            h.instrument.sent(),
            vec![
                (38, vec![START]),
                (38, vec![CLOCK]),
                (38, note_on(1, 60, 100))
            ]
        );
    }

    #[test]
    fn stopping_before_the_next_tick_cancels_play() {
        let mut h = Harness::new();
        h.session();
        h.session();
        h.advance(PPQN);
        assert!(h.instrument.sent_without_clock().is_empty());
        assert_eq!(h.sim.led(SESSION), STOPPED);
    }

    #[test]
    fn session_lights_green_while_playing_and_dim_while_stopped() {
        let mut h = Harness::new();
        assert_eq!(h.sim.led(SESSION), STOPPED);
        h.session();
        h.advance(1);
        h.sim.poll().unwrap();
        assert_eq!(h.sim.led(SESSION), PLAYING);
        h.session();
        assert_eq!(h.sim.led(SESSION), STOPPED);
    }

    #[test]
    fn shutdown_while_playing_stops_first() {
        let mut h = Harness::new();
        h.session();
        h.advance(1);
        h.instrument.clear();
        h.app.shutdown().unwrap();
        assert_eq!(
            h.instrument.sent(),
            vec![
                (1, vec![STOP]),
                (1, note_off(1, 60)),
                (1, vec![0xB0, 123, 0])
            ]
        );
    }

    #[test]
    fn held_pads_light_and_play_a_note() {
        let mut h = Harness::new();
        let p = pad(1, 1);
        h.press(p);
        assert_eq!(h.sim.led(Control::Pad(p)), HELD);
        h.release(p);
        assert_eq!(h.sim.led(Control::Pad(p)), OFF);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(1, note("C1"), 100)),
                (0, note_off(1, note("C1")))
            ]
        );
    }

    #[test]
    fn step_row_pads_do_nothing_yet() {
        let mut h = Harness::new();
        let before = Frame::capture(&h.sim);
        h.press(pad(STEP_ROW, 2));
        assert_eq!(Frame::capture(&h.sim), before);
        h.release(pad(STEP_ROW, 2));
        assert_eq!(Frame::capture(&h.sim), before);
        assert!(h.instrument.sent().is_empty());
    }

    #[test]
    fn notes_rise_across_then_up() {
        assert_eq!(live_note(pad(1, 1)), 36);
        assert_eq!(live_note(pad(1, 8)), 43);
        assert_eq!(live_note(pad(2, 1)), 44);
        assert_eq!(live_note(pad(7, 8)), 91);
    }

    #[test]
    fn other_held_buttons_light_without_playing() {
        let mut h = Harness::new();
        let b = Button::CaptureMidi;
        h.sim.press_button(b).unwrap();
        h.sync();
        assert_eq!(h.sim.led(Control::Button(b)), HELD);
        h.sim.release_button(b).unwrap();
        h.sync();
        assert_eq!(h.sim.led(Control::Button(b)), OFF);
        assert!(h.instrument.sent().is_empty());
    }
}
