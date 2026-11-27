use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::{App, Sequencer};
use crate::clock::{PPQN, Tick, Ticked};
use crate::launchpad::{Button, Control, LedColour, Pad};
use crate::midi_port::{MemoryPort, MidiError, MidiPort};
use crate::model::Project;
use crate::profile::Profile;
use crate::simulator::Simulator;

const REALTIME: [u8; 4] = [0xF8, 0xFA, 0xFB, 0xFC];

/// A clock the test advances by hand. Starts at tick 0.
#[derive(Default)]
pub struct FakeClock {
    now: Arc<AtomicU64>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now(&self) -> Tick {
        self.now.load(Ordering::SeqCst)
    }

    /// Delivers ticks `now + 1 ..= now + ticks` to `target`.
    pub fn advance(&mut self, ticks: Tick, target: &mut impl Ticked) {
        for _ in 0..ticks {
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            target.tick(now);
        }
    }

    pub fn advance_beats(&mut self, beats: Tick, target: &mut impl Ticked) {
        self.advance(beats * PPQN, target);
    }

    /// An output stamping each message with this clock's current tick.
    pub fn recording_port(&self) -> RecordingPort {
        RecordingPort {
            now: Arc::clone(&self.now),
            sent: Arc::default(),
        }
    }
}

/// A message and the tick it was sent at.
pub type Sent = (Tick, Vec<u8>);

/// Records every message sent with its tick. Clones share the recording.
#[derive(Clone)]
pub struct RecordingPort {
    now: Arc<AtomicU64>,
    sent: Arc<Mutex<Vec<Sent>>>,
}

impl RecordingPort {
    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// Everything but MIDI clock, start, continue and stop.
    pub fn sent_without_clock(&self) -> Vec<Sent> {
        self.filtered(|m| !matches!(m, [b] if REALTIME.contains(b)))
    }

    pub fn notes(&self) -> Vec<Sent> {
        self.filtered(|m| matches!(m.first(), Some(s) if s & 0xE0 == 0x80))
    }

    pub fn clear(&self) {
        self.sent.lock().unwrap().clear();
    }

    fn filtered(&self, keep: impl Fn(&[u8]) -> bool) -> Vec<Sent> {
        let sent = self.sent.lock().unwrap();
        sent.iter().filter(|(_, m)| keep(m)).cloned().collect()
    }
}

impl MidiPort for RecordingPort {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        let now = self.now.load(Ordering::SeqCst);
        self.sent.lock().unwrap().push((now, message.to_vec()));
        Ok(())
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        Ok(None)
    }
}

/// Channel 1–16.
pub fn note_on(channel: u8, note: u8, velocity: u8) -> Vec<u8> {
    vec![0x90 | channel_bits(channel), note, velocity]
}

/// Channel 1–16.
pub fn note_off(channel: u8, note: u8) -> Vec<u8> {
    vec![0x80 | channel_bits(channel), note, 0]
}

fn channel_bits(channel: u8) -> u8 {
    assert!((1..=16).contains(&channel), "channel {channel}");
    channel - 1
}

/// Note number from a name such as "C3", "F#-1" or "Bb4", with C3 = 60.
pub fn note(name: &str) -> u8 {
    let mut chars = name.chars();
    let class: i32 = match chars.next() {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => panic!("note {name:?}"),
    };
    let rest = chars.as_str();
    let (accidental, octave) = match rest.strip_prefix('#') {
        Some(o) => (1, o),
        None => match rest.strip_prefix('b') {
            Some(o) => (-1, o),
            None => (0, rest),
        },
    };
    let octave: i32 = octave.parse().unwrap_or_else(|_| panic!("note {name:?}"));
    let number = (octave + 2) * 12 + class + accidental;
    u8::try_from(number)
        .ok()
        .filter(|n| *n <= 127)
        .unwrap_or_else(|| panic!("note {name:?} out of range"))
}

/// A port the test can swap for a new one, as if its device was unplugged and plugged back in.
pub struct Pluggable<P> {
    shared: Arc<Mutex<(P, bool)>>,
}

impl<P> Pluggable<P> {
    /// The port, and the handle that replugs it.
    pub fn new(port: P) -> (Pluggable<P>, Plug<P>) {
        let shared = Arc::new(Mutex::new((port, false)));
        let plug = Plug {
            shared: Arc::clone(&shared),
        };
        (Pluggable { shared }, plug)
    }
}

impl<P: MidiPort> MidiPort for Pluggable<P> {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        self.shared.lock().unwrap().0.send(message)
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        self.shared.lock().unwrap().0.try_recv()
    }

    fn take_reconnected(&mut self) -> bool {
        std::mem::take(&mut self.shared.lock().unwrap().1)
    }
}

pub struct Plug<P> {
    shared: Arc<Mutex<(P, bool)>>,
}

impl<P> Plug<P> {
    pub fn replug(&self, port: P) {
        *self.shared.lock().unwrap() = (port, true);
    }
}

/// A `Sequencer` wired to a `Simulator`, a `FakeClock` and `RecordingPort` outputs.
pub struct Harness {
    pub sim: Simulator<MemoryPort>,
    pub app: Sequencer<Pluggable<MemoryPort>, Pluggable<RecordingPort>>,
    pub clock: FakeClock,
    /// Output 1.
    pub instrument: RecordingPort,
    pub outputs: Vec<RecordingPort>,
    pub launchpad_plug: Plug<MemoryPort>,
    pub output_plugs: Vec<Plug<RecordingPort>>,
}

impl Harness {
    /// Starts with `Project::demo()`.
    pub fn new() -> Harness {
        Harness::with(Project::demo())
    }

    pub fn with(project: Project) -> Harness {
        Harness::with_outputs(project, 1)
    }

    pub fn with_outputs(project: Project, outputs: usize) -> Harness {
        let (app_launchpad, device) = MemoryPort::pair();
        let (app_launchpad, launchpad_plug) = Pluggable::new(app_launchpad);
        let clock = FakeClock::new();
        let recorders: Vec<RecordingPort> = (0..outputs).map(|_| clock.recording_port()).collect();
        let (app_outputs, output_plugs) =
            recorders.iter().map(|r| Pluggable::new(r.clone())).unzip();
        let mut app = Sequencer::start(
            app_launchpad,
            app_outputs,
            vec![Profile::gr1(); outputs],
            project,
        )
        .unwrap();
        app.seed(1);
        let mut harness = Harness {
            sim: Simulator::new(device),
            app,
            clock,
            instrument: recorders[0].clone(),
            outputs: recorders,
            launchpad_plug,
            output_plugs,
        };
        harness.sync();
        harness
    }

    /// The app handles waiting input, then the simulator takes the app's output.
    pub fn sync(&mut self) {
        self.app.poll().unwrap();
        self.sim.poll().unwrap();
    }

    pub fn advance(&mut self, ticks: Tick) {
        let app = &mut self.app;
        self.clock.advance(ticks, &mut |t| app.tick(t).unwrap());
    }

    pub fn advance_beats(&mut self, beats: Tick) {
        self.advance(beats * PPQN);
    }

    pub fn press(&mut self, pad: Pad) {
        self.sim.press(pad, 127).unwrap();
        self.sync();
    }

    pub fn release(&mut self, pad: Pad) {
        self.sim.release(pad).unwrap();
        self.sync();
    }

    pub fn tap_button(&mut self, button: Button) {
        self.sim.press_button(button).unwrap();
        self.sim.release_button(button).unwrap();
        self.sync();
    }

    /// Taps Session: play or stop.
    pub fn session(&mut self) {
        self.tap_button(Button::Session);
    }

    /// Plugs in a fresh Launchpad in place of the old one, then syncs.
    pub fn replug_launchpad(&mut self) {
        let (app_launchpad, device) = MemoryPort::pair();
        self.launchpad_plug.replug(app_launchpad);
        self.sim = Simulator::new(device);
        self.sync();
    }

    /// Unplugs output `port` and plugs it back in, then syncs.
    pub fn replug_output(&mut self, port: usize) {
        self.output_plugs[port].replug(self.outputs[port].clone());
        self.sync();
    }
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

/// A snapshot of the simulator's LEDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// `[row - 1][col - 1]`; row 9 is the top row, col 9 the right column.
    leds: [[LedColour; 9]; 9],
}

impl Frame {
    pub fn capture<P: MidiPort>(sim: &Simulator<P>) -> Frame {
        let mut leds = [[LedColour::Static(0); 9]; 9];
        for control in Control::all() {
            let index = control.index() as usize;
            leds[index / 10 - 1][index % 10 - 1] = sim.led(control);
        }
        Frame { leds }
    }

    pub fn led(&self, control: Control) -> LedColour {
        let index = control.index() as usize;
        self.leds[index / 10 - 1][index % 10 - 1]
    }

    /// One line per row, top row first, nine characters each.
    pub fn render(&self, symbol: impl Fn(LedColour) -> char) -> String {
        self.leds
            .iter()
            .rev()
            .map(|row| row.iter().map(|c| symbol(*c)).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Bottom row first, left to right.
    pub fn pads_where(&self, matches: impl Fn(LedColour) -> bool) -> Vec<Pad> {
        (1..=8)
            .flat_map(|row| (1..=8).map(move |col| Pad::new(row, col).unwrap()))
            .filter(|pad| matches(self.led(Control::Pad(*pad))))
            .collect()
    }

    /// Columns 1–8 with at least one matching pad.
    pub fn columns_where(&self, matches: impl Fn(LedColour) -> bool) -> Vec<u8> {
        let pads = self.pads_where(matches);
        (1..=8)
            .filter(|col| pads.iter().any(|p| p.col() == *col))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launchpad::Output;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    #[test]
    fn clock_starts_at_zero_and_delivers_each_tick_in_order() {
        let mut clock = FakeClock::new();
        assert_eq!(clock.now(), 0);
        let mut seen = Vec::new();
        clock.advance(3, &mut |t| seen.push(t));
        clock.advance(2, &mut |t| seen.push(t));
        assert_eq!(seen, vec![1, 2, 3, 4, 5]);
        assert_eq!(clock.now(), 5);
    }

    #[test]
    fn a_beat_is_96_ticks() {
        let mut clock = FakeClock::new();
        let mut count = 0;
        clock.advance_beats(2, &mut |_| count += 1);
        assert_eq!(count, 192);
        assert_eq!(clock.now(), 192);
    }

    #[test]
    fn recording_port_stamps_messages_with_the_current_tick() {
        let mut clock = FakeClock::new();
        let mut port = clock.recording_port();
        let log = port.clone();
        port.send(&[0xFA]).unwrap();
        clock.advance(48, &mut |t| {
            if t % 24 == 0 {
                port.send(&note_on(1, note("C3"), 100)).unwrap();
            }
        });
        assert_eq!(
            log.sent(),
            vec![
                (0, vec![0xFA]),
                (24, vec![0x90, 60, 100]),
                (48, vec![0x90, 60, 100]),
            ]
        );
    }

    #[test]
    fn recording_port_receives_nothing() {
        let mut port = FakeClock::new().recording_port();
        assert_eq!(port.try_recv(), Ok(None));
    }

    #[test]
    fn recordings_can_be_filtered_and_cleared() {
        let mut port = FakeClock::new().recording_port();
        for message in [
            vec![0xFA],
            vec![0xF8],
            note_on(2, 60, 90),
            vec![0xB0, 7, 100],
            note_off(2, 60),
            vec![0xFC],
        ] {
            port.send(&message).unwrap();
        }
        assert_eq!(
            port.sent_without_clock(),
            vec![
                (0, vec![0x91, 60, 90]),
                (0, vec![0xB0, 7, 100]),
                (0, vec![0x81, 60, 0]),
            ]
        );
        assert_eq!(
            port.notes(),
            vec![(0, vec![0x91, 60, 90]), (0, vec![0x81, 60, 0])]
        );
        port.clear();
        assert!(port.sent().is_empty());
    }

    #[test]
    fn note_messages_use_channels_1_to_16() {
        assert_eq!(note_on(1, 60, 100), vec![0x90, 60, 100]);
        assert_eq!(note_on(16, 60, 100), vec![0x9F, 60, 100]);
        assert_eq!(note_off(10, 36), vec![0x89, 36, 0]);
    }

    #[test]
    #[should_panic(expected = "channel 0")]
    fn channel_0_is_rejected() {
        note_on(0, 60, 100);
    }

    #[test]
    fn note_names_put_c3_at_60() {
        assert_eq!(note("C3"), 60);
        assert_eq!(note("C#3"), 61);
        assert_eq!(note("Db3"), 61);
        assert_eq!(note("A3"), 69);
        assert_eq!(note("C-2"), 0);
        assert_eq!(note("G8"), 127);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn notes_above_127_are_rejected() {
        note("G#8");
    }

    #[test]
    #[should_panic(expected = "note \"H3\"")]
    fn unknown_note_names_are_rejected() {
        note("H3");
    }

    fn lit_simulator(lights: &[(Control, u8)]) -> Simulator<MemoryPort> {
        let (mut app, device) = MemoryPort::pair();
        let mut sim = Simulator::new(device);
        app.send(&Output::EnterProgrammerMode.encode()).unwrap();
        for (control, colour) in lights {
            let light = crate::launchpad::PaletteLight::Static(*colour);
            app.send(
                &Output::Light {
                    control: *control,
                    light,
                }
                .encode(),
            )
            .unwrap();
        }
        sim.poll().unwrap();
        sim
    }

    #[test]
    fn frame_renders_top_row_first() {
        let sim = lit_simulator(&[
            (Control::Pad(pad(1, 1)), 5),
            (Control::Pad(pad(8, 8)), 21),
            (Control::Button(Button::Up), 3),
            (Control::Button(Button::Scene(1)), 3),
            (Control::Logo, 3),
        ]);
        let frame = Frame::capture(&sim);
        let symbol = |c| match c {
            LedColour::Static(0) => '.',
            LedColour::Static(5) => 'R',
            LedColour::Static(21) => 'G',
            _ => '#',
        };
        assert_eq!(
            frame.render(symbol),
            "\
#.......#
.......G.
.........
.........
.........
.........
.........
.........
R.......#"
        );
    }

    #[test]
    fn frame_finds_pads_and_columns_by_colour() {
        let sim = lit_simulator(&[
            (Control::Pad(pad(5, 3)), 21),
            (Control::Pad(pad(8, 3)), 21),
            (Control::Pad(pad(2, 6)), 21),
            (Control::Pad(pad(4, 1)), 5),
            (Control::Button(Button::Scene(5)), 21),
        ]);
        let frame = Frame::capture(&sim);
        let green = |c| c == LedColour::Static(21);
        assert_eq!(
            frame.pads_where(green),
            vec![pad(2, 6), pad(5, 3), pad(8, 3)]
        );
        assert_eq!(frame.columns_where(green), vec![3, 6]);
        assert_eq!(frame.led(Control::Pad(pad(4, 1))), LedColour::Static(5));
    }

    #[test]
    fn frames_compare_equal_when_leds_match() {
        let a = Frame::capture(&lit_simulator(&[(Control::Pad(pad(1, 1)), 5)]));
        let b = Frame::capture(&lit_simulator(&[(Control::Pad(pad(1, 1)), 5)]));
        let c = Frame::capture(&lit_simulator(&[]));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
