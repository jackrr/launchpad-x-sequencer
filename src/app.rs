use std::collections::HashMap;
use std::time::Duration;

use crate::clock::{PPQN, TICKS_PER_CLOCK, Tick, tick_duration};
use crate::edit_view::{
    Area, EditView, HUES, INACTIVE_STEP, TAP, by_velocity, dim, held_step, pads,
};
use crate::global::Global;
use crate::guide::{Guide, root_name, scale_name, step_length_name};
use crate::launchpad::{Button, Control, Input, Led, LedColour, Output, Pad};
use crate::midi_port::{MidiError, MidiPort};
use crate::model::{Cc, Pattern, Project, TRACKS, Track};
use crate::params::{ParamPage, Target};
use crate::profile::Profile;
use crate::scheduler::{Scheduler, Voice};
use crate::settings::Settings;

/// The program on the other end of the Launchpad, writing to a Launchpad port and instrument ports.
pub trait App {
    /// Handles every waiting Launchpad message.
    fn poll(&mut self) -> Result<(), MidiError>;

    /// Called once per clock tick, in order.
    fn tick(&mut self, now: Tick) -> Result<(), MidiError>;

    /// The tempo ticks should come at.
    fn bpm(&self) -> f64;

    /// Returns the Launchpad to live mode.
    fn shutdown(&mut self) -> Result<(), MidiError>;

    /// The project, if it changed since the last call.
    fn take_change(&mut self) -> Option<Project> {
        None
    }

    /// What the Launchpad shows and what each control would do.
    fn guide(&self) -> Option<Guide> {
        None
    }
}

pub const HELD: LedColour = LedColour::Static(21);
pub const OFF: LedColour = LedColour::Static(0);
pub const PLAYING: LedColour = LedColour::Static(21);
pub const STOPPED: LedColour = LedColour::Static(1);
pub const SOUNDING: LedColour = LedColour::Rgb(127, 127, 127);
pub const MUTED: LedColour = INACTIVE_STEP;
pub const MUTED_SELECTED: LedColour = LedColour::Rgb(60, 60, 60);
pub const SHIFT: Button = Button::CaptureMidi;
pub const NOTE_LIT: LedColour = LedColour::Static(21);
pub const SETTINGS_LIT: LedColour = LedColour::Static(21);
pub const PARAMS_LIT: LedColour = LedColour::Static(21);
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
    Params,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    /// Start goes out on the next tick that sends MIDI clock.
    Starting,
    Playing {
        started_at: Tick,
    },
}

/// A pattern or track held with Shift: tapping others copies it onto them.
#[derive(Debug, Clone, Copy)]
struct Source<T> {
    item: T,
    pressed_at: Duration,
    /// Something else was pressed while it was held, so its release is not a tap.
    used: bool,
}

impl<T> Source<T> {
    fn new(item: T, now: Duration) -> Self {
        Source {
            item,
            pressed_at: now,
            used: false,
        }
    }

    fn is_tap(&self, now: Duration) -> bool {
        !self.used && now - self.pressed_at <= TAP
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
/// selected track in the edit view or settings pages, every track's patterns in the pattern
/// view, or tempo and swing on the global page.
pub struct Sequencer<L: MidiPort, I: MidiPort> {
    launchpad: L,
    /// Instrument ports, in config order.
    outputs: Vec<I>,
    scheduler: Scheduler,
    project: Project,
    transport: Transport,
    position: Option<Tick>,
    /// The latest tick, playing or not.
    now: Tick,
    /// Time since start, summed tick by tick at the tempo of each.
    elapsed: Duration,
    view: EditView,
    /// Index of the track in the edit view.
    selected: usize,
    screen: Screen,
    settings: Settings,
    params: ParamPage,
    global: Global,
    shift: bool,
    /// (pad, (track, pattern))
    held_pattern: Option<(Pad, Source<(usize, usize)>)>,
    held_track: Option<Source<usize>>,
    /// What each control was last sent.
    shown: HashMap<Control, LedColour>,
    /// Per instrument port.
    profiles: Vec<Profile>,
    /// What each (port, channel, CC) last put on the wire since play.
    cc_sent: HashMap<(usize, u8, Cc), u16>,
    rng: Rng,
    /// The project as `take_change` last returned it.
    reported: Project,
    /// Something happened that may have changed the project.
    may_have_changed: bool,
}

impl<L: MidiPort, I: MidiPort> Sequencer<L, I> {
    /// Needs at least one output, each with a profile. Tracks sending to a port past the last
    /// output move to it. Sends every base value.
    pub fn start(
        launchpad: L,
        outputs: Vec<I>,
        profiles: Vec<Profile>,
        mut project: Project,
    ) -> Result<Self, MidiError> {
        assert!(!outputs.is_empty(), "no outputs");
        assert_eq!(outputs.len(), profiles.len(), "a profile per output");
        for track in &mut project.tracks {
            track.port = track.port.min(outputs.len() - 1);
        }
        let mut sequencer = Sequencer {
            launchpad,
            profiles,
            outputs,
            scheduler: Scheduler::new(),
            reported: project.clone(),
            may_have_changed: false,
            project,
            transport: Transport::Stopped,
            position: None,
            now: 0,
            elapsed: Duration::ZERO,
            view: EditView::default(),
            selected: 0,
            screen: Screen::Edit,
            settings: Settings::default(),
            params: ParamPage::default(),
            global: Global::default(),
            shift: false,
            held_pattern: None,
            held_track: None,
            shown: HashMap::new(),
            cc_sent: HashMap::new(),
            rng: Rng::from_time(),
        };
        sequencer.relaunch()?;
        for port in 0..sequencer.outputs.len() {
            sequencer.send_bases(port)?;
        }
        Ok(sequencer)
    }

    /// Puts a freshly connected Launchpad in programmer mode and lights every LED, as if
    /// everything held was released.
    fn relaunch(&mut self) -> Result<(), MidiError> {
        self.launchpad.send(&Output::EnterProgrammerMode.encode())?;
        self.shown.clear();
        self.shift = false;
        self.held_pattern = None;
        self.held_track = None;
        let track = &mut self.project.tracks[self.selected];
        let port = track.port;
        for (channel, pitch) in self.view.release_all(track) {
            self.outputs[port].send(&[0x80 | channel, pitch, 0])?;
        }
        let session = match self.transport {
            Transport::Stopped => STOPPED,
            Transport::Starting | Transport::Playing { .. } => PLAYING,
        };
        self.light(Control::Button(Button::Session), session)?;
        self.draw()
    }

    fn send_all(&mut self, byte: u8) -> Result<(), MidiError> {
        for output in &mut self.outputs {
            output.send(&[byte])?;
        }
        Ok(())
    }

    fn handle_reconnects(&mut self) -> Result<(), MidiError> {
        if self.launchpad.take_reconnected() {
            self.relaunch()?;
        }
        for port in 0..self.outputs.len() {
            if self.outputs[port].take_reconnected() {
                self.reconnect_output(port);
                self.send_bases(port)?;
            }
        }
        Ok(())
    }

    /// A reconnected output has lost its notes and CC values.
    fn reconnect_output(&mut self, port: usize) {
        self.scheduler.forget_port(port);
        self.cc_sent.retain(|&(p, _, _), _| p != port);
    }

    /// Sends every base value of the tracks on `port`.
    fn send_bases(&mut self, port: usize) -> Result<(), MidiError> {
        let profile = &self.profiles[port];
        for track in self.project.tracks.iter().filter(|t| t.port == port) {
            let mut message = vec![0xB0 | track.channel];
            for cc in Cc::ALL {
                let (Some(value), Some(mapping)) = (track.base[cc as usize], profile.mapping(cc))
                else {
                    continue;
                };
                self.cc_sent
                    .insert((port, track.channel, cc), mapping.wire(value));
                message.extend(mapping.data(value));
            }
            if message.len() > 1 {
                self.outputs[port].send(&message)?;
            }
        }
        Ok(())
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

    pub fn params(&self) -> &ParamPage {
        &self.params
    }

    /// Seeds the dice that step probability rolls.
    pub fn seed(&mut self, seed: u64) {
        self.rng = Rng(seed.max(1));
    }

    /// Resends the port's base values under the new profile.
    pub fn set_profile(&mut self, port: usize, profile: Profile) -> Result<(), MidiError> {
        self.profiles[port] = profile;
        self.cc_sent.retain(|&(p, _, _), _| p != port);
        self.send_bases(port)?;
        self.draw()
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
            Screen::Settings => self.settings.leds(self.track(), hue, self.outputs.len()),
            Screen::Params => {
                let track = self.track();
                self.params.leds(track, &self.profiles[track.port], hue)
            }
            Screen::Global => {
                let beat = self.position.unwrap_or(self.now) % PPQN;
                Global::leds(&self.project, beat)
            }
        };
        let lit = |on: bool, colour| if on { colour } else { OFF };
        leds.push(Led {
            control: Control::Button(Button::Note),
            colour: lit(self.screen == Screen::Pattern, NOTE_LIT),
        });
        leds.push(Led {
            control: Control::Button(Button::Custom),
            colour: match self.screen {
                Screen::Settings => SETTINGS_LIT,
                Screen::Params => PARAMS_LIT,
                Screen::Edit | Screen::Pattern | Screen::Global => OFF,
            },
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

    /// What the Launchpad shows and what each control would do now.
    pub fn guide(&self) -> Guide {
        let mut g = Guide {
            leds: self.shown.clone(),
            ..Guide::default()
        };
        let track = self.track();
        match self.screen {
            Screen::Edit => {
                g.mode = "Edit".to_string();
                self.view.guide(track, &mut g);
            }
            Screen::Pattern => self.pattern_guide(&mut g),
            Screen::Settings => self
                .settings
                .guide(track, self.outputs.len(), self.shift, &mut g),
            Screen::Params => {
                let profile = &self.profiles[track.port];
                self.params.guide(track, profile, self.shift, &mut g);
            }
            Screen::Global => Global::guide(&self.project, self.shift, &mut g),
        }
        if self.shift {
            g.mode += " + Shift";
        }
        self.button_guide(&mut g);
        let mut status = self.status();
        status.push(String::new());
        status.append(&mut g.status);
        g.status = status;
        g
    }

    /// Transport, tempo and the selected track's settings.
    fn status(&self) -> Vec<String> {
        let transport = match (self.transport, self.position) {
            (Transport::Stopped, _) => "Stopped".to_string(),
            (Transport::Playing { .. }, Some(p)) => {
                format!("Playing  bar {}.{}", p / BAR + 1, p % BAR / PPQN + 1)
            }
            (Transport::Starting | Transport::Playing { .. }, _) => "Starting".to_string(),
        };
        let t = self.track();
        let mut pattern = format!("Track {}  pattern {}", self.selected + 1, t.pattern + 1);
        if let Some(q) = t.queued {
            pattern += &format!(" (queued {})", q + 1);
        }
        if t.muted {
            pattern += "  muted";
        }
        vec![
            transport,
            format!(
                "Tempo {} BPM  swing {}%",
                self.project.bpm, self.project.swing
            ),
            pattern,
            format!(
                "{} steps of {}  ch {}  out {}",
                t.length,
                step_length_name(t.step_length),
                t.channel + 1,
                t.port + 1
            ),
            format!("{} {}", root_name(t.root), scale_name(t.scale)),
        ]
    }

    /// Session, Note, Custom, Shift and the track buttons.
    fn button_guide(&self, g: &mut Guide) {
        let button = |b| Control::Button(b);
        let session = match (self.shift, self.screen, self.transport) {
            (true, Screen::Global, _) => "Edit",
            (true, ..) => "Global",
            (false, _, Transport::Stopped) => "Play",
            (false, _, Transport::Starting) => "Cancel",
            (false, _, Transport::Playing { .. }) => "Stop",
        };
        g.label(button(Button::Session), session, "");
        let note = if self.screen == Screen::Pattern {
            "Edit"
        } else {
            "Pattern"
        };
        g.label(button(Button::Note), note, "");
        let (custom, target) = match (self.shift, self.screen) {
            (true, Screen::Settings) => ("Edit", ""),
            (true, _) => ("Setting", ""),
            (false, Screen::Params) => ("Edit", ""),
            (false, Screen::Edit) if self.view.held_step().is_some() => ("Params", "steps"),
            (false, _) => ("Params", "base"),
        };
        g.label(button(Button::Custom), custom, target);
        g.label(button(SHIFT), "Shift", if self.shift { "held" } else { "" });
        for track in 0..TRACKS {
            let t = &self.project.tracks[track];
            let value = match self.held_track {
                Some(s) if s.item == track => "source",
                Some(_) => "paste",
                None if self.shift && t.muted => "unmute",
                None if self.shift => "mute",
                None => match (track == self.selected, t.muted) {
                    (true, true) => "sel M",
                    (true, false) => "sel",
                    (false, true) => "muted",
                    (false, false) => "",
                },
            };
            g.label(
                button(track_button(track)),
                format!("T{}", track + 1),
                value,
            );
        }
    }

    fn pattern_guide(&self, g: &mut Guide) {
        g.mode = "Patterns".to_string();
        for pad in pads() {
            let (track, pattern) = pattern_at(pad);
            let t = &self.project.tracks[track];
            let value = match self.held_pattern {
                Some((_, s)) if s.item == (track, pattern) => "source",
                Some(_) => "paste",
                None if t.pattern == pattern => "play",
                None if t.queued == Some(pattern) => "queued",
                None if t.has_notes(pattern) => "notes",
                None => "",
            };
            g.label(
                Control::Pad(pad),
                format!("T{}P{}", track + 1, pattern + 1),
                value,
            );
        }
        for (i, t) in self.project.tracks.iter().enumerate() {
            let mut line = format!("T{}: pattern {}", i + 1, t.pattern + 1);
            if let Some(q) = t.queued {
                line += &format!(" (queued {})", q + 1);
            }
            g.status(line);
        }
        if self.shift {
            g.status("Shift: tap a pattern clears it, hold one and tap others to copy");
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
        self.may_have_changed = true;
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
            self.held_track = Some(Source::new(track, self.elapsed));
        } else {
            if track != self.selected {
                self.params.open(Target::Base);
            }
            self.selected = track;
            self.view.select(&self.project.tracks[track]);
        }
    }

    /// Opens the parameter page on whatever is held in the edit view, or closes it.
    fn press_custom(&mut self) {
        let target = match self.screen {
            Screen::Params => return self.toggle(Screen::Params),
            Screen::Edit => self.view.latch(),
            Screen::Pattern | Screen::Settings | Screen::Global => Target::Base,
        };
        self.params.open(target);
        self.screen = Screen::Params;
        self.view.select(&self.project.tracks[self.selected]);
    }

    /// Sends the selected track's base value for `cc` now.
    fn send_base(&mut self, cc: Cc) -> Result<(), MidiError> {
        let track = &self.project.tracks[self.selected];
        let (Some(value), Some(mapping)) = (
            track.base[cc as usize],
            self.profiles[track.port].mapping(cc),
        ) else {
            return Ok(());
        };
        let key = (track.port, track.channel, cc);
        self.cc_sent.insert(key, mapping.wire(value));
        let mut message = vec![0xB0 | track.channel];
        message.extend(mapping.data(value));
        self.outputs[track.port].send(&message)
    }

    /// A Shift tap toggles the track's mute.
    fn release_track(&mut self, track: usize) -> Result<(), MidiError> {
        let Some(source) = self.held_track.filter(|s| s.item == track) else {
            return Ok(());
        };
        self.held_track = None;
        if !source.is_tap(self.elapsed) {
            return Ok(());
        }
        let muted = &mut self.project.tracks[track].muted;
        *muted = !*muted;
        if *muted {
            self.scheduler.release_track(&mut self.outputs, track)?;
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
            self.held_pattern = Some((pad, Source::new((track, pattern), self.elapsed)));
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
        if source.is_tap(self.elapsed) {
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
                self.settings
                    .press(track, pad, self.outputs.len(), self.shift);
                self.view.select(&self.project.tracks[self.selected]);
                return Ok(());
            }
            Screen::Params => {
                if !self.shift
                    && let Some(cc) = self.params.press(track, &self.profiles[track.port], pad)
                {
                    self.send_base(cc)?;
                }
                return Ok(());
            }
            Screen::Global => {
                if !self.shift {
                    self.global.press(&mut self.project, pad, self.elapsed);
                }
                return Ok(());
            }
            Screen::Edit => {}
        }
        match self.view.area(pad) {
            Area::Step(step) => self
                .view
                .press_step(track, pad, step, self.elapsed, self.shift),
            Area::Key => {
                if let Some(pitch) = self.view.press_key(track, pad, velocity) {
                    self.outputs[track.port].send(&[0x90 | track.channel, pitch, velocity])?;
                }
            }
        }
        Ok(())
    }

    fn release_pad(&mut self, pad: Pad) -> Result<(), MidiError> {
        if self.view.is_key_pressed(pad) {
            let track = &mut self.project.tracks[self.selected];
            if let Some((channel, pitch)) = self.view.release_key(track, pad) {
                self.outputs[track.port].send(&[0x80 | channel, pitch, 0])?;
            }
            return Ok(());
        }
        if self.release_pattern_pad(pad) || self.screen != Screen::Edit {
            return Ok(());
        }
        if let Area::Step(_) = self.view.area(pad) {
            let track = &mut self.project.tracks[self.selected];
            self.view.release_step(track, pad, self.elapsed);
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
        self.cc_sent.clear();
        self.switch_queued();
        self.send_all(STOP)?;
        self.scheduler.all_notes_off(&mut self.outputs)?;
        self.draw()
    }

    fn play_steps(&mut self, now: Tick, position: Tick) -> Result<(), MidiError> {
        for (i, track) in self.project.tracks.iter().enumerate() {
            if track.muted {
                continue;
            }
            let Some(step) = track
                .step_starting(position, self.project.swing)
                .filter(|s| s.active && !s.notes.is_empty())
            else {
                continue;
            };
            if !self.rng.roll(track.step_probability(step)) {
                continue;
            }
            let profile = &self.profiles[track.port];
            let mut message = vec![0xB0 | track.channel];
            for cc in Cc::ALL {
                let (Some(value), Some(mapping)) = (track.cc_value(step, cc), profile.mapping(cc))
                else {
                    continue;
                };
                let wire = mapping.wire(value);
                if self.cc_sent.insert((track.port, track.channel, cc), wire) != Some(wire) {
                    message.extend(mapping.data(value));
                }
            }
            if message.len() > 1 {
                self.outputs[track.port].send(&message)?;
            }
            for note in &step.notes {
                let voice = Voice {
                    track: i,
                    port: track.port,
                    channel: track.channel,
                    note: note.pitch,
                };
                self.scheduler.note(
                    &mut self.outputs,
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

/// Xorshift dice for step probability.
#[derive(Debug)]
struct Rng(u64);

impl Rng {
    fn from_time() -> Rng {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        Rng(nanos.max(1))
    }

    /// True with `percent` chance; 0 and 100 are certain and draw nothing.
    fn roll(&mut self, percent: u8) -> bool {
        match percent {
            0 => false,
            100.. => true,
            p => {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 % 100 < u64::from(p)
            }
        }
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
        self.handle_reconnects()?;
        while let Some(message) = self.launchpad.try_recv()? {
            self.may_have_changed = true;
            let input = Input::decode(&message);
            if let Some(Input::ButtonPressed(_)) = input {
                self.interrupt();
            }
            match input {
                Some(Input::PadPressed { pad, velocity }) => self.press_pad(pad, velocity)?,
                Some(Input::PadReleased(pad)) => self.release_pad(pad)?,
                Some(Input::ButtonPressed(Button::Session)) => {
                    if self.shift {
                        self.toggle(Screen::Global);
                    } else {
                        self.play_or_stop()?;
                    }
                }
                Some(Input::ButtonPressed(Button::Note)) => self.toggle(Screen::Pattern),
                Some(Input::ButtonPressed(Button::Custom)) => {
                    if self.shift {
                        self.toggle(Screen::Settings);
                    } else {
                        self.press_custom();
                    }
                }
                Some(Input::ButtonPressed(button)) if is_arrow(button) => match self.screen {
                    Screen::Edit => {
                        self.view.arrow(&self.project.tracks[self.selected], button);
                    }
                    Screen::Settings => self.settings.arrow(button),
                    Screen::Params => {
                        let track = &mut self.project.tracks[self.selected];
                        let up = button == Button::Up;
                        if (up || button == Button::Down)
                            && let Some(cc) =
                                self.params
                                    .nudge(track, &self.profiles[track.port], up, self.shift)
                        {
                            self.send_base(cc)?;
                        }
                    }
                    Screen::Global => {
                        if matches!(button, Button::Up | Button::Down) {
                            Global::nudge(&mut self.project, button == Button::Up, self.shift);
                        }
                    }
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
        self.elapsed += tick_duration(self.bpm());
        if now % TICKS_PER_CLOCK == 1 {
            if self.transport == Transport::Starting {
                self.send_all(START)?;
                self.transport = Transport::Playing { started_at: now };
            }
            self.send_all(CLOCK)?;
        }
        self.scheduler.release_due(&mut self.outputs, now)?;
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

    fn bpm(&self) -> f64 {
        f64::from(self.project.bpm)
    }

    fn shutdown(&mut self) -> Result<(), MidiError> {
        if let Transport::Playing { .. } = self.transport {
            self.stop()?;
        }
        self.launchpad.send(&Output::ExitProgrammerMode.encode())
    }

    /// Compares projects only after input or a pattern switch.
    fn take_change(&mut self) -> Option<Project> {
        if !std::mem::take(&mut self.may_have_changed) || self.project == self.reported {
            return None;
        }
        self.reported = self.project.clone();
        Some(self.project.clone())
    }

    fn guide(&self) -> Option<Guide> {
        Some(Sequencer::guide(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::PPQN;
    use crate::edit_view::{ARROW, PLAYHEAD, PRESSED_KEY, SCALE_KEY, faint, held_step};
    use crate::launchpad::Output;
    use crate::midi_port::MemoryPort;
    use crate::model::{MAX_VALUE, Note, Scale, Step, StepLength};
    use crate::settings::Page;
    use crate::testing::{FakeClock, Frame, Harness, Sent, note, note_off, note_on};

    const SESSION: Control = Control::Button(Button::Session);
    const HUE: u8 = HUES[0];
    /// `TAP` at 120 BPM.
    const TAP_TICKS: Tick = 48;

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
    fn clock_is_sent_every_4th_tick_while_stopped() {
        let mut h = arpeggio();
        h.advance(PPQN);
        let sent = h.instrument.sent();
        assert_eq!(sent.len(), 24);
        assert!(sent.iter().all(|(_, m)| m == &[CLOCK]));
        assert_eq!(
            sent[..3].iter().map(|(t, _)| *t).collect::<Vec<_>>(),
            [1, 5, 9]
        );
        assert_eq!(h.app.position(), None);
    }

    #[test]
    fn play_sends_start_on_the_next_clock_tick_before_its_clock_and_step_1() {
        let mut h = arpeggio();
        h.advance(6);
        h.instrument.clear();
        h.session();
        assert!(h.instrument.sent().is_empty(), "nothing until the tick");
        h.advance(2);
        assert!(
            h.instrument.sent().is_empty(),
            "nor on ticks between clocks"
        );
        h.advance(1);
        assert_eq!(
            h.instrument.sent(),
            vec![
                (9, vec![START]),
                (9, vec![CLOCK]),
                (9, note_on(1, note("C3"), 100))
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
                .map(|(i, n)| (1 + 24 * i as Tick, note_on(1, note(n), 100)))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn each_note_lasts_one_step() {
        let mut h = arpeggio();
        h.session();
        h.advance(49);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (1, note_on(1, note("C3"), 100)),
                (25, note_off(1, note("C3"))),
                (25, note_on(1, note("E3"), 100)),
                (49, note_off(1, note("E3"))),
                (49, note_on(1, note("G3"), 100)),
            ]
        );
    }

    #[test]
    fn the_pattern_loops_after_8_steps() {
        let mut h = arpeggio();
        h.session();
        h.advance(192);
        h.instrument.clear();
        h.advance(1);
        assert_eq!(h.app.playhead(), Some(0));
        assert_eq!(
            h.instrument.notes(),
            vec![(193, note_on(1, note("C3"), 100))]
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
        h.advance(97);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (1, note_on(4, 60, 90)),
                (1, note_on(4, 64, 50)),
                (25, note_off(4, 64)),
                (49, note_off(4, 60)),
                (97, note_on(4, 60, 90)),
                (97, note_on(4, 64, 50)),
            ]
        );
    }

    #[test]
    fn inactive_steps_keep_their_notes_silent() {
        let mut project = Project::default();
        project.tracks[0].patterns[0].steps[0] = Step {
            active: false,
            notes: vec![Note::new(60, 100)],
            ..Step::default()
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
        h.advance(25);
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
        h.advance(6);
        h.session();
        h.instrument.clear();
        h.advance(1);
        assert_eq!(h.app.position(), Some(0));
        assert_eq!(
            h.instrument.sent(),
            vec![
                (37, vec![START]),
                (37, vec![CLOCK]),
                (37, note_on(1, 60, 100))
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
        assert_eq!(
            h.sim.led(Control::Button(Button::Down)),
            crate::edit_view::OCTAVE_AWAY[0],
            "an octave down: ▼ is green"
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
        h.advance(TAP_TICKS + 1);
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
        h.advance(TAP_TICKS + 1);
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
        h.advance(73);
        assert_eq!(
            h.instrument.notes()[..2],
            [
                (1, note_on(1, note("C3"), 100)),
                (25, note_on(1, note("E3"), 100))
            ]
        );
        assert!(
            h.instrument
                .notes()
                .contains(&(73, note_off(1, note("C3"))))
        );
    }

    #[test]
    fn the_keyboard_lights_the_playing_step_in_white() {
        let mut h = arpeggio();
        h.session();
        h.advance(25);
        h.sim.poll().unwrap();
        assert_eq!(led(&h, 1, 3), by_velocity(3, 100), "step 2 plays E3");
        assert_eq!(led(&h, 1, 5), SCALE_KEY);
        h.advance(24);
        h.sim.poll().unwrap();
        assert_eq!(led(&h, 1, 5), by_velocity(3, 100), "step 3 plays G3");
        assert_eq!(led(&h, 1, 3), SCALE_KEY);
    }

    #[test]
    fn only_changed_leds_are_sent() {
        let (app_port, mut device) = MemoryPort::pair();
        let clock = FakeClock::new();
        let mut app = Sequencer::start(
            app_port,
            vec![clock.recording_port()],
            vec![Profile::gr1()],
            arpeggio_project(),
        )
        .unwrap();
        let first = led_messages(&mut device);
        assert_eq!(
            first.iter().map(Vec::len).sum::<usize>(),
            1 + 64 + 4 + 2 + 8
        );
        app.tick(1).unwrap();
        assert!(led_messages(&mut device).is_empty());
        app.play_or_stop().unwrap();
        led_messages(&mut device);
        app.tick(5).unwrap();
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
            .map(|(i, n)| (1 + 48 * i as Tick, note_on(2, note(n), 90)))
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
        h.advance(49);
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
        h.advance(168);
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
        h.advance(37);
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
        h.advance(BAR - 37);
        assert_eq!(
            ons(&h).last(),
            Some(&(337, note_on(1, note("C3"), 100))),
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
        h.advance(TAP_TICKS + 1);
        h.release(pad(8, 1));
        press_button(&mut h, Button::Scene(7));
        h.advance(TAP_TICKS + 1);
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
    fn shift_custom_toggles_the_settings_pages_with_custom_lit() {
        let mut h = arpeggio();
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
    fn shift_tap_on_the_clear_page_clears_the_selected_track_only_and_stays() {
        let mut h = Harness::new();
        h.session();
        h.advance(1);
        open_settings(&mut h);
        for _ in 0..4 {
            h.tap_button(Button::Right);
        }
        assert_eq!(h.app.settings().page(), Page::Clear);
        tap(&mut h, pad(5, 5));
        assert_eq!(h.app.project().tracks[0], Project::demo().tracks[0]);
        shift_down(&mut h);
        tap(&mut h, pad(5, 5));
        shift_up(&mut h);
        let tracks = &h.app.project().tracks;
        let mut cleared = Track::new(tracks[0].channel);
        cleared.port = tracks[0].port;
        assert_eq!(tracks[0], cleared);
        assert_eq!(tracks[1], Project::demo().tracks[1]);
        assert_eq!(h.app.screen(), Screen::Settings);
        assert_eq!(h.app.settings().page(), Page::Clear);
        let channel = 0x90 | tracks[0].channel;
        h.instrument.clear();
        h.advance(PPQN * 2);
        assert!(
            ons(&h).iter().all(|(_, m)| m[0] != channel),
            "track 1 silent"
        );
    }

    #[test]
    fn a_shorter_length_while_playing_applies_now_from_the_play_position() {
        let mut h = arpeggio();
        h.session();
        h.advance(49);
        open_settings(&mut h);
        tap(&mut h, pad(8, 2));
        assert_eq!(h.app.playhead(), Some(0), "position 48 in 2 steps");
        assert_eq!(led(&h, 8, 2), by_velocity(HUE, 127));
        h.instrument.clear();
        h.advance(96);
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
        h.advance(96);
        assert_eq!(
            ons(&h),
            vec![
                (49, note_on(1, note("E3"), 100)),
                (97, note_on(1, note("G3"), 100))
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
        h.advance(22);
        assert_eq!(
            h.instrument.notes(),
            vec![
                (25, note_off(1, note("C3"))),
                (25, note_on(3, note("E3"), 100))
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

    fn ccs(h: &Harness) -> Vec<Sent> {
        h.instrument
            .sent()
            .into_iter()
            .filter(|(_, m)| m[0] & 0xF0 == 0xB0)
            .collect()
    }

    fn cc(channel: u8, number: u8, value: u8) -> Vec<u8> {
        vec![0xB0 | (channel - 1), number, value]
    }

    /// One NRPN in running status.
    fn nrpn(channel: u8, number: u16, value: u16) -> Vec<u8> {
        let mut m = vec![0xB0 | (channel - 1)];
        m.extend(nrpn_data(number, value));
        m
    }

    fn nrpn_data(number: u16, value: u16) -> [u8; 8] {
        let hi_lo = |v: u16| ((v >> 7) as u8, (v & 0x7F) as u8);
        let ((n1, n2), (v1, v2)) = (hi_lo(number), hi_lo(value));
        [99, n1, 98, n2, 6, v1, 38, v2]
    }

    /// Holds `steps`, taps Custom, then releases them.
    fn open_params_on(h: &mut Harness, steps: &[Pad]) {
        for p in steps {
            h.press(*p);
        }
        h.tap_button(Button::Custom);
        for p in steps {
            h.release(*p);
        }
    }

    #[test]
    fn custom_opens_the_parameter_page_latched_on_held_steps_and_again_closes_it() {
        let mut h = arpeggio();
        open_params_on(&mut h, &[pad(8, 2), pad(8, 4)]);
        assert_eq!(h.app.screen(), Screen::Params);
        assert_eq!(
            *h.app.params().target(),
            Target::Steps {
                steps: vec![1, 3],
                note: None
            }
        );
        assert_eq!(h.sim.led(CUSTOM), PARAMS_LIT);
        assert_eq!(led(&h, 6, 1), OFF, "volume unset");
        assert_eq!(led(&h, 7, 1), OFF);
        assert_eq!(led(&h, 2, 2), OFF, "tune unset");
        assert_eq!(
            h.app.project().tracks[0].edited().steps[1],
            arpeggio_project().tracks[0].patterns[0].steps[1],
            "releasing the steps does not toggle them"
        );
        h.tap_button(Button::Custom);
        assert_eq!(h.app.screen(), Screen::Edit);
        assert_eq!(h.sim.led(CUSTOM), OFF);
        assert_eq!(step_row(&h)[1], by_velocity(HUE, 100));
    }

    #[test]
    fn custom_with_no_step_held_edits_base_values_and_shift_custom_goes_to_settings() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        assert_eq!(*h.app.params().target(), Target::Base);
        shift_tap(&mut h, Button::Custom);
        assert_eq!(h.app.screen(), Screen::Settings);
        h.tap_button(Button::Custom);
        assert_eq!(h.app.screen(), Screen::Params);
        assert_eq!(*h.app.params().target(), Target::Base);
    }

    #[test]
    fn a_base_value_is_sent_as_soon_as_it_changes() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        h.press(pad(4, 3));
        h.press(pad(8, 2));
        assert_eq!(
            ccs(&h),
            vec![(0, nrpn(1, 2, 7021)), (0, nrpn(1, 67, 16383))]
        );
        assert_eq!(
            h.app.project().tracks[0].base[Cc::Position as usize],
            Some(7021)
        );
    }

    #[test]
    fn up_and_down_nudge_and_shift_nudges_coarsely() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        h.press(pad(4, 3));
        h.tap_button(Button::Up);
        shift_down(&mut h);
        h.tap_button(Button::Up);
        h.tap_button(Button::Down);
        shift_up(&mut h);
        h.tap_button(Button::Down);
        let values: Vec<u16> = ccs(&h)
            .into_iter()
            .map(|(_, m)| u16::from(m[6]) << 7 | u16::from(m[8]))
            .collect();
        assert_eq!(values, vec![7021, 7149, 8173, 7149, 7021]);
        assert_eq!(h.sim.led(Control::Button(Button::Up)), ARROW);
        assert_eq!(h.app.view().octave(), 0, "the keyboard did not move");
    }

    #[test]
    fn a_lock_is_sent_before_its_steps_notes_and_reverts_on_the_next_step() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        h.press(pad(4, 3));
        h.tap_button(Button::Custom);
        open_params_on(&mut h, &[pad(8, 2)]);
        h.press(pad(8, 3));
        h.tap_button(Button::Custom);
        h.instrument.clear();
        h.session();
        h.advance(73);
        let sent: Vec<Sent> = h
            .instrument
            .sent_without_clock()
            .into_iter()
            .filter(|(_, m)| m[0] & 0xF0 != 0x80)
            .collect();
        assert_eq!(
            sent,
            vec![
                (1, note_on(1, note("C3"), 100)),
                (25, nrpn(1, 2, 16383)),
                (25, note_on(1, note("E3"), 100)),
                (49, nrpn(1, 2, 7021)),
                (49, note_on(1, note("G3"), 100)),
                (73, note_on(1, note("C4"), 100)),
            ],
            "7021 was already sent; unchanged values are not resent"
        );
    }

    #[test]
    fn stopping_forgets_what_was_sent_so_play_sends_it_again() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        h.press(pad(4, 3));
        h.session();
        h.advance(4);
        h.session();
        h.instrument.clear();
        h.session();
        h.advance(1);
        assert_eq!(ccs(&h), vec![(5, nrpn(1, 2, 7021))]);
    }

    #[test]
    fn a_lock_with_no_base_value_does_not_revert() {
        let mut h = arpeggio();
        open_params_on(&mut h, &[pad(8, 2)]);
        h.press(pad(5, 2));
        h.session();
        h.advance(192);
        assert_eq!(
            ccs(&h),
            vec![(25, nrpn(1, 67, 8192))],
            "sent once, kept through the loop"
        );
    }

    #[test]
    fn a_track_at_0_percent_is_silent_unless_a_step_locks_100() {
        let mut h = arpeggio();
        h.tap_button(Button::Custom);
        h.press(pad(4, 3));
        h.press(pad(1, 8));
        assert_eq!(h.app.project().tracks[0].probability, 0);
        h.tap_button(Button::Custom);
        h.instrument.clear();
        h.session();
        h.advance(192);
        assert!(ons(&h).is_empty());
        assert!(ccs(&h).is_empty(), "skipped steps send nothing");
        open_params_on(&mut h, &[pad(8, 3)]);
        h.press(pad(8, 8));
        h.instrument.clear();
        h.advance(384);
        assert_eq!(
            ons(&h).into_iter().map(|(_, m)| m[1]).collect::<Vec<_>>(),
            vec![note("G3"), note("G3")]
        );
    }

    #[test]
    fn a_step_at_50_percent_plays_about_half_its_loops() {
        let mut h = arpeggio();
        open_params_on(&mut h, &[pad(8, 1)]);
        h.press(pad(5, 8));
        h.session();
        h.advance(192 * 200);
        let c3s = ons(&h).iter().filter(|(t, _)| (t - 1) % 192 == 0).count();
        assert!((70..=130).contains(&c3s), "{c3s} of 200");
        let others = ons(&h).len() - c3s;
        assert_eq!(others, 200 * 6, "other steps always play");
    }

    #[test]
    fn hold_step_and_key_then_custom_edits_that_note_only_and_keeps_it() {
        let mut h = arpeggio();
        h.press(pad(8, 1));
        h.press(pad(1, 3));
        h.release(pad(1, 3));
        h.press(pad(1, 1));
        h.tap_button(Button::Custom);
        h.release(pad(1, 1));
        h.release(pad(8, 1));
        assert_eq!(
            *h.app.params().target(),
            Target::Steps {
                steps: vec![0],
                note: Some(note("C3"))
            }
        );
        h.press(pad(1, 1));
        h.press(pad(5, 7));
        let notes = &h.app.project().tracks[0].edited().steps[0].notes;
        assert_eq!(
            *notes,
            vec![
                Note {
                    pitch: note("C3"),
                    velocity: 100,
                    length: 12
                },
                Note::new(note("E3"), 127)
            ]
        );
    }

    #[test]
    fn selecting_another_track_on_the_parameter_page_edits_its_base_values() {
        let mut h = Harness::new();
        open_params_on(&mut h, &[pad(8, 1)]);
        h.tap_button(Button::Scene(7));
        assert_eq!(h.app.screen(), Screen::Params);
        assert_eq!(*h.app.params().target(), Target::Base);
        h.press(pad(3, 4));
        assert_eq!(
            h.app.project().tracks[1].base[Cc::Density as usize],
            Some(4681)
        );
        assert_eq!(ccs(&h), vec![(0, cc(2, 3, 36))], "4681 >> 7");
    }

    #[test]
    fn a_steps_locks_go_out_as_one_running_status_message_before_its_notes() {
        let mut h = arpeggio();
        open_params_on(&mut h, &[pad(8, 2)]);
        h.press(pad(8, 2));
        h.press(pad(4, 3));
        h.press(pad(8, 4));
        h.press(pad(2, 6));
        h.tap_button(Button::Custom);
        h.session();
        h.advance(217);
        let mut locks = vec![0xB0];
        locks.extend(nrpn_data(67, 16383));
        locks.extend(nrpn_data(2, 7021));
        locks.extend([3, 127, 5, 18]);
        let sent: Vec<Sent> = h
            .instrument
            .sent_without_clock()
            .into_iter()
            .filter(|(t, m)| (*t == 25 && m[0] != 0x80) || m[0] == 0xB0)
            .collect();
        assert_eq!(
            sent,
            vec![(25, locks), (25, note_on(1, note("E3"), 100))],
            "tune, position, density, spray; nothing resent on the next loop"
        );
    }

    #[test]
    fn a_cc_is_resent_only_when_its_7_bits_change_and_an_nrpn_when_its_14_bits_do() {
        let mut project = arpeggio_project();
        let steps = &mut project.tracks[0].patterns[0].steps;
        for (i, (density, position)) in [(128, 130), (200, 200), (256, 200)].into_iter().enumerate()
        {
            steps[i].locks[Cc::Density as usize] = Some(density);
            steps[i].locks[Cc::Position as usize] = Some(position);
        }
        let mut h = Harness::with(project);
        h.session();
        h.advance(49);
        let mut first = vec![0xB0];
        first.extend(nrpn_data(2, 130));
        first.extend([3, 1]);
        assert_eq!(
            ccs(&h),
            vec![(1, first), (25, nrpn(1, 2, 200)), (49, cc(1, 3, 2))]
        );
    }

    #[test]
    fn another_profile_maps_the_faders_to_its_own_numbers() {
        let mut h = arpeggio();
        h.app.set_profile(0, Profile::generic()).unwrap();
        h.tap_button(Button::Custom);
        h.press(pad(5, 2));
        h.press(pad(8, 3));
        assert_eq!(ccs(&h), vec![(0, cc(1, 20, 64)), (0, cc(1, 16, 127))]);
    }

    #[test]
    fn a_fader_the_profile_leaves_out_is_never_sent() {
        let mut project = arpeggio_project();
        project.tracks[0].base[Cc::Tune as usize] = Some(0);
        project.tracks[0].base[Cc::Density as usize] = Some(16383);
        let mut h = Harness::with(project);
        h.instrument.clear();
        let profile = Profile::parse("name = \"x\"\ndensity = { cc = 74 }").unwrap();
        h.app.set_profile(0, profile).unwrap();
        assert_eq!(
            ccs(&h),
            vec![(0, cc(1, 74, 127))],
            "resent under the new profile"
        );
        h.session();
        h.advance(48);
        assert_eq!(ccs(&h), vec![(0, cc(1, 74, 127))]);
    }

    #[test]
    fn start_sends_every_tracks_base_values_to_its_port_once() {
        let mut project = arpeggio_project();
        project.tracks[0].base[Cc::Density as usize] = Some(MAX_VALUE);
        project.tracks[0].base[Cc::Grain as usize] = Some(0);
        project.tracks[1].port = 1;
        project.tracks[1].base[Cc::Spray as usize] = Some(MAX_VALUE);
        let mut h = Harness::with_outputs(project, 2);
        let channel_2 = h.app.project().tracks[1].channel + 1;
        assert_eq!(ccs(&h), vec![(0, vec![0xB0, 3, 127, 4, 0])]);
        assert_eq!(
            h.outputs[1].sent_without_clock(),
            vec![(0, cc(channel_2, 5, 127))]
        );
        h.session();
        h.advance(48);
        assert_eq!(ccs(&h).len(), 1, "unchanged values are not resent on play");
    }

    fn open_global(h: &mut Harness) {
        shift_tap(h, Button::Session);
    }

    #[test]
    fn shift_session_toggles_the_global_page_without_playing() {
        let mut h = arpeggio();
        open_global(&mut h);
        assert_eq!(h.app.screen(), Screen::Global);
        assert_eq!(h.sim.led(SESSION), STOPPED);
        h.advance(PPQN);
        assert!(h.instrument.sent_without_clock().is_empty());
        assert_ne!(led(&h, 8, 6), OFF, "120: top of the 0");
        assert_eq!(led(&h, 7, 7), OFF, "middle of the 0");
        open_global(&mut h);
        assert_eq!(h.app.screen(), Screen::Edit);
        assert_eq!(step_row(&h)[0], by_velocity(HUE, 100));
    }

    #[test]
    fn note_and_custom_leave_the_global_page_and_track_buttons_still_select() {
        let mut h = Harness::new();
        open_global(&mut h);
        h.tap_button(Button::Note);
        assert_eq!(h.app.screen(), Screen::Pattern);
        open_global(&mut h);
        h.tap_button(Button::Custom);
        assert_eq!(h.app.screen(), Screen::Params);
        assert_eq!(*h.app.params().target(), Target::Base);
        open_global(&mut h);
        h.tap_button(Button::Scene(7));
        assert_eq!((h.app.screen(), h.app.selected()), (Screen::Global, 1));
        shift_tap(&mut h, Button::Scene(7));
        assert!(h.app.project().tracks[1].muted);
    }

    #[test]
    fn up_and_down_nudge_the_tempo_and_ticks_follow_it() {
        let mut h = arpeggio();
        open_global(&mut h);
        h.tap_button(Button::Up);
        assert_eq!((h.app.project().bpm, h.app.bpm()), (121, 121.0));
        shift_down(&mut h);
        h.tap_button(Button::Down);
        h.tap_button(Button::Down);
        shift_up(&mut h);
        assert_eq!(h.app.project().bpm, 101);
    }

    #[test]
    fn tapping_the_tap_pad_sets_the_tempo_from_time_between_taps() {
        let mut h = arpeggio();
        open_global(&mut h);
        tap(&mut h, pad(1, 1));
        h.advance(PPQN * 2);
        tap(&mut h, pad(1, 1));
        assert_eq!(h.app.project().bpm, 60, "2 beats at 120 is 1 s");
        h.advance(PPQN / 2);
        tap(&mut h, pad(1, 1));
        assert_eq!(
            h.app.project().bpm,
            80,
            "then half a beat at 60: mean of 1 s and 0.5 s"
        );
    }

    #[test]
    fn shift_and_a_global_pad_does_nothing() {
        let mut h = arpeggio();
        open_global(&mut h);
        shift_down(&mut h);
        tap(&mut h, pad(2, 8));
        shift_up(&mut h);
        assert_eq!(h.app.project().swing, 50);
    }

    #[test]
    fn swing_delays_the_even_numbered_steps_while_playing() {
        let mut h = arpeggio();
        open_global(&mut h);
        tap(&mut h, pad(2, 8));
        assert_eq!(h.app.project().swing, 75);
        h.session();
        h.advance(PPQN);
        let times: Vec<_> = ons(&h).into_iter().map(|(t, _)| t).collect();
        assert_eq!(times, vec![1, 37, 49, 85]);
    }

    #[test]
    fn the_tap_pad_flashes_on_each_beat_from_play() {
        let mut h = arpeggio();
        open_global(&mut h);
        h.session();
        h.advance(1);
        h.sim.poll().unwrap();
        let bright = led(&h, 1, 1);
        h.advance(PPQN / 4);
        h.sim.poll().unwrap();
        assert_ne!(led(&h, 1, 1), bright);
        h.advance(PPQN * 3 / 4);
        h.sim.poll().unwrap();
        assert_eq!(led(&h, 1, 1), bright, "position 96 is beat 2");
    }

    #[test]
    fn a_tap_is_250_ms_whatever_the_tempo() {
        let mut project = arpeggio_project();
        project.bpm = 60;
        let mut h = Harness::with(project);
        h.press(pad(8, 1));
        h.advance(25);
        h.release(pad(8, 1));
        assert!(
            h.app.project().tracks[0].edited().steps[0].active,
            "260 ms holds"
        );
        h.press(pad(8, 1));
        h.advance(23);
        h.release(pad(8, 1));
        assert!(
            !h.app.project().tracks[0].edited().steps[0].active,
            "240 ms taps"
        );
    }

    #[test]
    fn a_changed_project_is_taken_once_and_unchanged_input_is_not_a_change() {
        let mut h = Harness::with(with_pattern_2(arpeggio_project()));
        assert_eq!(h.app.take_change(), None, "the loaded project");
        tap(&mut h, pad(8, 8));
        let changed = h.app.take_change().expect("step 8 entered");
        assert!(changed.tracks[0].edited().steps[7].active);
        assert_eq!(h.app.take_change(), None);
        h.tap_button(Button::Note);
        h.tap_button(Button::Note);
        h.session();
        h.advance(PPQN);
        assert_eq!(h.app.take_change(), None, "views and play are not saved");
    }

    #[test]
    fn a_queued_pattern_switching_in_at_the_bar_is_a_change() {
        let mut h = Harness::with(with_pattern_2(arpeggio_project()));
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        tap(&mut h, pad(8, 2));
        h.app.take_change();
        h.advance(BAR);
        let changed = h.app.take_change().expect("pattern 2 playing");
        assert_eq!(changed.tracks[0].pattern, 1);
        h.advance(BAR);
        assert_eq!(h.app.take_change(), None);
    }

    #[test]
    fn each_track_plays_on_its_own_output_and_transport_goes_to_all() {
        let mut project = arpeggio_project();
        project.tracks[0].port = 1;
        let mut h = Harness::with_outputs(project, 2);
        h.session();
        h.advance(25);
        h.session();
        assert!(h.outputs[0].notes().is_empty());
        assert_eq!(h.outputs[1].notes()[0], (1, note_on(1, note("C3"), 100)));
        for output in &h.outputs {
            let sent = output.sent();
            assert_eq!(sent[..2], [(1, vec![START]), (1, vec![CLOCK])]);
            assert!(sent.contains(&(25, vec![STOP])));
            let clocks = sent.iter().filter(|(_, m)| m == &[CLOCK]).count();
            assert_eq!(clocks, 7);
        }
    }

    #[test]
    fn the_destination_page_has_a_pad_per_output() {
        let mut h = Harness::with_outputs(arpeggio_project(), 3);
        open_settings(&mut h);
        h.tap_button(Button::Right);
        h.tap_button(Button::Right);
        assert_eq!(led(&h, 1, 3), dim(HUE));
        assert_eq!(led(&h, 1, 4), OFF);
        h.press(pad(1, 3));
        assert_eq!(h.app.project().tracks[0].port, 2);
        assert_eq!(led(&h, 1, 3), by_velocity(HUE, 127));
        h.press(pad(1, 4));
        assert_eq!(h.app.project().tracks[0].port, 2, "no 4th output");
    }

    #[test]
    fn a_track_on_a_port_past_the_last_output_moves_to_the_last() {
        let mut project = arpeggio_project();
        project.tracks[0].port = 5;
        let h = Harness::with_outputs(project, 2);
        assert_eq!(h.app.project().tracks[0].port, 1);
    }

    #[test]
    fn a_replugged_launchpad_is_redrawn_with_holds_released_and_playback_continues() {
        let mut h = arpeggio();
        h.session();
        h.advance(1);
        shift_down(&mut h);
        h.press(pad(1, 1));
        h.instrument.clear();
        h.replug_launchpad();

        let mut reference = arpeggio();
        reference.session();
        reference.advance(1);
        reference.sync();
        assert!(h.sim.is_programmer_mode());
        assert_eq!(Frame::capture(&h.sim), Frame::capture(&reference.sim));
        assert_eq!(h.instrument.notes(), vec![(1, note_off(1, note("C3")))]);

        h.advance(24);
        assert_eq!(ons(&h), vec![(25, note_on(1, note("E3"), 100))]);
        h.tap_button(track_button(1));
        assert_eq!(h.app.selected(), 1, "Shift was released");
    }

    #[test]
    fn a_replugged_output_forgets_its_notes_and_resends_cc_values() {
        let mut project = arpeggio_project();
        project.tracks[0].base[Cc::Density as usize] = Some(MAX_VALUE);
        let mut h = Harness::with(project);
        h.session();
        h.advance(10);
        h.replug_output(0);
        h.advance(15);
        let sent = h.instrument.sent_without_clock();
        assert_eq!(
            sent,
            [
                (0, cc(1, 3, 127)),
                (1, note_on(1, note("C3"), 100)),
                (10, cc(1, 3, 127)),
                (25, note_on(1, note("E3"), 100)),
            ],
            "no note-off for C3 after the replug"
        );
    }
}

#[cfg(test)]
mod guide_tests {
    use super::*;
    use crate::model::MAX_VALUE;
    use crate::testing::Harness;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    fn label(g: &Guide, control: Control) -> (&str, &str) {
        g.get(control)
            .map_or(("", ""), |l| (l.name.as_str(), l.value.as_str()))
    }

    fn at(g: &Guide, row: u8, col: u8) -> (&str, &str) {
        label(g, Control::Pad(pad(row, col)))
    }

    fn button(g: &Guide, b: Button) -> (&str, &str) {
        label(g, Control::Button(b))
    }

    fn has(g: &Guide, line: &str) -> bool {
        g.status.iter().any(|s| s.contains(line))
    }

    fn shift_down(h: &mut Harness) {
        h.sim.press_button(SHIFT).unwrap();
        h.sync();
    }

    fn shift_up(h: &mut Harness) {
        h.sim.release_button(SHIFT).unwrap();
        h.sync();
    }

    fn shift_tap(h: &mut Harness, b: Button) {
        shift_down(h);
        h.tap_button(b);
        shift_up(h);
    }

    #[test]
    fn edit_view_labels_steps_keys_and_arrows_and_states_the_track() {
        let h = Harness::new();
        let g = h.app.guide();
        assert_eq!(g.mode, "Edit");
        assert_eq!(at(&g, 8, 1), ("1", "C3"));
        assert_eq!(at(&g, 8, 8), ("8", ""));
        assert_eq!(at(&g, 7, 1), ("", ""), "past the track length");
        assert_eq!(at(&g, 1, 1), ("C3", "root"));
        assert_eq!(at(&g, 1, 2), ("D3", ""));
        assert_eq!(button(&g, Button::Up), ("Oct +1", "C4"));
        assert_eq!(button(&g, Button::Down), ("Oct -1", "C2"));
        assert_eq!(button(&g, Button::Left), ("", ""));
        assert_eq!(button(&g, Button::Session), ("Play", ""));
        assert_eq!(button(&g, Button::Note), ("Pattern", ""));
        assert_eq!(button(&g, Button::Custom), ("Params", "base"));
        assert_eq!(button(&g, SHIFT), ("Shift", ""));
        assert_eq!(button(&g, track_button(0)), ("T1", "sel"));
        assert_eq!(button(&g, track_button(1)), ("T2", ""));
        for line in [
            "Stopped",
            "Tempo 120 BPM  swing 50%",
            "Track 1  pattern 1",
            "8 steps of 1/16  ch 1  out 1",
            "C major",
            "Page 1/1: steps 1-8",
            "Octave +0: keys from C3",
            "Last entered: C3 v100 len 1",
        ] {
            assert!(has(&g, line), "{line}: {:?}", g.status);
        }
    }

    #[test]
    fn guide_leds_are_what_the_launchpad_shows() {
        let h = Harness::new();
        let g = h.app.guide();
        for control in Control::all().filter(|c| *c != Control::Logo) {
            assert_eq!(
                g.leds.get(&control).copied().unwrap_or(OFF),
                h.sim.led(control),
                "{control:?}"
            );
        }
    }

    #[test]
    fn page_arrows_name_the_page_and_its_steps() {
        let mut project = Project::demo();
        project.tracks[0].length = 40;
        let mut h = Harness::with(project);
        let g = h.app.guide();
        assert_eq!(button(&g, Button::Right), ("Pg 2", "33-40"));
        assert!(has(&g, "Page 1/2: steps 1-32"));
        h.tap_button(Button::Right);
        let g = h.app.guide();
        assert_eq!(button(&g, Button::Left), ("Pg 1", "1-32"));
        assert_eq!(button(&g, Button::Right), ("", ""));
        assert_eq!(at(&g, 8, 1), ("33", ""));
        assert!(has(&g, "Page 2/2: steps 33-40"));
    }

    #[test]
    fn holding_a_step_states_its_notes_and_marks_their_keys() {
        let mut h = Harness::new();
        h.press(pad(8, 2));
        let g = h.app.guide();
        assert!(has(&g, "Held steps 2"));
        assert!(has(&g, "notes: E3 v100 len 1"));
        assert_eq!(at(&g, 1, 3), ("E3", "v100"));
        assert_eq!(button(&g, Button::Custom), ("Params", "steps"));
    }

    #[test]
    fn shift_shows_what_buttons_do_with_it() {
        let mut h = Harness::new();
        shift_down(&mut h);
        let g = h.app.guide();
        assert_eq!(g.mode, "Edit + Shift");
        assert_eq!(button(&g, SHIFT), ("Shift", "held"));
        assert_eq!(button(&g, Button::Session), ("Global", ""));
        assert_eq!(button(&g, Button::Custom), ("Setting", ""));
        assert_eq!(button(&g, track_button(1)), ("T2", "mute"));
        h.tap_button(track_button(1));
        shift_up(&mut h);
        let g = h.app.guide();
        assert_eq!(button(&g, track_button(1)), ("T2", "muted"));
        shift_down(&mut h);
        assert_eq!(button(&h.app.guide(), track_button(1)), ("T2", "unmute"));
    }

    #[test]
    fn transport_shows_the_bar_and_beat() {
        let mut h = Harness::new();
        h.session();
        let g = h.app.guide();
        assert!(has(&g, "Starting"));
        assert_eq!(button(&g, Button::Session), ("Cancel", ""));
        h.advance(1 + PPQN * 5);
        let g = h.app.guide();
        assert!(has(&g, "Playing  bar 2.2"), "{:?}", g.status);
        assert_eq!(button(&g, Button::Session), ("Stop", ""));
    }

    #[test]
    fn pattern_view_labels_each_track_and_pattern_and_what_it_holds() {
        let mut h = Harness::new();
        h.session();
        h.advance(1);
        h.tap_button(Button::Note);
        h.press(pad(8, 3));
        h.release(pad(8, 3));
        let g = h.app.guide();
        assert_eq!(g.mode, "Patterns");
        assert_eq!(button(&g, Button::Note), ("Edit", ""));
        assert_eq!(at(&g, 8, 1), ("T1P1", "play"));
        assert_eq!(at(&g, 8, 3), ("T1P3", "queued"));
        assert_eq!(at(&g, 7, 2), ("T2P2", ""));
        assert!(has(&g, "T1: pattern 1 (queued 3)"));
        assert!(has(&g, "Track 1  pattern 1 (queued 3)"));
        shift_down(&mut h);
        h.press(pad(7, 1));
        let g = h.app.guide();
        assert_eq!(at(&g, 7, 1), ("T2P1", "source"));
        assert_eq!(at(&g, 6, 1), ("T3P1", "paste"));
    }

    #[test]
    fn settings_pages_label_every_choice_and_mark_the_current_one() {
        let mut h = Harness::with_outputs(Project::demo(), 2);
        shift_tap(&mut h, Button::Custom);
        let g = h.app.guide();
        assert_eq!(g.mode, "Settings: Length");
        assert_eq!(at(&g, 8, 8), ("8", "◆"));
        assert_eq!(at(&g, 7, 1), ("9", ""));
        assert_eq!(button(&g, Button::Left), ("", ""));
        assert_eq!(button(&g, Button::Right), ("StepLen", ""));
        assert!(has(&g, "Pages: [Length] StepLen Dest Scale Clear"));

        h.tap_button(Button::Right);
        let g = h.app.guide();
        assert_eq!(at(&g, 8, 4), ("1/16", "◆"));
        assert_eq!(at(&g, 8, 1), ("1/32T", ""));
        assert_eq!(at(&g, 7, 1), ("", ""));

        h.tap_button(Button::Right);
        let g = h.app.guide();
        assert_eq!(at(&g, 8, 1), ("Ch 1", "◆"));
        assert_eq!(at(&g, 7, 8), ("Ch 16", ""));
        assert_eq!(at(&g, 1, 1), ("Out 1", "◆"));
        assert_eq!(at(&g, 1, 2), ("Out 2", ""));
        assert_eq!(at(&g, 1, 3), ("", ""));

        h.tap_button(Button::Right);
        let g = h.app.guide();
        assert_eq!(at(&g, 8, 1), ("Major", "◆"));
        assert_eq!(at(&g, 7, 6), ("Chrom", ""));
        assert_eq!(at(&g, 1, 1), ("C", "◆"));
        assert_eq!(at(&g, 2, 2), ("C#", ""));

        h.tap_button(Button::Right);
        let g = h.app.guide();
        assert_eq!(g.mode, "Settings: Clear");
        assert_eq!(at(&g, 5, 5), ("Clear", "+Shift"));
        shift_down(&mut h);
        assert_eq!(at(&h.app.guide(), 5, 5), ("Clear", "track"));
    }

    #[test]
    fn param_page_labels_the_level_each_pad_sets_and_states_every_fader() {
        let mut h = Harness::new();
        h.tap_button(Button::Custom);
        let g = h.app.guide();
        assert_eq!(g.mode, "Params: track base");
        assert_eq!(at(&g, 2, 1), ("Vol", "14%"));
        assert_eq!(at(&g, 8, 1), ("Vol", "100%"));
        assert_eq!(at(&g, 1, 1), ("Vol", "0%"));
        assert_eq!(at(&g, 8, 2), ("Tune", "+12"));
        assert_eq!(at(&g, 4, 2), ("Tune", "-5"));
        assert_eq!(at(&g, 1, 2), ("", ""), "no clear for base tune");
        assert_eq!(at(&g, 5, 3), ("Pos", "57%"));
        assert_eq!(at(&g, 8, 7), ("Len", "16"));
        assert_eq!(at(&g, 2, 7), ("Len", "1/3"));
        assert_eq!(at(&g, 5, 8), ("Prob", "50%"));
        assert_eq!(button(&g, Button::Up), ("", ""));
        assert!(has(&g, "Volume      unset"), "{:?}", g.status);
        assert!(has(&g, "Position    unset"));
        assert!(has(&g, "Length      1 steps"));
        assert!(has(&g, "Probability 100%"));

        h.press(pad(5, 3));
        h.release(pad(5, 3));
        let g = h.app.guide();
        assert!(has(&g, "▲▼ Position    57%"), "{:?}", g.status);
        assert_eq!(button(&g, Button::Up), ("Pos", "+0.8%"));
        assert_eq!(button(&g, Button::Down), ("Pos", "-0.8%"));
        shift_down(&mut h);
        assert_eq!(button(&h.app.guide(), Button::Up), ("Pos", "+6.3%"));
    }

    #[test]
    fn param_page_on_held_steps_names_them_and_shows_locks_and_base_values() {
        let mut project = Project::demo();
        project.tracks[0].base[Cc::Grain as usize] = Some(MAX_VALUE);
        project.tracks[0].patterns[0].steps[1].locks[Cc::Position as usize] = Some(0);
        let mut h = Harness::with(project);
        h.press(pad(8, 2));
        h.press(pad(1, 3));
        h.tap_button(Button::Custom);
        let g = h.app.guide();
        assert_eq!(g.mode, "Params: step 2 note E3");
        assert_eq!(at(&g, 1, 3), ("Pos", "clear"));
        assert_eq!(at(&g, 1, 1), ("Vol", "clear"));
        assert!(has(&g, "Position    0% (locked)"), "{:?}", g.status);
        assert!(has(&g, "Grain       100% (base)"));
        assert!(has(&g, "Probability 100% (base)"));
    }

    #[test]
    fn global_page_labels_tap_swing_and_tempo_arrows() {
        let mut h = Harness::new();
        shift_tap(&mut h, Button::Session);
        let g = h.app.guide();
        assert_eq!(g.mode, "Global");
        assert_eq!(at(&g, 1, 1), ("Tap", "tempo"));
        assert_eq!(at(&g, 2, 1), ("Sw 50%", "◆"));
        assert_eq!(at(&g, 2, 8), ("Sw 75%", ""));
        assert_eq!(button(&g, Button::Up), ("+1 BPM", "121"));
        assert_eq!(button(&g, Button::Down), ("-1 BPM", "119"));
        assert!(has(&g, "Rows 4-8 show the tempo: 120"));
        shift_down(&mut h);
        let g = h.app.guide();
        assert_eq!(g.mode, "Global + Shift");
        assert_eq!(button(&g, Button::Up), ("+10 BPM", "130"));
        assert_eq!(button(&g, Button::Session), ("Edit", ""));
    }

    #[test]
    fn unmapped_faders_are_unlabelled_and_stated() {
        let mut h = Harness::new();
        let profile = Profile::parse("name = \"x\"\ndensity = { cc = 74 }").unwrap();
        h.app.set_profile(0, profile).unwrap();
        h.tap_button(Button::Custom);
        let g = h.app.guide();
        assert_eq!(at(&g, 8, 2), ("", ""));
        assert_eq!(at(&g, 8, 4), ("Dens", "100%"));
        assert!(has(&g, "Tune        not mapped"), "{:?}", g.status);
        assert!(has(&g, "Density     unset"));
    }
}
