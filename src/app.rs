use std::collections::HashMap;

use crate::clock::{PPQN, Tick};
use crate::edit_view::{
    Area, EditView, HUES, INACTIVE_STEP, by_velocity, dim, held_step, tap_ticks,
};
use crate::launchpad::{Button, Control, Input, Led, LedColour, Output, Pad};
use crate::midi_port::{MidiError, MidiPort};
use crate::model::{Pattern, Project, TRACKS, Track};
use crate::scheduler::{Scheduler, Voice};
use crate::settings::Settings;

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
pub const SOUNDING: LedColour = LedColour::Rgb(127, 127, 127);
pub const MUTED: LedColour = INACTIVE_STEP;
pub const MUTED_SELECTED: LedColour = LedColour::Rgb(60, 60, 60);
pub const SHIFT: Button = Button::CaptureMidi;
pub const BPM: f64 = 120.0;
pub const NOTE_LIT: LedColour = LedColour::Static(21);
pub const SETTINGS_LIT: LedColour = LedColour::Static(21);
/// Instrument ports a track can send to.
pub const PORTS: usize = 1;
/// Queued patterns switch in on bars of 4/4 counted from play.
pub const BAR: Tick = 4 * PPQN;
const CLOCK: u8 = 0xF8;
const START: u8 = 0xFA;
const STOP: u8 = 0xFC;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Edit,
    Pattern,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    /// Start goes out on the next tick.
    Starting,
    Playing {
        started_at: Tick,
    },
}

/// A pattern or track held with Shift: tapping others copies it onto them.
#[derive(Debug, Clone, Copy)]
struct Source<T> {
    item: T,
    pressed_at: Tick,
    /// Something else was pressed while it was held, so its release is not a tap.
    used: bool,
}

impl<T> Source<T> {
    fn new(item: T, now: Tick) -> Self {
        Source {
            item,
            pressed_at: now,
            used: false,
        }
    }

    fn is_tap(&self, now: Tick) -> bool {
        !self.used && now - self.pressed_at <= tap_ticks()
    }
}

/// Track 1's button is at the top of the right column.
pub fn track_button(track: usize) -> Button {
    Button::Scene((TRACKS - track) as u8)
}

fn button_track(button: Button) -> Option<usize> {
    match button {
        Button::Scene(row) => Some(TRACKS - usize::from(row)),
        _ => None,
    }
}

/// Sends clock continuously, plays every unmuted track while Session is on, and shows the
/// selected track in the edit view or settings pages, or every track's patterns in the pattern
/// view.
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
    /// Index of the track in the edit view.
    selected: usize,
    screen: Screen,
    settings: Settings,
    shift: bool,
    /// (pad, (track, pattern))
    held_pattern: Option<(Pad, Source<(usize, usize)>)>,
    held_track: Option<Source<usize>>,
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
            selected: 0,
            screen: Screen::Edit,
            settings: Settings::default(),
            shift: false,
            held_pattern: None,
            held_track: None,
            shown: HashMap::new(),
        };
        sequencer.light(Control::Button(Button::Session), STOPPED)?;
        sequencer.draw()?;
        Ok(sequencer)
    }

    pub fn view(&self) -> &EditView {
        &self.view
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Ticks since play; 0 is step 1. `None` while stopped.
    pub fn position(&self) -> Option<Tick> {
        self.position
    }

    /// Index of the selected track's playing step. `None` while stopped.
    pub fn playhead(&self) -> Option<usize> {
        self.position.map(|p| self.track().playhead(p))
    }

    fn track(&self) -> &Track {
        &self.project.tracks[self.selected]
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
        let hue = HUES[self.selected];
        let mut leds = match self.screen {
            Screen::Edit => self.view.leds(self.track(), hue, self.playhead()),
            Screen::Pattern => self.pattern_leds(),
            Screen::Settings => self.settings.leds(self.track(), hue, PORTS),
        };
        let lit = |on: bool, colour| if on { colour } else { OFF };
        leds.push(Led {
            control: Control::Button(Button::Note),
            colour: lit(self.screen == Screen::Pattern, NOTE_LIT),
        });
        leds.push(Led {
            control: Control::Button(Button::Custom),
            colour: lit(self.screen == Screen::Settings, SETTINGS_LIT),
        });
        leds.extend((0..TRACKS).map(|track| Led {
            control: Control::Button(track_button(track)),
            colour: self.track_colour(track),
        }));
        self.send_changed(leds)
    }

    /// Every pad, and the four arrows unlit.
    fn pattern_leds(&self) -> Vec<Led> {
        let mut leds: Vec<Led> = (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .map(|pad| {
                let (track, pattern) = pattern_at(pad);
                Led {
                    control: Control::Pad(pad),
                    colour: self.pattern_colour(track, pattern),
                }
            })
            .collect();
        leds.extend(
            [Button::Up, Button::Down, Button::Left, Button::Right].map(|button| Led {
                control: Control::Button(button),
                colour: OFF,
            }),
        );
        leds
    }

    fn pattern_colour(&self, track: usize, pattern: usize) -> LedColour {
        let t = &self.project.tracks[track];
        let hue = HUES[track];
        if self
            .held_pattern
            .is_some_and(|(_, s)| s.item == (track, pattern))
        {
            held_step(hue)
        } else if t.pattern == pattern {
            by_velocity(hue, 127)
        } else if t.queued == Some(pattern) {
            queued(hue)
        } else if t.has_notes(pattern) {
            dim(hue)
        } else {
            OFF
        }
    }

    /// Shows `screen`, or the edit view if it is already showing.
    fn toggle(&mut self, screen: Screen) {
        self.screen = if self.screen == screen {
            Screen::Edit
        } else {
            screen
        };
        self.view.select(&self.project.tracks[self.selected]);
    }

    /// Queues `pattern` on `track`, switching now unless playing, and selects the track.
    fn press_pattern(&mut self, track: usize, pattern: usize) {
        let t = &mut self.project.tracks[track];
        t.queue(pattern);
        if !matches!(self.transport, Transport::Playing { .. }) {
            t.switch_queued();
        }
        self.selected = track;
        self.view.select(t);
    }

    fn switch_queued(&mut self) {
        for track in &mut self.project.tracks {
            track.switch_queued();
        }
    }

    fn track_colour(&self, track: usize) -> LedColour {
        let selected = track == self.selected;
        if self.held_track.is_some_and(|s| s.item == track) {
            held_step(HUES[track])
        } else if self.project.tracks[track].muted {
            if selected { MUTED_SELECTED } else { MUTED }
        } else if self.scheduler.is_sounding(track) {
            SOUNDING
        } else if selected {
            by_velocity(HUES[track], 127)
        } else {
            dim(HUES[track])
        }
    }

    /// Copies a held source track onto `track`, or with Shift holds it, or else selects it.
    fn press_track(&mut self, track: usize) {
        if let Some(source) = &mut self.held_track {
            source.used = true;
            let from = self.project.tracks[source.item].clone();
            self.project.tracks[track].copy_from(&from);
            if track == self.selected {
                self.view.select(&self.project.tracks[track]);
            }
        } else if self.shift {
            self.held_track = Some(Source::new(track, self.now));
        } else {
            self.selected = track;
            self.view.select(&self.project.tracks[track]);
        }
    }

    /// A Shift tap toggles the track's mute.
    fn release_track(&mut self, track: usize) -> Result<(), MidiError> {
        let Some(source) = self.held_track.filter(|s| s.item == track) else {
            return Ok(());
        };
        self.held_track = None;
        if !source.is_tap(self.now) {
            return Ok(());
        }
        let muted = &mut self.project.tracks[track].muted;
        *muted = !*muted;
        if *muted {
            self.scheduler.release_track(&mut self.instrument, track)?;
        }
        Ok(())
    }

    /// Copies a held source pattern onto this one, or with Shift holds it, or else queues it.
    fn press_pattern_pad(&mut self, pad: Pad) {
        let (track, pattern) = pattern_at(pad);
        if let Some((_, source)) = &mut self.held_pattern {
            source.used = true;
            let (from_track, from_pattern) = source.item;
            let copied = self.project.tracks[from_track].patterns[from_pattern].clone();
            self.project.tracks[track].patterns[pattern] = copied;
        } else if self.shift {
            self.held_pattern = Some((pad, Source::new((track, pattern), self.now)));
        } else {
            self.press_pattern(track, pattern);
        }
    }

    /// Releasing the held source pattern clears it if a tap. False for other pads.
    fn release_pattern_pad(&mut self, pad: Pad) -> bool {
        let Some((_, source)) = self.held_pattern.filter(|(p, _)| *p == pad) else {
            return false;
        };
        self.held_pattern = None;
        if source.is_tap(self.now) {
            let (track, pattern) = source.item;
            self.project.tracks[track].patterns[pattern] = Pattern::default();
        }
        true
    }

    fn interrupt(&mut self) {
        self.view.interrupt();
        if let Some((_, source)) = &mut self.held_pattern {
            source.used = true;
        }
        if let Some(source) = &mut self.held_track {
            source.used = true;
        }
    }

    fn press_pad(&mut self, pad: Pad, velocity: u8) -> Result<(), MidiError> {
        let track = &mut self.project.tracks[self.selected];
        match self.screen {
            Screen::Pattern => {
                self.press_pattern_pad(pad);
                return Ok(());
            }
            Screen::Settings => {
                if !self.shift {
                    self.settings.press(track, pad, PORTS);
                }
                return Ok(());
            }
            Screen::Edit => {}
        }
        match self.view.area(pad) {
            Area::Step(step) => self.view.press_step(track, pad, step, self.now, self.shift),
            Area::Key => {
                if let Some(pitch) = self.view.press_key(track, pad, velocity) {
                    self.instrument
                        .send(&[0x90 | track.channel, pitch, velocity])?;
                }
            }
        }
        Ok(())
    }

    fn release_pad(&mut self, pad: Pad) -> Result<(), MidiError> {
        if let Some((channel, pitch)) = self.view.release_key(pad) {
            return self.instrument.send(&[0x80 | channel, pitch, 0]);
        }
        if self.release_pattern_pad(pad) || self.screen != Screen::Edit {
            return Ok(());
        }
        if let Area::Step(_) = self.view.area(pad) {
            let track = &mut self.project.tracks[self.selected];
            self.view.release_step(track, pad, self.now);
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
        self.switch_queued();
        self.instrument.send(&[STOP])?;
        self.scheduler.all_notes_off(&mut self.instrument)?;
        self.draw()
    }

    fn play_steps(&mut self, now: Tick, position: Tick) -> Result<(), MidiError> {
        for (i, track) in self.project.tracks.iter().enumerate() {
            if track.muted {
                continue;
            }
            let Some(step) = track.step_starting(position).filter(|s| s.active) else {
                continue;
            };
            for note in &step.notes {
                let voice = Voice {
                    track: i,
                    channel: track.channel,
                    note: note.pitch,
                };
                self.scheduler.note(
                    &mut self.instrument,
                    now,
                    voice,
                    note.velocity,
                    note.ticks(track.step_length),
                )?;
            }
        }
        Ok(())
    }
}

pub fn queued(hue: u8) -> LedColour {
    LedColour::Flashing { a: hue, b: 0 }
}

/// Track 1 is the top row; patterns 1–8 run left to right.
fn pattern_at(pad: Pad) -> (usize, usize) {
    (usize::from(8 - pad.row()), usize::from(pad.col() - 1))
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
                self.interrupt();
            }
            match input {
                Some(Input::PadPressed { pad, velocity }) => self.press_pad(pad, velocity)?,
                Some(Input::PadReleased(pad)) => self.release_pad(pad)?,
                Some(Input::ButtonPressed(Button::Session)) => self.play_or_stop()?,
                Some(Input::ButtonPressed(Button::Note)) => self.toggle(Screen::Pattern),
                Some(Input::ButtonPressed(Button::Custom)) => {
                    if self.shift {
                        self.toggle(Screen::Settings);
                    }
                }
                Some(Input::ButtonPressed(button)) if is_arrow(button) => match self.screen {
                    Screen::Edit => {
                        self.view.arrow(&self.project.tracks[self.selected], button);
                    }
                    Screen::Settings => self.settings.arrow(button),
                    Screen::Pattern => {}
                },
                Some(Input::ButtonPressed(button)) if button_track(button).is_some() => {
                    self.press_track(button_track(button).unwrap());
                }
                Some(Input::ButtonReleased(button)) if button_track(button).is_some() => {
                    self.release_track(button_track(button).unwrap())?;
                }
                Some(Input::ButtonReleased(button))
                    if matches!(button, Button::Session | Button::Note | Button::Custom)
                        || is_arrow(button) => {}
                Some(Input::ButtonPressed(button)) => {
                    self.shift |= button == SHIFT;
                    self.light(Control::Button(button), HELD)?;
                }
                Some(Input::ButtonReleased(button)) => {
                    self.shift &= button != SHIFT;
                    self.light(Control::Button(button), OFF)?;
                }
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
            let position = now - started_at;
            self.position = Some(position);
            if position.is_multiple_of(BAR) {
                self.switch_queued();
            }
            self.play_steps(now, position)?;
        }
        self.draw()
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
    use crate::edit_view::{PLAYHEAD, PRESSED_KEY, SCALE_KEY, faint, held_step, tap_ticks};
    use crate::launchpad::Output;
    use crate::midi_port::MemoryPort;
    use crate::model::{Note, Scale, Step, StepLength};
    use crate::settings::Page;
    use crate::testing::{FakeClock, Frame, Harness, Sent, note, note_off, note_on};

    const SESSION: Control = Control::Button(Button::Session);
    const HUE: u8 = HUES[0];

    /// The demo with only track 1's arpeggio.
    fn arpeggio_project() -> Project {
        let mut project = Project::demo();
        project.tracks[1] = Track::new(1);
        project
    }

    fn arpeggio() -> Harness {
        Harness::with(arpeggio_project())
    }

    fn track_led(h: &Harness, track: usize) -> LedColour {
        h.sim.led(Control::Button(track_button(track)))
    }

    fn ons(h: &Harness) -> Vec<Sent> {
        h.instrument
            .notes()
            .into_iter()
            .filter(|(_, m)| m[0] & 0xF0 == 0x90)
            .collect()
    }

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
        let mut h = arpeggio();
        assert!(h.sim.is_programmer_mode());
        h.app.shutdown().unwrap();
        h.sync();
        assert!(!h.sim.is_programmer_mode());
    }

    #[test]
    fn clock_is_sent_every_tick_while_stopped() {
        let mut h = arpeggio();
        h.advance(PPQN);
        let sent = h.instrument.sent();
        assert_eq!(sent.len(), 24);
        assert!(sent.iter().all(|(_, m)| m == &[CLOCK]));
        assert_eq!(h.app.position(), None);
    }

    #[test]
    fn play_sends_start_on_the_next_tick_before_its_clock_and_step_1() {
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let h = arpeggio();
        assert_eq!(led(&h, 7, 1), OFF, "step 9 of 8");
        assert_eq!(led(&h, 5, 8), OFF);
    }

    #[test]
    fn stop_sends_stop_ends_sounding_notes_and_clock_continues() {
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
        h.session();
        h.session();
        h.advance(PPQN);
        assert!(h.instrument.sent_without_clock().is_empty());
        assert_eq!(h.sim.led(SESSION), STOPPED);
    }

    #[test]
    fn session_lights_green_while_playing_and_dim_while_stopped() {
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut project = arpeggio_project();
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
        let mut h = arpeggio();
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
        let mut project = arpeggio_project();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
        h.press(pad(8, 1));
        h.advance(tap_ticks() + 1);
        h.release(pad(8, 1));
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 100));
    }

    #[test]
    fn a_button_pressed_while_holding_a_step_cancels_its_tap() {
        let mut h = arpeggio();
        h.press(pad(8, 1));
        h.tap_button(Button::Up);
        h.release(pad(8, 1));
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 100));
    }

    #[test]
    fn keys_with_a_step_held_preview_added_notes_on_the_track_channel() {
        let mut project = arpeggio_project();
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
        let mut h = arpeggio();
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
        let mut h = arpeggio();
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
        let mut app =
            Sequencer::start(app_port, clock.recording_port(), arpeggio_project()).unwrap();
        let first = led_messages(&mut device);
        assert_eq!(
            first.iter().map(Vec::len).sum::<usize>(),
            1 + 64 + 4 + 2 + 8
        );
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
            vec![
                Control::Pad(pad(1, 1)),
                Control::Pad(pad(8, 1)),
                Control::Button(track_button(0))
            ],
            "playhead onto step 1, its C3 key, and track 1 sounding"
        );
    }

    #[test]
    fn every_unmuted_track_plays_with_its_own_length_and_step_length_and_channel() {
        let mut h = Harness::new();
        h.session();
        h.advance(PPQN * 3 + 1);
        let bass: Vec<_> = ons(&h).into_iter().filter(|(_, m)| m[0] == 0x91).collect();
        let expected: Vec<_> = ["C2", "C2", "G2", "C2", "E2", "G2", "C2"]
            .iter()
            .enumerate()
            .map(|(i, n)| (1 + 12 * i as Tick, note_on(2, note(n), 90)))
            .collect();
        assert_eq!(bass, expected, "6 eighths then wraps");
        assert_eq!(
            ons(&h).iter().filter(|(_, m)| m[0] == 0x90).count(),
            12,
            "track 1 still plays its 16ths"
        );
    }

    #[test]
    fn right_column_selects_the_track_shown_in_the_edit_view() {
        let mut h = Harness::new();
        assert_eq!(track_button(0), Button::Scene(8), "track 1 at the top");
        assert_eq!(track_button(7), Button::Scene(1));
        h.tap_button(Button::Scene(7));
        assert_eq!(h.app.selected(), 1);
        assert_eq!(step_row(&h)[..6], [by_velocity(HUES[1], 90); 6]);
        assert_eq!(led(&h, 8, 7), OFF, "step 7 of 6");
        tap(&mut h, pad(8, 1));
        assert!(!h.app.project().tracks[1].edited().steps[0].active);
        assert!(h.app.project().tracks[0].edited().steps[0].active);
        h.sim.press(pad(1, 1), 70).unwrap();
        h.sync();
        h.release(pad(1, 1));
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(2, note("C3"), 70)),
                (0, note_off(2, note("C3")))
            ]
        );
    }

    #[test]
    fn the_playhead_follows_the_selected_track() {
        let mut h = Harness::new();
        h.session();
        h.advance(13);
        assert_eq!(h.app.playhead(), Some(2));
        h.tap_button(Button::Scene(7));
        assert_eq!(h.app.playhead(), Some(1));
        assert_eq!(step_row(&h)[1], PLAYHEAD);
    }

    #[test]
    fn a_key_held_while_switching_tracks_releases_on_its_own_channel() {
        let mut h = Harness::new();
        h.press(pad(1, 1));
        h.tap_button(Button::Scene(5));
        h.release(pad(1, 1));
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(1, note("C3"), 127)),
                (0, note_off(1, note("C3")))
            ]
        );
    }

    #[test]
    fn switching_tracks_drops_a_held_step() {
        let mut h = Harness::new();
        h.press(pad(8, 1));
        h.tap_button(Button::Scene(7));
        h.release(pad(8, 1));
        assert!(h.app.project().tracks[0].edited().steps[0].active);
        assert!(h.app.project().tracks[1].edited().steps[0].active);
    }

    #[test]
    fn track_buttons_show_hue_dim_unless_selected_and_white_while_sounding() {
        let mut h = Harness::new();
        assert_eq!(track_led(&h, 0), by_velocity(HUES[0], 127), "selected");
        for (track, hue) in HUES.iter().enumerate().skip(1) {
            assert_eq!(track_led(&h, track), dim(*hue));
        }
        h.session();
        h.advance(1);
        h.sim.poll().unwrap();
        assert_eq!(track_led(&h, 0), SOUNDING);
        assert_eq!(track_led(&h, 1), SOUNDING);
        assert_eq!(track_led(&h, 2), dim(HUES[2]));
        h.advance(42);
        h.sim.poll().unwrap();
        assert_eq!(track_led(&h, 0), by_velocity(HUES[0], 127), "step 8 rests");
        h.tap_button(Button::Scene(7));
        h.session();
        assert_eq!(track_led(&h, 0), dim(HUES[0]));
        assert_eq!(
            track_led(&h, 1),
            by_velocity(HUES[1], 127),
            "stop ends notes"
        );
    }

    fn shift_tap(h: &mut Harness, button: Button) {
        h.sim.press_button(SHIFT).unwrap();
        h.tap_button(button);
        h.sim.release_button(SHIFT).unwrap();
        h.sync();
    }

    #[test]
    fn shift_and_a_track_button_mutes_it_ending_its_notes_and_again_unmutes() {
        let mut h = Harness::new();
        h.session();
        h.advance(3);
        h.instrument.clear();
        shift_tap(&mut h, Button::Scene(7));
        assert!(h.app.project().tracks[1].muted);
        assert_eq!(h.app.selected(), 0, "mute does not select");
        assert_eq!(h.instrument.notes(), vec![(3, note_off(2, note("C2")))]);
        assert_eq!(track_led(&h, 1), MUTED);
        h.advance(PPQN * 2);
        assert!(ons(&h).iter().all(|(_, m)| m[0] == 0x90), "track 2 silent");
        assert_eq!(track_led(&h, 1), MUTED, "never white while muted");
        shift_tap(&mut h, Button::Scene(7));
        assert!(!h.app.project().tracks[1].muted);
        h.instrument.clear();
        h.advance(PPQN * 2);
        assert!(ons(&h).iter().any(|(_, m)| m[0] == 0x91));
    }

    #[test]
    fn a_muted_selected_track_is_bright_grey_and_still_edits_and_plays_live() {
        let mut h = Harness::new();
        shift_tap(&mut h, Button::Scene(8));
        assert_eq!(track_led(&h, 0), MUTED_SELECTED);
        assert_eq!(h.sim.led(Control::Button(SHIFT)), OFF);
        tap(&mut h, pad(8, 1));
        assert!(!h.app.project().tracks[0].edited().steps[0].active);
        h.press(pad(1, 1));
        assert_eq!(h.instrument.notes(), vec![(0, note_on(1, note("C3"), 127))]);
    }

    #[test]
    fn muting_ends_only_the_tracks_own_notes_on_a_shared_channel() {
        let mut project = arpeggio_project();
        project.tracks[2].channel = 0;
        project.tracks[2].patterns[0].steps[0] = Step::with(vec![Note::new(72, 100)]);
        let mut h = Harness::with(project);
        h.session();
        h.advance(2);
        h.instrument.clear();
        shift_tap(&mut h, Button::Scene(6));
        assert_eq!(h.instrument.notes(), vec![(2, note_off(1, 72))]);
    }

    const NOTE: Control = Control::Button(Button::Note);

    fn with_pattern_2(mut project: Project) -> Project {
        project.tracks[0].patterns[1].steps[0] = Step::with(vec![Note::new(72, 100)]);
        project
    }

    #[test]
    fn note_toggles_the_pattern_view_lit_with_arrows_unlit() {
        let mut h = arpeggio();
        assert_eq!(h.sim.led(NOTE), OFF);
        h.tap_button(Button::Note);
        assert!((h.app.screen() == Screen::Pattern));
        assert_eq!(h.sim.led(NOTE), NOTE_LIT);
        for arrow in [Button::Up, Button::Down, Button::Left, Button::Right] {
            assert_eq!(h.sim.led(Control::Button(arrow)), OFF);
        }
        h.tap_button(Button::Up);
        assert_eq!(h.app.view().octave(), 0, "arrows do nothing");
        h.tap_button(Button::Note);
        assert!(!(h.app.screen() == Screen::Pattern));
        assert_eq!(h.sim.led(NOTE), OFF);
        assert_eq!(
            h.sim.led(Control::Button(Button::Up)),
            crate::edit_view::ARROW
        );
        assert_eq!(step_row(&h)[0], by_velocity(HUE, 100));
    }

    #[test]
    fn pattern_view_rows_are_tracks_bright_playing_dim_with_notes_off_empty() {
        let mut h = Harness::with(with_pattern_2(Project::demo()));
        h.tap_button(Button::Note);
        assert_eq!(
            led(&h, 8, 1),
            by_velocity(HUES[0], 127),
            "track 1 pattern 1"
        );
        assert_eq!(led(&h, 8, 2), dim(HUES[0]));
        assert_eq!(led(&h, 8, 3), OFF);
        assert_eq!(led(&h, 7, 1), by_velocity(HUES[1], 127), "track 2");
        assert_eq!(led(&h, 7, 2), OFF);
        assert_eq!(
            led(&h, 1, 1),
            by_velocity(HUES[7], 127),
            "empty but playing"
        );
    }

    #[test]
    fn tapping_a_pattern_while_stopped_switches_now_and_selects_its_track_for_editing() {
        let mut h = Harness::new();
        h.tap_button(Button::Note);
        tap(&mut h, pad(7, 3));
        let track = &h.app.project().tracks[1];
        assert_eq!((track.pattern, track.queued), (2, None));
        assert_eq!(h.app.selected(), 1);
        assert_eq!(led(&h, 7, 3), by_velocity(HUES[1], 127));
        assert_eq!(led(&h, 7, 1), dim(HUES[1]));
        h.tap_button(Button::Note);
        assert_eq!(step_row(&h)[0], faint(HUES[1]), "empty pattern 3");
        h.session();
        h.advance(PPQN * 2);
        assert!(ons(&h).iter().all(|(_, m)| m[0] == 0x90), "track 2 silent");
    }

    #[test]
    fn tapping_a_pattern_while_playing_queues_it_flashing_until_the_next_bar() {
        let mut h = Harness::with(with_pattern_2(arpeggio_project()));
        h.session();
        h.advance(10);
        h.tap_button(Button::Note);
        tap(&mut h, pad(8, 2));
        assert_eq!(led(&h, 8, 2), queued(HUE));
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 127), "still playing");
        h.tap_button(Button::Note);
        assert_eq!(
            step_row(&h)[0],
            by_velocity(HUE, 100),
            "edits the queued pattern"
        );
        assert_eq!(led(&h, 8, 3), faint(HUE));
        h.instrument.clear();
        h.advance(BAR - 10);
        assert_eq!(
            ons(&h).last(),
            Some(&(85, note_on(1, note("C3"), 100))),
            "old pattern's step 7, then step 8 rests up to the bar"
        );
        h.instrument.clear();
        h.advance(1);
        assert_eq!(ons(&h), vec![(BAR + 1, note_on(1, note("C4"), 100))]);
        h.tap_button(Button::Note);
        assert_eq!(led(&h, 8, 2), by_velocity(HUE, 127));
        assert_eq!(led(&h, 8, 1), dim(HUE));
    }

    #[test]
    fn tapping_the_playing_pattern_cancels_the_queue_and_tapping_the_queued_does_nothing() {
        let mut h = arpeggio();
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        tap(&mut h, pad(8, 4));
        tap(&mut h, pad(8, 4));
        assert_eq!(h.app.project().tracks[0].queued, Some(3));
        tap(&mut h, pad(8, 1));
        assert_eq!(h.app.project().tracks[0].queued, None);
        assert_eq!(led(&h, 8, 4), OFF);
        h.advance(BAR);
        assert_eq!(h.app.project().tracks[0].pattern, 0);
    }

    #[test]
    fn queued_patterns_on_several_tracks_switch_together_on_the_bar() {
        let mut h = Harness::new();
        h.session();
        h.advance(30);
        h.tap_button(Button::Note);
        tap(&mut h, pad(8, 2));
        tap(&mut h, pad(7, 5));
        h.advance(BAR - 30);
        let playing = |h: &Harness| {
            let t = &h.app.project().tracks;
            (t[0].pattern, t[1].pattern)
        };
        assert_eq!(playing(&h), (0, 0));
        h.advance(1);
        assert_eq!(playing(&h), (1, 4));
    }

    #[test]
    fn stop_switches_queued_patterns_now() {
        let mut h = arpeggio();
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        tap(&mut h, pad(8, 3));
        h.session();
        let track = &h.app.project().tracks[0];
        assert_eq!((track.pattern, track.queued), (2, None));
        assert_eq!(led(&h, 8, 3), by_velocity(HUE, 127));
    }

    #[test]
    fn the_right_column_selects_and_mutes_in_the_pattern_view_and_muted_rows_look_normal() {
        let mut h = Harness::new();
        h.tap_button(Button::Note);
        h.tap_button(Button::Scene(6));
        assert_eq!(h.app.selected(), 2);
        assert!((h.app.screen() == Screen::Pattern));
        shift_tap(&mut h, Button::Scene(7));
        assert!(h.app.project().tracks[1].muted);
        assert_eq!(track_led(&h, 1), MUTED);
        assert_eq!(led(&h, 7, 1), by_velocity(HUES[1], 127));
    }

    #[test]
    fn a_key_held_into_the_pattern_view_still_releases() {
        let mut h = arpeggio();
        h.press(pad(1, 1));
        h.tap_button(Button::Note);
        h.release(pad(1, 1));
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(1, note("C3"), 127)),
                (0, note_off(1, note("C3")))
            ]
        );
        assert_eq!(h.app.project().tracks[0].pattern, 0, "release does not tap");
    }

    #[test]
    fn a_step_held_into_the_pattern_view_is_dropped() {
        let mut h = arpeggio();
        h.press(pad(8, 1));
        h.tap_button(Button::Note);
        h.release(pad(8, 1));
        h.tap_button(Button::Note);
        assert_eq!(step_row(&h)[0], by_velocity(HUE, 100));
        assert_eq!(h.app.view().held_step(), None);
    }

    fn shift_down(h: &mut Harness) {
        h.sim.press_button(SHIFT).unwrap();
        h.sync();
    }

    fn shift_up(h: &mut Harness) {
        h.sim.release_button(SHIFT).unwrap();
        h.sync();
    }

    fn press_button(h: &mut Harness, button: Button) {
        h.sim.press_button(button).unwrap();
        h.sync();
    }

    fn release_button(h: &mut Harness, button: Button) {
        h.sim.release_button(button).unwrap();
        h.sync();
    }

    #[test]
    fn shift_tap_clears_a_step_and_shift_hold_copies_it_in_the_edit_view() {
        let mut h = arpeggio();
        shift_down(&mut h);
        tap(&mut h, pad(8, 2));
        shift_up(&mut h);
        assert_eq!(h.app.project().tracks[0].edited().steps[1], Step::default());
        assert_eq!(step_row(&h)[1], faint(HUE));
        shift_down(&mut h);
        h.press(pad(8, 4));
        assert_eq!(led(&h, 8, 4), held_step(HUE));
        shift_up(&mut h);
        tap(&mut h, pad(8, 1));
        tap(&mut h, pad(8, 8));
        h.release(pad(8, 4));
        let steps = &h.app.project().tracks[0].edited().steps;
        assert_eq!(steps[0], Step::with(vec![Note::new(note("C4"), 100)]));
        assert_eq!(steps[7], Step::with(vec![Note::new(note("C4"), 100)]));
        assert_eq!(steps[3], Step::with(vec![Note::new(note("C4"), 100)]));
    }

    #[test]
    fn shift_hold_a_pattern_and_tap_others_copies_it_across_tracks_without_queuing() {
        let mut h = Harness::with(with_pattern_2(Project::demo()));
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        shift_down(&mut h);
        h.press(pad(8, 2));
        assert_eq!(led(&h, 8, 2), held_step(HUES[0]));
        shift_up(&mut h);
        tap(&mut h, pad(6, 3));
        tap(&mut h, pad(8, 4));
        h.release(pad(8, 2));
        let tracks = &h.app.project().tracks;
        let source = tracks[0].patterns[1].clone();
        assert_eq!(tracks[2].patterns[2], source, "track 3 pattern 3");
        assert_eq!(tracks[0].patterns[3], source);
        assert_eq!(tracks[0].patterns[1], source, "source kept");
        assert_eq!(
            tracks.iter().map(|t| t.queued).collect::<Vec<_>>(),
            vec![None; 8]
        );
        assert_eq!(h.app.selected(), 0);
        assert_eq!(led(&h, 6, 3), dim(HUES[2]));
        assert_eq!(led(&h, 8, 2), dim(HUES[0]));
    }

    #[test]
    fn shift_tap_a_pattern_clears_it_without_queuing_or_selecting() {
        let mut h = Harness::new();
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        shift_down(&mut h);
        tap(&mut h, pad(7, 1));
        shift_up(&mut h);
        let track = &h.app.project().tracks[1];
        assert_eq!(track.patterns[0], Pattern::default());
        assert_eq!((track.pattern, track.queued), (0, None));
        assert_eq!(h.app.selected(), 0);
        h.instrument.clear();
        h.advance(PPQN * 2);
        assert!(ons(&h).iter().all(|(_, m)| m[0] == 0x90), "track 2 silent");
    }

    #[test]
    fn a_slow_shift_release_on_a_pattern_or_track_does_nothing() {
        let mut h = Harness::new();
        h.tap_button(Button::Note);
        shift_down(&mut h);
        h.press(pad(8, 1));
        h.advance(tap_ticks() + 1);
        h.release(pad(8, 1));
        press_button(&mut h, Button::Scene(7));
        h.advance(tap_ticks() + 1);
        release_button(&mut h, Button::Scene(7));
        shift_up(&mut h);
        assert_eq!(h.app.project().tracks[0], Project::demo().tracks[0]);
        assert!(!h.app.project().tracks[1].muted);
    }

    #[test]
    fn shift_hold_a_track_button_and_tap_others_copies_the_track_without_muting() {
        let mut h = Harness::new();
        shift_down(&mut h);
        press_button(&mut h, Button::Scene(7));
        assert_eq!(track_led(&h, 1), held_step(HUES[1]));
        shift_up(&mut h);
        h.tap_button(Button::Scene(5));
        h.tap_button(Button::Scene(8));
        release_button(&mut h, Button::Scene(7));
        let tracks = &h.app.project().tracks;
        let bass = Project::demo().tracks[1].clone();
        for (target, channel) in [(3, 3), (0, 0)] {
            assert_eq!(tracks[target].patterns, bass.patterns);
            assert_eq!(tracks[target].length, 6);
            assert_eq!(tracks[target].channel, channel);
        }
        assert!(tracks.iter().all(|t| !t.muted));
        assert_eq!(h.app.selected(), 0, "copying does not select");
        assert_eq!(track_led(&h, 1), dim(HUES[1]));
        assert_eq!(led(&h, 8, 7), OFF, "track 1 now 6 steps");
    }

    #[test]
    fn copying_onto_the_selected_track_moves_the_page_back() {
        let mut project = Project::demo();
        project.tracks[0].length = 64;
        let mut h = Harness::with(project);
        h.tap_button(Button::Right);
        assert_eq!(h.app.view().page(), 1);
        shift_down(&mut h);
        press_button(&mut h, Button::Scene(7));
        h.tap_button(Button::Scene(8));
        release_button(&mut h, Button::Scene(7));
        shift_up(&mut h);
        assert_eq!(h.app.view().page(), 0);
    }

    #[test]
    fn other_held_buttons_light_without_playing() {
        let mut h = arpeggio();
        let b = Button::CaptureMidi;
        h.sim.press_button(b).unwrap();
        h.sync();
        assert_eq!(h.sim.led(Control::Button(b)), HELD);
        h.sim.release_button(b).unwrap();
        h.sync();
        assert_eq!(h.sim.led(Control::Button(b)), OFF);
        assert!(h.instrument.sent().is_empty());
    }

    const CUSTOM: Control = Control::Button(Button::Custom);

    fn open_settings(h: &mut Harness) {
        shift_tap(h, Button::Custom);
    }

    #[test]
    fn shift_custom_toggles_the_settings_pages_with_custom_lit_and_custom_alone_does_nothing() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        assert_eq!(h.app.screen(), Screen::Edit);
        assert_eq!(h.sim.led(CUSTOM), OFF);
        open_settings(&mut h);
        assert_eq!(h.app.screen(), Screen::Settings);
        assert_eq!(h.sim.led(CUSTOM), SETTINGS_LIT);
        assert_eq!(led(&h, 8, 7), dim(HUE), "length page");
        assert_eq!(led(&h, 8, 8), by_velocity(HUE, 127), "step 8 of 8");
        assert_eq!(led(&h, 7, 1), OFF);
        open_settings(&mut h);
        assert_eq!(h.app.screen(), Screen::Edit);
        assert_eq!(h.sim.led(CUSTOM), OFF);
        assert_eq!(step_row(&h)[0], by_velocity(HUE, 100));
    }

    #[test]
    fn arrows_switch_settings_pages_and_reopening_returns_to_the_last_page() {
        let mut h = arpeggio();
        open_settings(&mut h);
        h.tap_button(Button::Right);
        h.tap_button(Button::Right);
        h.tap_button(Button::Up);
        assert_eq!(h.app.settings().page(), Page::Destination);
        assert_eq!(h.app.view().octave(), 0, "↑ does nothing");
        assert_eq!(h.sim.led(Control::Button(Button::Up)), OFF);
        open_settings(&mut h);
        h.tap_button(Button::Right);
        assert_eq!(
            h.app.view().page(),
            0,
            "→ pages steps again in the edit view"
        );
        open_settings(&mut h);
        assert_eq!(h.app.settings().page(), Page::Destination);
        assert_eq!(led(&h, 8, 1), by_velocity(HUE, 127), "channel 1");
    }

    #[test]
    fn settings_pages_follow_the_selected_track_and_track_buttons_still_mute() {
        let mut h = Harness::new();
        open_settings(&mut h);
        h.tap_button(Button::Scene(7));
        assert_eq!(h.app.screen(), Screen::Settings);
        assert_eq!(led(&h, 8, 6), by_velocity(HUES[1], 127), "track 2: 6 steps");
        h.press(pad(8, 4));
        assert_eq!(h.app.project().tracks[1].length, 4);
        assert_eq!(h.app.project().tracks[0].length, 8);
        shift_tap(&mut h, Button::Scene(6));
        assert!(h.app.project().tracks[2].muted);
    }

    #[test]
    fn note_goes_from_the_settings_pages_to_the_pattern_view_and_back_to_edit() {
        let mut h = arpeggio();
        open_settings(&mut h);
        h.tap_button(Button::Note);
        assert_eq!(h.app.screen(), Screen::Pattern);
        assert_eq!(h.sim.led(CUSTOM), OFF);
        assert_eq!(h.sim.led(NOTE), NOTE_LIT);
        h.tap_button(Button::Note);
        assert_eq!(h.app.screen(), Screen::Edit);
    }

    #[test]
    fn shift_and_a_settings_pad_does_nothing() {
        let mut h = arpeggio();
        open_settings(&mut h);
        shift_down(&mut h);
        tap(&mut h, pad(8, 2));
        shift_up(&mut h);
        assert_eq!(h.app.project().tracks[0].length, 8);
    }

    #[test]
    fn a_shorter_length_while_playing_applies_now_from_the_play_position() {
        let mut h = arpeggio();
        h.session();
        h.advance(13);
        open_settings(&mut h);
        tap(&mut h, pad(8, 2));
        assert_eq!(h.app.playhead(), Some(0), "position 12 in 2 steps");
        assert_eq!(led(&h, 8, 2), by_velocity(HUE, 127));
        h.instrument.clear();
        h.advance(24);
        let pitches: Vec<_> = ons(&h).into_iter().map(|(_, m)| m[1]).collect();
        assert_eq!(pitches, ["E3", "C3", "E3", "C3"].map(note).to_vec());
    }

    #[test]
    fn a_new_step_length_while_playing_applies_now() {
        let mut h = arpeggio();
        h.session();
        h.advance(1);
        open_settings(&mut h);
        h.tap_button(Button::Right);
        tap(&mut h, pad(8, 6));
        assert_eq!(h.app.project().tracks[0].step_length, StepLength::Eighth);
        h.instrument.clear();
        h.advance(24);
        assert_eq!(
            ons(&h),
            vec![
                (13, note_on(1, note("E3"), 100)),
                (25, note_on(1, note("G3"), 100))
            ]
        );
    }

    #[test]
    fn a_new_channel_while_playing_ends_sounding_notes_on_the_old_one() {
        let mut h = arpeggio();
        h.session();
        h.advance(3);
        open_settings(&mut h);
        h.tap_button(Button::Right);
        h.tap_button(Button::Right);
        tap(&mut h, pad(8, 3));
        assert_eq!(h.app.project().tracks[0].channel, 2);
        assert_eq!(h.app.project().tracks[0].port, 0);
        assert_eq!(led(&h, 1, 1), by_velocity(HUE, 127), "port 1");
        assert_eq!(led(&h, 1, 2), OFF, "only one port");
        h.instrument.clear();
        h.advance(4);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (7, note_off(1, note("C3"))),
                (7, note_on(3, note("E3"), 100))
            ]
        );
    }

    #[test]
    fn a_new_scale_and_root_change_the_keyboard_but_not_the_steps() {
        let mut h = arpeggio();
        open_settings(&mut h);
        for _ in 0..3 {
            h.tap_button(Button::Right);
        }
        tap(&mut h, pad(8, 2));
        tap(&mut h, pad(1, 6));
        let track = &h.app.project().tracks[0];
        assert_eq!((track.scale, track.root), (Scale::NaturalMinor, 9));
        assert_eq!(track.patterns, arpeggio_project().tracks[0].patterns);
        open_settings(&mut h);
        h.press(pad(1, 3));
        assert_eq!(h.instrument.notes(), vec![(0, note_on(1, note("C4"), 127))]);
    }

    #[test]
    fn a_step_held_into_the_settings_pages_is_dropped_and_a_held_key_releases() {
        let mut h = arpeggio();
        h.press(pad(8, 1));
        h.press(pad(1, 3));
        open_settings(&mut h);
        h.release(pad(1, 3));
        h.release(pad(8, 1));
        assert_eq!(h.app.view().held_step(), None);
        assert_eq!(h.app.project().tracks[0].length, 8, "releases do not set");
        assert_eq!(
            h.instrument.notes(),
            vec![
                (0, note_on(1, note("E3"), 127)),
                (0, note_off(1, note("E3")))
            ]
        );
    }
}
