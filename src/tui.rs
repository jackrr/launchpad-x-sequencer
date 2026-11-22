use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};

use crate::app::App;
use crate::launchpad::{Button, Control, LedColour};
use crate::midi_port::{MemoryPort, MidiPort};
use crate::palette;
use crate::simulator::Simulator;

pub const CELL_WIDTH: u16 = 5;
pub const CELL_HEIGHT: u16 = 3;
const GRID_WIDTH: u16 = 9 * CELL_WIDTH + 1;
const GRID_HEIGHT: u16 = 9 * CELL_HEIGHT + 1;
const LOG_CAPACITY: usize = 1000;
const VELOCITY: u8 = 100;
/// Flashing and pulsing run at a fixed 120 BPM until the simulator follows MIDI clock.
const BEAT: Duration = Duration::from_millis(500);
const UNLIT: Color = Color::Rgb(40, 40, 40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launchpad {
    Sim,
    Real,
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Launchpad, String> {
    let mut launchpad = Launchpad::Sim;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--launchpad" => {
                launchpad = match args.next().as_deref() {
                    Some("sim") => Launchpad::Sim,
                    Some("real") => Launchpad::Real,
                    other => return Err(format!("--launchpad takes sim or real, got {other:?}")),
                }
            }
            _ => return Err(format!("unknown argument {arg:?}")),
        }
    }
    Ok(launchpad)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogLine {
    Midi(Vec<u8>),
    Error(String),
}

impl LogLine {
    pub fn text(&self) -> String {
        match self {
            LogLine::Midi(m) => format!("{:<9} {}", hex(m), describe(m))
                .trim_end()
                .to_string(),
            LogLine::Error(e) => format!("! {e}"),
        }
    }
}

fn hex(message: &[u8]) -> String {
    message
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A short reading of a channel message, empty for anything else.
pub fn describe(message: &[u8]) -> String {
    let &[status, a, b] = message else {
        return String::new();
    };
    let ch = (status & 0x0F) + 1;
    match status & 0xF0 {
        0x90 if b > 0 => format!("NoteOn ch{ch} {} v{b}", note_name(a)),
        0x80 | 0x90 => format!("NoteOff ch{ch} {}", note_name(a)),
        0xA0 => format!("PolyAT ch{ch} {} {b}", note_name(a)),
        0xB0 => format!("CC ch{ch} {a} {b}"),
        0xE0 => format!("Bend ch{ch} {}", ((b as i32) << 7 | a as i32) - 8192),
        _ => String::new(),
    }
}

/// C3 = 60.
pub fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[note as usize % 12], note as i32 / 12 - 2)
}

/// The colour an LED shows `elapsed` after start.
pub fn led_rgb(colour: LedColour, elapsed: Duration) -> (u8, u8, u8) {
    let beats = elapsed.as_secs_f64() / BEAT.as_secs_f64();
    match colour {
        LedColour::Static(c) => palette::rgb(c),
        LedColour::Flashing { a, b } => palette::rgb(if beats.fract() < 0.5 { b } else { a }),
        LedColour::Pulsing(c) => {
            let level = (beats / 2.0).fract();
            let (r, g, b) = palette::rgb(c);
            let dim = |v: u8| (v as f64 * level) as u8;
            (dim(r), dim(g), dim(b))
        }
        LedColour::Rgb(r, g, b) => {
            let up = |v: u8| ((v.min(127) as u16 * 255) / 127) as u8;
            (up(r), up(g), up(b))
        }
    }
}

fn label(control: Control) -> &'static str {
    match control {
        Control::Button(Button::Up) => "▲",
        Control::Button(Button::Down) => "▼",
        Control::Button(Button::Left) => "◄",
        Control::Button(Button::Right) => "►",
        Control::Button(Button::Session) => "Ses",
        Control::Button(Button::Note) => "Note",
        Control::Button(Button::Custom) => "Cus",
        Control::Button(Button::CaptureMidi) => "Cap",
        Control::Button(Button::Scene(_)) => "▶",
        Control::Logo => "LP",
        Control::Pad(_) => "",
    }
}

/// The control drawn at terminal cell (`x`, `y`) in a grid whose top-left corner is `origin`.
pub fn control_at(origin: (u16, u16), x: u16, y: u16) -> Option<Control> {
    let dx = x.checked_sub(origin.0 + 1)?;
    let dy = y.checked_sub(origin.1 + 1)?;
    let col = dx / CELL_WIDTH + 1;
    let row_from_top = dy / CELL_HEIGHT;
    if col > 9 || row_from_top > 8 {
        return None;
    }
    Control::from_index((9 - row_from_top as u8) * 10 + col as u8)
}

fn cell_rect(origin: (u16, u16), control: Control) -> Rect {
    let index = control.index() as u16;
    let (row, col) = (index / 10, index % 10);
    Rect::new(
        origin.0 + 1 + (col - 1) * CELL_WIDTH,
        origin.1 + 1 + (9 - row) * CELL_HEIGHT,
        CELL_WIDTH - 1,
        CELL_HEIGHT - 1,
    )
}

/// An app, the simulator it drives (none with a real Launchpad), and its instrument output, without a terminal.
pub struct Tui<A: App> {
    sim: Option<Simulator<MemoryPort>>,
    app: A,
    instrument: MemoryPort,
    log: VecDeque<LogLine>,
    latched: HashSet<Control>,
    clicked: Option<Control>,
    grid_origin: (u16, u16),
}

impl<A: App> Tui<A> {
    /// `start` gets the app's Launchpad port and instrument port.
    pub fn new<E: std::fmt::Display>(
        start: impl FnOnce(MemoryPort, MemoryPort) -> Result<A, E>,
    ) -> Result<Self, String> {
        let (app_launchpad, device) = MemoryPort::pair();
        Self::build(Some(Simulator::new(device)), app_launchpad, start)
    }

    /// Like `new`, but the app drives `launchpad` and there is no simulator.
    pub fn with_launchpad<L, E: std::fmt::Display>(
        launchpad: L,
        start: impl FnOnce(L, MemoryPort) -> Result<A, E>,
    ) -> Result<Self, String> {
        Self::build(None, launchpad, start)
    }

    fn build<L, E: std::fmt::Display>(
        sim: Option<Simulator<MemoryPort>>,
        launchpad: L,
        start: impl FnOnce(L, MemoryPort) -> Result<A, E>,
    ) -> Result<Self, String> {
        let (app_instrument, instrument) = MemoryPort::pair();
        let app = start(launchpad, app_instrument).map_err(|e| e.to_string())?;
        let mut tui = Tui {
            sim,
            app,
            instrument,
            log: VecDeque::new(),
            latched: HashSet::new(),
            clicked: None,
            grid_origin: (0, 0),
        };
        tui.step();
        Ok(tui)
    }

    pub fn simulator(&self) -> Option<&Simulator<MemoryPort>> {
        self.sim.as_ref()
    }

    pub fn log(&self) -> impl Iterator<Item = &LogLine> {
        self.log.iter()
    }

    pub fn is_latched(&self, control: Control) -> bool {
        self.latched.contains(&control)
    }

    /// Passes messages between the simulator and the app, and logs instrument output.
    pub fn step(&mut self) {
        if let Err(e) = self.app.poll() {
            self.push(LogLine::Error(format!("app: {e}")));
        }
        if let Some(Err(e)) = self.sim.as_mut().map(Simulator::poll) {
            self.push(LogLine::Error(e.to_string()));
        }
        loop {
            match self.instrument.try_recv() {
                Ok(Some(m)) if m == [0xF8] => {}
                Ok(Some(m)) => self.push(LogLine::Midi(m)),
                Ok(None) => break,
                Err(e) => {
                    self.push(LogLine::Error(format!("instrument: {e}")));
                    break;
                }
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Err(e) = self.app.shutdown() {
            self.push(LogLine::Error(format!("app: {e}")));
        }
        self.step();
    }

    fn push(&mut self, line: LogLine) {
        if self.log.len() == LOG_CAPACITY {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    /// Left button presses while down; right click latches or unlatches.
    pub fn mouse(&mut self, event: MouseEvent) {
        if self.sim.is_none() {
            return;
        }
        let target =
            control_at(self.grid_origin, event.column, event.row).filter(|c| *c != Control::Logo);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.release_click();
                if let Some(c) = target.filter(|c| !self.latched.contains(c)) {
                    self.press(c);
                    self.clicked = Some(c);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => self.release_click(),
            MouseEventKind::Down(MouseButton::Right) => {
                if let Some(c) = target.filter(|c| self.clicked != Some(*c)) {
                    if self.latched.remove(&c) {
                        self.release(c);
                    } else {
                        self.latched.insert(c);
                        self.press(c);
                    }
                }
            }
            _ => {}
        }
        self.step();
    }

    fn release_click(&mut self) {
        if let Some(c) = self.clicked.take() {
            self.release(c);
        }
    }

    fn press(&mut self, control: Control) {
        let Some(sim) = self.sim.as_mut() else {
            return;
        };
        let result = match control {
            Control::Pad(pad) => sim.press(pad, VELOCITY),
            Control::Button(button) => sim.press_button(button),
            Control::Logo => Ok(()),
        };
        if let Err(e) = result {
            self.push(LogLine::Error(e.to_string()));
        }
    }

    fn release(&mut self, control: Control) {
        let Some(sim) = self.sim.as_mut() else {
            return;
        };
        let result = match control {
            Control::Pad(pad) => sim.release(pad),
            Control::Button(button) => sim.release_button(button),
            Control::Logo => Ok(()),
        };
        if let Err(e) = result {
            self.push(LogLine::Error(e.to_string()));
        }
    }

    pub fn render(&mut self, frame: &mut Frame, elapsed: Duration) {
        let Some(sim) = self.sim.as_ref() else {
            let [log, help] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
            self.render_log(frame, log);
            frame.render_widget(Paragraph::new("real Launchpad  q: quit"), help);
            return;
        };
        let [grid, log] = Layout::horizontal([Constraint::Length(GRID_WIDTH), Constraint::Fill(1)])
            .areas(frame.area());
        let [grid, help] =
            Layout::vertical([Constraint::Length(GRID_HEIGHT), Constraint::Fill(1)]).areas(grid);
        self.grid_origin = (grid.x, grid.y);
        let mode = if sim.is_programmer_mode() {
            "programmer"
        } else {
            "live"
        };
        frame.render_widget(
            Block::bordered().title(format!(" Launchpad X ({mode}) ")),
            grid,
        );

        for control in Control::all() {
            let rect = cell_rect(self.grid_origin, control).intersection(frame.area());
            let (r, g, b) = led_rgb(sim.led(control), elapsed);
            let bg = if (r, g, b) == (0, 0, 0) {
                UNLIT
            } else {
                Color::Rgb(r, g, b)
            };
            let fg = if (r as u16 + g as u16 + b as u16) > 380 {
                Color::Black
            } else {
                Color::White
            };
            let mut text = vec![Line::from(label(control))];
            if sim.is_held(control) {
                text.push(Line::from(if self.latched.contains(&control) {
                    "◆"
                } else {
                    "●"
                }));
            }
            frame.render_widget(
                Paragraph::new(text)
                    .style(Style::new().bg(bg).fg(fg))
                    .centered(),
                rect,
            );
        }

        frame.render_widget(
            Paragraph::new("left click: press  right click: latch  q: quit"),
            help,
        );
        self.render_log(frame, log);
    }

    fn render_log(&self, frame: &mut Frame, log: Rect) {
        let rows = log.height.saturating_sub(2) as usize;
        let skip = self.log.len().saturating_sub(rows);
        let lines: Vec<Line> = self
            .log
            .iter()
            .skip(skip)
            .map(|l| match l {
                LogLine::Midi(_) => Line::from(l.text()),
                LogLine::Error(_) => Line::styled(l.text(), Style::new().fg(Color::Red)),
            })
            .collect();
        frame.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(" Instrument MIDI ")),
            log,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::DemoApp;
    use crate::launchpad::{Output, Pad};
    use crate::midi_port::MidiError;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyModifiers;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    type Demo = DemoApp<MemoryPort, MemoryPort>;

    fn demo() -> Tui<Demo> {
        Tui::new(DemoApp::start).unwrap()
    }

    fn click(kind: MouseEventKind, control: Control) -> MouseEvent {
        let rect = cell_rect((0, 0), control);
        MouseEvent {
            kind,
            column: rect.x + 1,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn left_down(c: Control) -> MouseEvent {
        click(MouseEventKind::Down(MouseButton::Left), c)
    }

    fn left_up(c: Control) -> MouseEvent {
        click(MouseEventKind::Up(MouseButton::Left), c)
    }

    fn right(c: Control) -> MouseEvent {
        click(MouseEventKind::Down(MouseButton::Right), c)
    }

    fn texts<A: App>(tui: &Tui<A>) -> Vec<String> {
        tui.log().map(LogLine::text).collect()
    }

    #[test]
    fn launchpad_flag_defaults_to_the_simulator() {
        let args = |a: &[&str]| parse_args(a.iter().map(|s| s.to_string()));
        assert_eq!(args(&[]), Ok(Launchpad::Sim));
        assert_eq!(args(&["--launchpad", "sim"]), Ok(Launchpad::Sim));
        assert_eq!(args(&["--launchpad", "real"]), Ok(Launchpad::Real));
        assert!(args(&["--launchpad"]).is_err());
        assert!(args(&["--launchpad", "usb"]).is_err());
        assert!(args(&["--verbose"]).is_err());
    }

    #[test]
    fn terminal_cells_map_to_controls() {
        let o = (2, 1);
        assert_eq!(control_at(o, 2, 1), None, "border");
        assert_eq!(control_at(o, 3, 2), Some(Control::Button(Button::Up)));
        assert_eq!(control_at(o, 3 + 8 * CELL_WIDTH, 2), Some(Control::Logo));
        assert_eq!(
            control_at(o, 3, 2 + 8 * CELL_HEIGHT + 1),
            Some(Control::Pad(pad(1, 1)))
        );
        assert_eq!(
            control_at(o, 3 + 8 * CELL_WIDTH, 2 + 8 * CELL_HEIGHT),
            Some(Control::Button(Button::Scene(1)))
        );
        assert_eq!(control_at(o, 3 + 9 * CELL_WIDTH, 2), None);
        assert_eq!(control_at(o, 3, 2 + 9 * CELL_HEIGHT), None);
        for control in Control::all() {
            let r = cell_rect(o, control);
            assert_eq!(control_at(o, r.x, r.y), Some(control));
            assert_eq!(control_at(o, r.right() - 1, r.bottom() - 1), Some(control));
        }
    }

    #[test]
    fn left_click_presses_until_the_button_is_released() {
        let mut tui = demo();
        let p = Control::Pad(pad(2, 3));
        tui.mouse(left_down(p));
        assert!(tui.simulator().unwrap().is_held(p));
        assert_eq!(tui.simulator().unwrap().led(p), LedColour::Static(21));
        tui.mouse(left_up(p));
        assert!(!tui.simulator().unwrap().is_held(p));
        assert_eq!(tui.simulator().unwrap().led(p), LedColour::Static(0));
        assert_eq!(
            texts(&tui),
            vec!["90 2E 64  NoteOn ch1 A#1 v100", "80 2E 00  NoteOff ch1 A#1"]
        );
    }

    #[test]
    fn release_lands_on_the_clicked_control_after_dragging_away() {
        let mut tui = demo();
        let p = Control::Pad(pad(1, 1));
        tui.mouse(left_down(p));
        tui.mouse(left_up(Control::Pad(pad(5, 5))));
        assert!(!tui.simulator().unwrap().is_held(p));
    }

    #[test]
    fn right_click_latches_so_several_controls_can_be_held() {
        let mut tui = demo();
        let shift = Control::Button(Button::CaptureMidi);
        let a = Control::Pad(pad(8, 1));
        let b = Control::Pad(pad(8, 2));
        tui.mouse(right(shift));
        tui.mouse(right(a));
        tui.mouse(left_down(b));
        for c in [shift, a, b] {
            assert!(tui.simulator().unwrap().is_held(c), "{c:?}");
        }
        assert!(tui.is_latched(a) && !tui.is_latched(b));
        tui.mouse(left_up(b));
        tui.mouse(right(a));
        assert!(!tui.simulator().unwrap().is_held(a));
        assert!(tui.simulator().unwrap().is_held(shift));
    }

    #[test]
    fn left_click_on_a_latched_control_does_nothing() {
        let mut tui = demo();
        let a = Control::Pad(pad(1, 1));
        tui.mouse(right(a));
        tui.mouse(left_down(a));
        tui.mouse(left_up(a));
        assert!(tui.simulator().unwrap().is_held(a));
    }

    #[test]
    fn logo_and_border_ignore_clicks() {
        let mut tui = demo();
        tui.mouse(left_down(Control::Logo));
        tui.mouse(right(Control::Logo));
        tui.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(Control::all().all(|c| !tui.simulator().unwrap().is_held(c)));
        assert!(texts(&tui).is_empty());
    }

    #[test]
    fn shutdown_returns_to_live_mode() {
        let mut tui = demo();
        assert!(tui.simulator().unwrap().is_programmer_mode());
        tui.shutdown();
        assert!(!tui.simulator().unwrap().is_programmer_mode());
    }

    struct Scripted {
        launchpad: MemoryPort,
        instrument: MemoryPort,
        script: Vec<(bool, Vec<u8>)>,
    }

    impl App for Scripted {
        fn poll(&mut self) -> Result<(), MidiError> {
            for (to_launchpad, m) in self.script.drain(..) {
                if to_launchpad {
                    self.launchpad.send(&m)?;
                } else {
                    self.instrument.send(&m)?;
                }
            }
            Ok(())
        }

        fn shutdown(&mut self) -> Result<(), MidiError> {
            Ok(())
        }
    }

    fn scripted(script: Vec<(bool, Vec<u8>)>) -> Tui<Scripted> {
        Tui::new(|launchpad, instrument| {
            Ok::<_, String>(Scripted {
                launchpad,
                instrument,
                script,
            })
        })
        .unwrap()
    }

    #[test]
    fn log_hides_clock_and_shows_simulator_errors() {
        let tui = scripted(vec![
            (false, vec![0xF8]),
            (false, vec![0xFA]),
            (false, vec![0xB3, 7, 100]),
            (false, vec![0xF8]),
            (true, vec![0x90, 11, 5]),
        ]);
        assert_eq!(
            texts(&tui),
            vec![
                "! Launchpad not in programmer mode for [90, 0B, 05]".to_string(),
                "FA".to_string(),
                "B3 07 64  CC ch4 7 100".to_string(),
            ]
        );
    }

    #[test]
    fn log_keeps_the_latest_lines() {
        let script = (0..LOG_CAPACITY + 5)
            .map(|i| (false, vec![0xB0, 1, (i % 128) as u8]))
            .collect();
        let tui = scripted(script);
        assert_eq!(tui.log().count(), LOG_CAPACITY);
        assert_eq!(
            tui.log().last(),
            Some(&LogLine::Midi(vec![
                0xB0,
                1,
                ((LOG_CAPACITY + 4) % 128) as u8
            ]))
        );
    }

    #[test]
    fn messages_are_described() {
        assert_eq!(describe(&[0x90, 60, 100]), "NoteOn ch1 C3 v100");
        assert_eq!(describe(&[0x9F, 61, 0]), "NoteOff ch16 C#3");
        assert_eq!(describe(&[0x81, 0, 0]), "NoteOff ch2 C-2");
        assert_eq!(describe(&[0xB0, 74, 3]), "CC ch1 74 3");
        assert_eq!(describe(&[0xE0, 0, 0x40]), "Bend ch1 0");
        assert_eq!(describe(&[0xFC]), "");
        assert_eq!(note_name(127), "G8");
    }

    #[test]
    fn led_colours_render_as_rgb() {
        let t0 = Duration::ZERO;
        assert_eq!(led_rgb(LedColour::Static(5), t0), palette::rgb(5));
        assert_eq!(led_rgb(LedColour::Rgb(127, 0, 64), t0), (255, 0, 128));
        let flash = LedColour::Flashing { a: 5, b: 21 };
        assert_eq!(led_rgb(flash, t0), palette::rgb(21));
        assert_eq!(led_rgb(flash, BEAT * 3 / 4), palette::rgb(5));
        assert_eq!(led_rgb(flash, BEAT), palette::rgb(21));
        let pulse = LedColour::Pulsing(3);
        assert_eq!(led_rgb(pulse, t0), (0, 0, 0));
        assert_eq!(led_rgb(pulse, BEAT), (127, 127, 127));
        assert!(led_rgb(pulse, BEAT * 2 - Duration::from_millis(1)).0 > 250);
    }

    fn draw<A: App>(tui: &mut Tui<A>) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(100, 32)).unwrap();
        terminal.draw(|f| tui.render(f, Duration::ZERO)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn render_paints_leds_markers_and_log() {
        let mut tui = scripted(vec![
            (true, Output::EnterProgrammerMode.encode()),
            (true, vec![0x90, 11, 5]),
            (false, vec![0x90, 60, 100]),
        ]);
        let shift = Control::Button(Button::CaptureMidi);
        draw(&mut tui);
        tui.mouse(right(shift));
        let buffer = draw(&mut tui);

        let red = cell_rect((0, 0), Control::Pad(pad(1, 1)));
        let (r, g, b) = palette::rgb(5);
        assert_eq!(buffer[(red.x, red.y)].bg, Color::Rgb(r, g, b));
        let off = cell_rect((0, 0), Control::Pad(pad(1, 2)));
        assert_eq!(buffer[(off.x, off.y)].bg, UNLIT);

        let cap = cell_rect((0, 0), shift);
        let row = |y: u16| -> String {
            (cap.x..cap.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        };
        assert_eq!(row(cap.y).trim(), "Cap");
        assert_eq!(row(cap.y + 1).trim(), "◆");

        let screen = screen(&buffer);
        assert!(screen.contains("NoteOn ch1 C3 v100"));
        assert!(screen.contains("Launchpad X (programmer)"));
    }

    fn screen(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn real() -> (Tui<Demo>, Simulator<MemoryPort>) {
        let (app_launchpad, device) = MemoryPort::pair();
        let tui = Tui::with_launchpad(app_launchpad, DemoApp::start).unwrap();
        (tui, Simulator::new(device))
    }

    #[test]
    fn real_launchpad_lights_pressed_pads_and_logs_notes() {
        let (mut tui, mut device) = real();
        assert!(tui.simulator().is_none());
        device.poll().unwrap();
        assert!(device.is_programmer_mode());

        let p = pad(1, 1);
        device.press(p, 90).unwrap();
        tui.step();
        device.poll().unwrap();
        assert_eq!(device.led(Control::Pad(p)), LedColour::Static(21));
        device.release(p).unwrap();
        tui.step();
        device.poll().unwrap();
        assert_eq!(device.led(Control::Pad(p)), LedColour::Static(0));
        assert_eq!(
            texts(&tui),
            vec!["90 24 64  NoteOn ch1 C1 v100", "80 24 00  NoteOff ch1 C1"]
        );

        tui.shutdown();
        device.poll().unwrap();
        assert!(!device.is_programmer_mode());
    }

    #[test]
    fn real_launchpad_shows_only_the_log_and_ignores_clicks() {
        let (mut tui, mut device) = real();
        device.poll().unwrap();
        tui.mouse(left_down(Control::Pad(pad(1, 1))));
        device.press(pad(2, 1), 100).unwrap();
        tui.step();
        assert_eq!(texts(&tui), vec!["90 2C 64  NoteOn ch1 G#1 v100"]);

        let screen = screen(&draw(&mut tui));
        assert!(screen.contains("Instrument MIDI"));
        assert!(screen.contains("NoteOn ch1 G#1 v100"));
        assert!(screen.contains("real Launchpad  q: quit"));
        assert!(!screen.contains("Launchpad X ("));
        assert!(!screen.contains("Cap"));
    }
}
