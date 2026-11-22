use std::collections::HashMap;

use crate::clock::Tick;
use crate::edit_view::{Area, EditView, HUES};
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
pub const BPM: f64 = 120.0;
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

/// Sends clock continuously, plays track 1 while Session is on, and shows it in the edit view.
pub struct Sequencer<L: MidiPort, I: MidiPort> {
    launchpad: L,
    instrument: I,
    scheduler: Scheduler,
    project: Project,
    transport: Transport,
    position: Option<Tick>,
    /// The latest tick, playing or not.
    now: Tick,
    view: EditView,
    /// What each control was last sent.
    shown: HashMap<Control, LedColour>,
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
            now: 0,
            view: EditView::default(),
            shown: HashMap::new(),
        };
        sequencer.light(Control::Button(Button::Session), STOPPED)?;
        sequencer.draw()?;
        Ok(sequencer)
    }

    pub fn view(&self) -> &EditView {
        &self.view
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
        self.send_changed(vec![Led { control, colour }])
    }

    fn send_changed(&mut self, leds: Vec<Led>) -> Result<(), MidiError> {
        let changed: Vec<Led> = leds
            .into_iter()
            .filter(|led| self.shown.insert(led.control, led.colour) != Some(led.colour))
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        self.launchpad.send(&Output::Leds(changed).encode())
    }

    fn draw(&mut self) -> Result<(), MidiError> {
        let leds = self.view.leds(self.track(), HUES[0], self.playhead());
        self.send_changed(leds)
    }

    fn press_pad(&mut self, pad: Pad, velocity: u8) -> Result<(), MidiError> {
        match self.view.area(pad) {
            Area::Step(step) => self
                .view
                .press_step(&self.project.tracks[0], pad, step, self.now),
            Area::Key => {
                let track = &mut self.project.tracks[0];
                if let Some(pitch) = self.view.press_key(track, pad, velocity) {
                    let channel = track.channel;
                    self.instrument.send(&[0x90 | channel, pitch, velocity])?;
                }
            }
        }
        Ok(())
    }

    fn release_pad(&mut self, pad: Pad) -> Result<(), MidiError> {
        match self.view.area(pad) {
            Area::Step(_) => self
                .view
                .release_step(&mut self.project.tracks[0], pad, self.now),
            Area::Key => {
                if let Some(pitch) = self.view.release_key(pad) {
                    let channel = self.track().channel;
                    self.instrument.send(&[0x80 | channel, pitch, 0])?;
                }
            }
        }
        Ok(())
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
        self.draw()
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

fn is_arrow(button: Button) -> bool {
    matches!(
        button,
        Button::Up | Button::Down | Button::Left | Button::Right
    )
}

impl<L: MidiPort, I: MidiPort> App for Sequencer<L, I> {
    fn poll(&mut self) -> Result<(), MidiError> {
        while let Some(message) = self.launchpad.try_recv()? {
            let input = Input::decode(&message);
            if let Some(Input::ButtonPressed(_)) = input {
                self.view.interrupt();
            }
            match input {
                Some(Input::PadPressed { pad, velocity }) => self.press_pad(pad, velocity)?,
                Some(Input::PadReleased(pad)) => self.release_pad(pad)?,
                Some(Input::ButtonPressed(Button::Session)) => self.play_or_stop()?,
                Some(Input::ButtonPressed(button)) if is_arrow(button) => {
                    self.view.arrow(&self.project.tracks[0], button);
                }
                Some(Input::ButtonReleased(button))
                    if button == Button::Session || is_arrow(button) => {}
                Some(Input::ButtonPressed(button)) => self.light(Control::Button(button), HELD)?,
                Some(Input::ButtonReleased(button)) => self.light(Control::Button(button), OFF)?,
                Some(Input::Aftertouch { .. }) | None => continue,
            }
            self.draw()?;
        }
        Ok(())
    }

    fn tick(&mut self, now: Tick) -> Result<(), MidiError> {
        self.now = now;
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
                self.draw()?;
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
    use crate::edit_view::{
        INACTIVE_STEP, PLAYHEAD, PRESSED_KEY, SCALE_KEY, by_velocity, dim, faint, held_step,
        tap_ticks,
    };
    use crate::launchpad::Output;
    use crate::midi_port::MemoryPort;
    use crate::model::{Note, Step, StepLength};
    use crate::testing::{FakeClock, Frame, Harness, note, note_off, note_on};

    const SESSION: Control = Control::Button(Button::Session);
    const HUE: u8 = HUES[0];

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn led(h: &Harness, row: u8, col: u8) -> LedColour {
        h.sim.led(Control::Pad(pad(row, col)))
    }

    fn step_row(h: &Harness) -> Vec<LedColour> {
        (1..=8).map(|col| led(h, 8, col)).collect()
    }

    /// LEDs in each message waiting on `device`.
    fn led_messages(device: &mut MemoryPort) -> Vec<Vec<Led>> {
        let mut leds = Vec::new();
        while let Some(m) = device.try_recv().unwrap() {
            if let Some(Output::Leds(l)) = Output::decode(&m) {
                leds.push(l);
            }
        }
        leds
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
        let mut expected = vec![by_velocity(HUE, 100); 7];
        expected.push(faint(HUE));
        assert_eq!(step_row(&h), expected, "stopped: no playhead");
        h.session();
        h.advance(7);
        h.sim.poll().unwrap();
        expected[1] = PLAYHEAD;
        assert_eq!(step_row(&h), expected);
        h.session();
        expected[1] = by_velocity(HUE, 100);
        assert_eq!(step_row(&h), expected, "stop clears the playhead");
    }

    #[test]
    fn steps_past_the_track_length_are_unlit() {
        let h = Harness::new();
        assert_eq!(led(&h, 7, 1), OFF, "step 9 of 8");
        assert_eq!(led(&h, 5, 8), OFF);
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
    fn keys_play_the_scale_live_with_the_pad_velocity_on_the_track_channel() {
        let mut project = Project::demo();
        project.tracks[0].channel = 2;
        let mut h = Harness::with(project);
        let p = pad(2, 3);
        h.sim.press(p, 77).unwrap();
        h.sync();
        assert_eq!(h.sim.led(Control::Pad(p)), PRESSED_KEY);
        h.release(p);
        assert_eq!(h.sim.led(Control::Pad(p)), SCALE_KEY);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(3, note("A3"), 77)),
                (0, note_off(3, note("A3")))
            ]
        );
    }

    #[test]
    fn up_raises_the_keyboard_an_octave_and_a_held_key_releases_its_own_note() {
        let mut h = Harness::new();
        h.press(pad(1, 1));
        h.tap_button(Button::Up);
        h.release(pad(1, 1));
        h.press(pad(1, 1));
        h.tap_button(Button::Down);
        h.tap_button(Button::Down);
        assert_eq!(h.app.view().octave(), -1);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(1, note("C3"), 127)),
                (0, note_off(1, note("C3"))),
                (0, note_on(1, note("C4"), 127)),
            ]
        );
        assert_eq!(
            h.sim.led(Control::Button(Button::Up)),
            crate::edit_view::ARROW
        );
    }

    #[test]
    fn right_pages_to_steps_33_to_64() {
        let mut project = Project::demo();
        let track = &mut project.tracks[0];
        track.length = 40;
        track.patterns[0].steps[32] = Step::with(vec![Note::new(60, 127)]);
        let mut h = Harness::with(project);
        assert_eq!(
            h.sim.led(Control::Button(Button::Right)),
            crate::edit_view::ARROW
        );
        assert_eq!(h.sim.led(Control::Button(Button::Left)), OFF);
        h.tap_button(Button::Right);
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 127), "step 33");
        assert_eq!(led(&h, 8, 2), faint(HUE));
        assert_eq!(led(&h, 7, 1), OFF, "step 41 of 40");
        assert_eq!(h.sim.led(Control::Button(Button::Right)), OFF);
        assert_eq!(
            h.sim.led(Control::Button(Button::Left)),
            crate::edit_view::ARROW
        );
        h.tap_button(Button::Left);
        assert_eq!(step_row(&h)[0], by_velocity(HUE, 100));
    }

    #[test]
    fn holding_a_step_flashes_it_and_lights_its_notes_without_playing() {
        let mut h = Harness::new();
        h.press(pad(8, 2));
        assert_eq!(led(&h, 8, 2), held_step(HUE));
        assert_eq!(led(&h, 1, 3), by_velocity(HUE, 100), "E3");
        assert_eq!(led(&h, 1, 1), dim(HUE), "C3 is a root, not in the step");
        assert!(h.instrument.sent().is_empty());
        h.advance(tap_ticks() + 1);
        h.release(pad(8, 2));
        assert_eq!(led(&h, 8, 2), by_velocity(HUE, 100));
        assert_eq!(led(&h, 1, 3), SCALE_KEY);
    }

    fn tap(h: &mut Harness, p: Pad) {
        h.press(p);
        h.release(p);
    }

    #[test]
    fn tapping_a_step_turns_it_off_and_tapping_the_rest_plays_the_last_keys() {
        let mut h = Harness::new();
        tap(&mut h, pad(8, 1));
        assert_eq!(led(&h, 8, 1), INACTIVE_STEP);
        h.sim.press(pad(1, 5), 80).unwrap();
        h.sync();
        h.release(pad(1, 5));
        tap(&mut h, pad(8, 8));
        assert_eq!(led(&h, 8, 8), by_velocity(HUE, 80));
        h.instrument.clear();
        h.session();
        h.advance(PPQN * 2);
        let ons: Vec<_> = h
            .instrument
            .notes()
            .into_iter()
            .filter(|(_, m)| m[0] & 0xF0 == 0x90)
            .map(|(_, m)| m[1])
            .collect();
        assert_eq!(
            ons,
            ["E3", "G3", "C4", "G3", "E3", "C3", "G3"]
                .map(note)
                .to_vec(),
            "step 1 silent; step 8 plays G3"
        );
    }

    #[test]
    fn a_slow_release_is_a_hold() {
        let mut h = Harness::new();
        h.press(pad(8, 1));
        h.advance(tap_ticks() + 1);
        h.release(pad(8, 1));
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 100));
    }

    #[test]
    fn a_button_pressed_while_holding_a_step_cancels_its_tap() {
        let mut h = Harness::new();
        h.press(pad(8, 1));
        h.tap_button(Button::Up);
        h.release(pad(8, 1));
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 100));
    }

    #[test]
    fn keys_with_a_step_held_preview_added_notes_on_the_track_channel() {
        let mut project = Project::demo();
        project.tracks[0].channel = 4;
        let mut h = Harness::with(project);
        h.press(pad(8, 1));
        h.sim.press(pad(1, 3), 45).unwrap();
        h.sync();
        h.release(pad(1, 3));
        h.press(pad(1, 1));
        h.release(pad(1, 1));
        h.release(pad(8, 1));
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(5, note("E3"), 45)),
                (0, note_off(5, note("E3")))
            ],
            "adding E3 previews it; removing C3 is silent"
        );
        h.press(pad(8, 1));
        assert_eq!(led(&h, 1, 3), by_velocity(HUE, 45));
        assert_eq!(led(&h, 1, 1), dim(HUE), "C3 removed");
    }

    #[test]
    fn hold_a_and_tap_b_lengthens_a_notes_through_b() {
        let mut h = Harness::new();
        h.press(pad(8, 1));
        tap(&mut h, pad(8, 3));
        h.release(pad(8, 1));
        h.session();
        h.advance(19);
        assert_eq!(
            h.instrument.notes()[..2],
            [
                (1, note_on(1, note("C3"), 100)),
                (7, note_on(1, note("E3"), 100))
            ]
        );
        assert!(
            h.instrument
                .notes()
                .contains(&(19, note_off(1, note("C3"))))
        );
    }

    #[test]
    fn the_keyboard_lights_the_playing_step_in_white() {
        let mut h = Harness::new();
        h.session();
        h.advance(7);
        h.sim.poll().unwrap();
        assert_eq!(led(&h, 1, 3), by_velocity(3, 100), "step 2 plays E3");
        assert_eq!(led(&h, 1, 5), SCALE_KEY);
        h.advance(6);
        h.sim.poll().unwrap();
        assert_eq!(led(&h, 1, 5), by_velocity(3, 100), "step 3 plays G3");
        assert_eq!(led(&h, 1, 3), SCALE_KEY);
    }

    #[test]
    fn only_changed_leds_are_sent() {
        let (app_port, mut device) = MemoryPort::pair();
        let clock = FakeClock::new();
        let mut app = Sequencer::start(app_port, clock.recording_port(), Project::demo()).unwrap();
        let first = led_messages(&mut device);
        assert_eq!(first.iter().map(Vec::len).sum::<usize>(), 1 + 64 + 4);
        app.tick(1).unwrap();
        assert!(led_messages(&mut device).is_empty());
        app.play_or_stop().unwrap();
        led_messages(&mut device);
        app.tick(2).unwrap();
        let mut changed: Vec<_> = led_messages(&mut device)
            .concat()
            .into_iter()
            .map(|l| l.control)
            .collect();
        changed.sort_by_key(|c| c.index());
        assert_eq!(
            changed,
            vec![Control::Pad(pad(1, 1)), Control::Pad(pad(8, 1))],
            "playhead onto step 1 and its C3 key"
        );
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
