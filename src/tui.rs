use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph, Wrap};

use crate::guide::{Guide, note_name};
use crate::launchpad::{Button, Control, LedColour};
use crate::midi_port::{MemoryPort, MidiError, MidiPort};
use crate::palette;
use crate::reconnect::PortEvent;
use crate::simulator::Simulator;

pub const CELL_WIDTH: u16 = 5;
pub const CELL_HEIGHT: u16 = 3;
const GRID_WIDTH: u16 = 9 * CELL_WIDTH + 1;
const GRID_HEIGHT: u16 = 9 * CELL_HEIGHT + 1;
/// Guide cells fit a 7-character label over its value.
pub const GUIDE_CELL_WIDTH: u16 = 8;
const GUIDE_GRID_WIDTH: u16 = 9 * GUIDE_CELL_WIDTH + 1;
const LOG_CAPACITY: usize = 1000;
const VELOCITY: u8 = 100;
/// Flashing and pulsing run at a fixed 120 BPM until the simulator follows MIDI clock.
const BEAT: Duration = Duration::from_millis(500);
const UNLIT: Color = Color::Rgb(40, 40, 40);
const OFF: LedColour = LedColour::Static(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launchpad {
    Sim,
    Real,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub launchpad: Launchpad,
    /// The config file; `None` for the default.
    pub config: Option<PathBuf>,
    /// Where the project is saved; `None` for the default.
    pub project: Option<PathBuf>,
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        launchpad: Launchpad::Sim,
        config: None,
        project: None,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--launchpad" => {
                parsed.launchpad = match args.next().as_deref() {
                    Some("sim") => Launchpad::Sim,
                    Some("real") => Launchpad::Real,
                    other => return Err(format!("--launchpad takes sim or real, got {other:?}")),
                }
            }
            "--config" => {
                parsed.config = Some(args.next().ok_or("--config takes a file path")?.into());
            }
            "--project" => {
                parsed.project = Some(args.next().ok_or("--project takes a file path")?.into());
            }
            _ => return Err(format!("unknown argument {arg:?}")),
        }
    }
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogLine {
    /// A message sent to output `output` (0 is output 1).
    Midi {
        output: usize,
        message: Vec<u8>,
    },
    Error(String),
    Port(PortEvent),
}

impl LogLine {
    pub fn text(&self) -> String {
        match self {
            LogLine::Midi { output, message } => {
                format!("{} {:<9} {}", output + 1, hex(message), describe(message))
                    .trim_end()
                    .to_string()
            }
            LogLine::Error(e) => format!("! {e}"),
            LogLine::Port(e) => format!("- {} {}", e.label, connection(e.connected)),
        }
    }
}

fn connection(connected: bool) -> &'static str {
    if connected { "connected" } else { "waiting" }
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
    if let [status @ 0xB0..=0xBF, data @ ..] = message
        && !data.is_empty()
        && data.len() % 2 == 0
    {
        return describe_ccs((status & 0x0F) + 1, data);
    }
    let &[status, a, b] = message else {
        return String::new();
    };
    let ch = (status & 0x0F) + 1;
    match status & 0xF0 {
        0x90 if b > 0 => format!("NoteOn ch{ch} {} v{b}", note_name(a)),
        0x80 | 0x90 => format!("NoteOff ch{ch} {}", note_name(a)),
        0xA0 => format!("PolyAT ch{ch} {} {b}", note_name(a)),
        0xE0 => format!("Bend ch{ch} {}", ((b as i32) << 7 | a as i32) - 8192),
        _ => String::new(),
    }
}

/// CCs in running status, reading each 99/98/6/38 run as one NRPN.
fn describe_ccs(ch: u8, mut data: &[u8]) -> String {
    let mut parts = Vec::new();
    loop {
        data = match data {
            [99, n1, 98, n2, 6, v1, 38, v2, rest @ ..] => {
                let n = u16::from(*n1) << 7 | u16::from(*n2);
                let v = u16::from(*v1) << 7 | u16::from(*v2);
                parts.push(format!("NRPN {n}={v}"));
                rest
            }
            [number, value, rest @ ..] => {
                parts.push(format!("{number} {value}"));
                rest
            }
            _ => break,
        };
    }
    format!("CC ch{ch} {}", parts.join(", "))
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
    sized_cell_rect(origin, control, CELL_WIDTH)
}

fn sized_cell_rect(origin: (u16, u16), control: Control, width: u16) -> Rect {
    let index = control.index() as u16;
    let (row, col) = (index / 10, index % 10);
    Rect::new(
        origin.0 + 1 + (col - 1) * width,
        origin.1 + 1 + (9 - row) * CELL_HEIGHT,
        width - 1,
        CELL_HEIGHT - 1,
    )
}

/// A cell lit as `colour`, with text that reads against it.
fn lit_cell(colour: LedColour, elapsed: Duration, text: Vec<Line>) -> Paragraph {
    let (r, g, b) = led_rgb(colour, elapsed);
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
    Paragraph::new(text)
        .style(Style::new().bg(bg).fg(fg))
        .centered()
}

fn fit(text: &str) -> String {
    text.chars().take(GUIDE_CELL_WIDTH as usize - 1).collect()
}

/// The simulator and the instrument log, or with a real Launchpad the guide or the log, without
/// a terminal. The app runs elsewhere.
pub struct Tui {
    sim: Option<Simulator<MemoryPort>>,
    outputs: Vec<MemoryPort>,
    log: VecDeque<LogLine>,
    /// Each port's latest event, in the order first reported.
    ports: Vec<PortEvent>,
    latched: HashSet<Control>,
    clicked: Option<Control>,
    grid_origin: (u16, u16),
    guide: Option<Guide>,
    /// With a real Launchpad, the log shows in place of the guide.
    show_log: bool,
}

impl Tui {
    /// `outputs` are the far ends of the app's monitored output ports.
    pub fn new(sim: Option<Simulator<MemoryPort>>, outputs: Vec<MemoryPort>) -> Self {
        Tui {
            sim,
            outputs,
            log: VecDeque::new(),
            ports: Vec::new(),
            latched: HashSet::new(),
            clicked: None,
            grid_origin: (0, 0),
            guide: None,
            show_log: false,
        }
    }

    pub fn set_guide(&mut self, guide: Option<Guide>) {
        self.guide = guide;
    }

    /// Switches between the guide and the log with a real Launchpad.
    pub fn toggle_log(&mut self) {
        self.show_log = !self.show_log;
    }

    /// Logs the event and shows the port's state.
    pub fn port_event(&mut self, event: PortEvent) {
        match self.ports.iter_mut().find(|p| p.label == event.label) {
            Some(port) => *port = event.clone(),
            None => self.ports.push(event.clone()),
        }
        self.push(LogLine::Port(event));
    }

    /// e.g. "Launchpad: connected  output 1: waiting"
    pub fn port_status(&self) -> String {
        self.ports
            .iter()
            .map(|p| format!("{}: {}", p.label, connection(p.connected)))
            .collect::<Vec<_>>()
            .join("  ")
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

    /// Applies the app's Launchpad output to the simulator, and logs instrument output.
    pub fn step(&mut self) {
        if let Some(Err(e)) = self.sim.as_mut().map(Simulator::poll) {
            self.push(LogLine::Error(e.to_string()));
        }
        for output in 0..self.outputs.len() {
            loop {
                match self.outputs[output].try_recv() {
                    Ok(Some(m)) if m == [0xF8] => {}
                    Ok(Some(message)) => self.push(LogLine::Midi { output, message }),
                    Ok(None) => break,
                    Err(e) => {
                        self.push(LogLine::Error(format!("output {}: {e}", output + 1)));
                        break;
                    }
                }
            }
        }
    }

    pub fn app_error(&mut self, e: MidiError) {
        self.push(LogLine::Error(format!("app: {e}")));
    }

    pub fn save_error(&mut self, e: String) {
        self.push(LogLine::Error(format!("save: {e}")));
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
            let [main, help] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(2)]).areas(frame.area());
            if self.show_log {
                self.render_log(frame, main);
                self.render_help(frame, help, "real Launchpad  l: guide  q: quit");
            } else {
                self.render_guide(frame, main, elapsed);
                self.render_help(frame, help, "real Launchpad  l: log  q: quit");
            }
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
            let mut text = vec![Line::from(label(control))];
            if sim.is_held(control) {
                text.push(Line::from(if self.latched.contains(&control) {
                    "◆"
                } else {
                    "●"
                }));
            }
            frame.render_widget(lit_cell(sim.led(control), elapsed, text), rect);
        }

        self.render_help(
            frame,
            help,
            "left click: press  right click: latch  q: quit",
        );
        self.render_log(frame, log);
    }

    /// The Launchpad as the app last lit it, each control labelled, beside the mode and state.
    fn render_guide(&self, frame: &mut Frame, area: Rect, elapsed: Duration) {
        let Some(guide) = &self.guide else {
            frame.render_widget(Paragraph::new("Waiting for the app"), area);
            return;
        };
        let [grid, side] =
            Layout::horizontal([Constraint::Length(GUIDE_GRID_WIDTH), Constraint::Fill(1)])
                .areas(area);
        let [grid, _] =
            Layout::vertical([Constraint::Length(GRID_HEIGHT), Constraint::Fill(1)]).areas(grid);
        frame.render_widget(Block::bordered().title(" Launchpad X "), grid);
        let origin = (grid.x, grid.y);
        for control in Control::all() {
            let rect = sized_cell_rect(origin, control, GUIDE_CELL_WIDTH).intersection(area);
            let text = match guide.get(control) {
                Some(l) => vec![Line::from(fit(&l.name)), Line::from(fit(&l.value))],
                None if matches!(control, Control::Pad(_)) => Vec::new(),
                None => vec![Line::from(label(control))],
            };
            let colour = guide.leds.get(&control).copied().unwrap_or(OFF);
            frame.render_widget(lit_cell(colour, elapsed, text), rect);
        }
        let status: Vec<Line> = guide
            .status
            .iter()
            .map(|s| Line::from(s.as_str()))
            .collect();
        frame.render_widget(
            Paragraph::new(status).block(Block::bordered().title(format!(" {} ", guide.mode))),
            side,
        );
    }

    fn render_help(&self, frame: &mut Frame, area: Rect, help: &str) {
        let lines = vec![Line::from(help.to_string()), Line::from(self.port_status())];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
    }

    fn render_log(&self, frame: &mut Frame, log: Rect) {
        let rows = log.height.saturating_sub(2) as usize;
        let skip = self.log.len().saturating_sub(rows);
        let lines: Vec<Line> = self
            .log
            .iter()
            .skip(skip)
            .map(|l| match l {
                LogLine::Midi { .. } => Line::from(l.text()),
                LogLine::Error(_) => Line::styled(l.text(), Style::new().fg(Color::Red)),
                LogLine::Port(_) => Line::styled(l.text(), Style::new().fg(Color::Yellow)),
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
    use crate::app::{App, Sequencer};
    use crate::launchpad::{Output, Pad};
    use crate::model::Project;
    use crate::profile::Profile;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyModifiers;

    fn pad(row: u8, col: u8) -> Pad {
        Pad::new(row, col).unwrap()
    }

    /// The app is polled by hand here; `Runner` does it in the real program.
    struct Rig {
        tui: Tui,
        app: Sequencer<MemoryPort, MemoryPort>,
    }

    impl Rig {
        fn new(with_sim: bool) -> (Rig, Option<Simulator<MemoryPort>>) {
            let (app_launchpad, device) = MemoryPort::pair();
            let (app_instrument, instrument) = MemoryPort::pair();
            let app = Sequencer::start(
                app_launchpad,
                vec![app_instrument],
                vec![Profile::gr1()],
                Project::demo(),
            )
            .unwrap();
            let (sim, device) = if with_sim {
                (Some(Simulator::new(device)), None)
            } else {
                (None, Some(Simulator::new(device)))
            };
            let mut rig = Rig {
                tui: Tui::new(sim, vec![instrument]),
                app,
            };
            rig.step();
            (rig, device)
        }

        fn step(&mut self) {
            self.app.poll().unwrap();
            self.tui.step();
        }

        fn mouse(&mut self, event: MouseEvent) {
            self.tui.mouse(event);
            self.step();
        }

        fn sim(&self) -> &Simulator<MemoryPort> {
            self.tui.simulator().unwrap()
        }
    }

    fn demo() -> Rig {
        Rig::new(true).0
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

    fn texts(tui: &Tui) -> Vec<String> {
        tui.log().map(LogLine::text).collect()
    }

    #[test]
    fn launchpad_flag_defaults_to_the_simulator() {
        let args = |a: &[&str]| parse_args(a.iter().map(|s| s.to_string()));
        let launchpad = |a: &[&str]| args(a).map(|a| a.launchpad);
        assert_eq!(launchpad(&[]), Ok(Launchpad::Sim));
        assert_eq!(launchpad(&["--launchpad", "sim"]), Ok(Launchpad::Sim));
        assert_eq!(launchpad(&["--launchpad", "real"]), Ok(Launchpad::Real));
        assert!(args(&["--launchpad"]).is_err());
        assert!(args(&["--launchpad", "usb"]).is_err());
        assert!(args(&["--verbose"]).is_err());
        assert!(
            args(&["--profile", "gr1"]).is_err(),
            "profiles are in the config"
        );
        assert_eq!(
            args(&["--config", "lp.toml", "--launchpad", "real"]),
            Ok(Args {
                launchpad: Launchpad::Real,
                config: Some(PathBuf::from("lp.toml")),
                project: None,
            })
        );
        assert!(args(&["--config"]).is_err());
        assert_eq!(
            args(&["--project", "song.toml"]).unwrap().project,
            Some(PathBuf::from("song.toml"))
        );
        assert!(args(&["--project"]).is_err());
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
        let mut rig = demo();
        let p = Control::Pad(pad(2, 3));
        rig.mouse(left_down(p));
        assert!(rig.sim().is_held(p));
        assert_eq!(rig.sim().led(p), crate::edit_view::PRESSED_KEY);
        rig.mouse(left_up(p));
        assert!(!rig.sim().is_held(p));
        assert_eq!(rig.sim().led(p), crate::edit_view::SCALE_KEY);
        assert_eq!(
            texts(&rig.tui),
            vec![
                "1 90 45 64  NoteOn ch1 A3 v100",
                "1 80 45 00  NoteOff ch1 A3"
            ]
        );
    }

    #[test]
    fn release_lands_on_the_clicked_control_after_dragging_away() {
        let mut rig = demo();
        let p = Control::Pad(pad(1, 1));
        rig.mouse(left_down(p));
        rig.mouse(left_up(Control::Pad(pad(5, 5))));
        assert!(!rig.sim().is_held(p));
    }

    #[test]
    fn right_click_latches_so_several_controls_can_be_held() {
        let mut rig = demo();
        let shift = Control::Button(Button::CaptureMidi);
        let a = Control::Pad(pad(8, 1));
        let b = Control::Pad(pad(8, 2));
        rig.mouse(right(shift));
        rig.mouse(right(a));
        rig.mouse(left_down(b));
        for c in [shift, a, b] {
            assert!(rig.sim().is_held(c), "{c:?}");
        }
        assert!(rig.tui.is_latched(a) && !rig.tui.is_latched(b));
        rig.mouse(left_up(b));
        rig.mouse(right(a));
        assert!(!rig.sim().is_held(a));
        assert!(rig.sim().is_held(shift));
    }

    #[test]
    fn left_click_on_a_latched_control_does_nothing() {
        let mut rig = demo();
        let a = Control::Pad(pad(1, 1));
        rig.mouse(right(a));
        rig.mouse(left_down(a));
        rig.mouse(left_up(a));
        assert!(rig.sim().is_held(a));
    }

    #[test]
    fn logo_and_border_ignore_clicks() {
        let mut rig = demo();
        rig.mouse(left_down(Control::Logo));
        rig.mouse(right(Control::Logo));
        rig.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(Control::all().all(|c| !rig.sim().is_held(c)));
        assert!(texts(&rig.tui).is_empty());
    }

    #[test]
    fn app_errors_are_logged() {
        let mut rig = demo();
        rig.tui.app_error(MidiError::Disconnected);
        rig.tui.save_error("project.toml: denied".to_string());
        assert_eq!(
            texts(&rig.tui),
            vec![
                "! app: MIDI port disconnected",
                "! save: project.toml: denied"
            ]
        );
    }

    /// A Tui over ports already holding `script`: (to Launchpad?, message).
    struct Scripted {
        tui: Tui,
        _app_ports: (MemoryPort, MemoryPort),
    }

    fn scripted(script: Vec<(bool, Vec<u8>)>) -> Scripted {
        let (mut launchpad, device) = MemoryPort::pair();
        let (mut app_instrument, instrument) = MemoryPort::pair();
        for (to_launchpad, m) in script {
            let port = if to_launchpad {
                &mut launchpad
            } else {
                &mut app_instrument
            };
            port.send(&m).unwrap();
        }
        let mut tui = Tui::new(Some(Simulator::new(device)), vec![instrument]);
        tui.step();
        Scripted {
            tui,
            _app_ports: (launchpad, app_instrument),
        }
    }

    #[test]
    fn log_hides_clock_and_shows_simulator_errors() {
        let s = scripted(vec![
            (false, vec![0xF8]),
            (false, vec![0xFA]),
            (false, vec![0xB3, 7, 100]),
            (false, vec![0xF8]),
            (true, vec![0x90, 11, 5]),
        ]);
        assert_eq!(
            texts(&s.tui),
            vec![
                "! Launchpad not in programmer mode for [90, 0B, 05]".to_string(),
                "1 FA".to_string(),
                "1 B3 07 64  CC ch4 7 100".to_string(),
            ]
        );
    }

    #[test]
    fn log_keeps_the_latest_lines() {
        let script = (0..LOG_CAPACITY + 5)
            .map(|i| (false, vec![0xB0, 1, (i % 128) as u8]))
            .collect();
        let s = scripted(script);
        assert_eq!(s.tui.log().count(), LOG_CAPACITY);
        assert_eq!(
            s.tui.log().last(),
            Some(&LogLine::Midi {
                output: 0,
                message: vec![0xB0, 1, ((LOG_CAPACITY + 4) % 128) as u8],
            })
        );
    }

    #[test]
    fn messages_are_described() {
        assert_eq!(describe(&[0x90, 60, 100]), "NoteOn ch1 C3 v100");
        assert_eq!(describe(&[0x9F, 61, 0]), "NoteOff ch16 C#3");
        assert_eq!(describe(&[0x81, 0, 0]), "NoteOff ch2 C-2");
        assert_eq!(describe(&[0xB0, 74, 3]), "CC ch1 74 3");
        assert_eq!(
            describe(&[0xB1, 99, 0, 98, 2, 6, 0x7E, 38, 0x35, 3, 127]),
            "CC ch2 NRPN 2=16181, 3 127"
        );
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

    fn draw(tui: &mut Tui) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(100, 32)).unwrap();
        terminal.draw(|f| tui.render(f, Duration::ZERO)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn render_paints_leds_markers_and_log() {
        let mut s = scripted(vec![
            (true, Output::EnterProgrammerMode.encode()),
            (true, vec![0x90, 11, 5]),
            (false, vec![0x90, 60, 100]),
        ]);
        let shift = Control::Button(Button::CaptureMidi);
        draw(&mut s.tui);
        s.tui.mouse(right(shift));
        let buffer = draw(&mut s.tui);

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

    fn real() -> (Rig, Simulator<MemoryPort>) {
        let (rig, device) = Rig::new(false);
        (rig, device.unwrap())
    }

    #[test]
    fn real_launchpad_logs_notes_without_a_simulator() {
        let (mut rig, mut device) = real();
        assert!(rig.tui.simulator().is_none());
        device.poll().unwrap();
        assert!(device.is_programmer_mode());

        let p = pad(1, 1);
        device.press(p, 90).unwrap();
        rig.step();
        device.release(p).unwrap();
        rig.step();
        assert_eq!(
            texts(&rig.tui),
            vec![
                "1 90 3C 5A  NoteOn ch1 C3 v90",
                "1 80 3C 00  NoteOff ch1 C3"
            ]
        );
    }

    fn draw_sized(tui: &mut Tui, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| tui.render(f, Duration::ZERO)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn real_launchpad_shows_the_guide_by_default() {
        let (mut rig, mut device) = real();
        device.poll().unwrap();
        let screen_now = |rig: &mut Rig| screen(&draw_sized(&mut rig.tui, 130, 32));
        assert!(screen_now(&mut rig).contains("Waiting for the app"));

        let guide = rig.app.guide();
        rig.tui.set_guide(Some(guide.clone()));
        let buffer = draw_sized(&mut rig.tui, 130, 32);
        let cell = |control: Control| -> (String, String) {
            let r = sized_cell_rect((0, 0), control, GUIDE_CELL_WIDTH);
            let row = |y: u16| -> String {
                (r.x..r.right())
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim()
                    .to_string()
            };
            (row(r.y), row(r.y + 1))
        };
        assert_eq!(cell(Control::Pad(pad(8, 1))), ("1".into(), "C3".into()));
        assert_eq!(cell(Control::Pad(pad(1, 1))), ("C3".into(), "root".into()));
        assert_eq!(
            cell(Control::Button(Button::Up)),
            ("Oct +1".into(), "C4".into())
        );
        assert_eq!(
            cell(Control::Button(Button::Left)),
            ("◄".into(), String::new()),
            "unlabelled buttons keep their symbol"
        );
        let step = sized_cell_rect((0, 0), Control::Pad(pad(8, 1)), GUIDE_CELL_WIDTH);
        let (r, g, b) = led_rgb(guide.leds[&Control::Pad(pad(8, 1))], Duration::ZERO);
        assert_eq!(buffer[(step.x, step.y)].bg, Color::Rgb(r, g, b));

        let screen = screen(&buffer);
        assert!(screen.contains(" Edit "), "{screen}");
        assert!(screen.contains("Track 1  pattern 1"));
        assert!(screen.contains("real Launchpad  l: log  q: quit"));
        assert!(!screen.contains("Instrument MIDI"));

        rig.tui.toggle_log();
        assert!(screen_now(&mut rig).contains("Instrument MIDI"));
        rig.tui.toggle_log();
        assert!(!screen_now(&mut rig).contains("Instrument MIDI"));
    }

    #[test]
    fn long_labels_are_cut_to_fit_a_cell() {
        assert_eq!(fit("Settings"), "Setting");
        assert_eq!(fit("C#3"), "C#3");
    }

    #[test]
    fn real_launchpad_shows_the_log_on_l_and_ignores_clicks() {
        let (mut rig, mut device) = real();
        device.poll().unwrap();
        rig.mouse(left_down(Control::Pad(pad(1, 1))));
        device.press(pad(2, 1), 100).unwrap();
        rig.step();
        assert_eq!(texts(&rig.tui), vec!["1 90 41 64  NoteOn ch1 F3 v100"]);

        rig.tui.toggle_log();
        let screen = screen(&draw(&mut rig.tui));
        assert!(screen.contains("Instrument MIDI"));
        assert!(screen.contains("NoteOn ch1 F3 v100"));
        assert!(screen.contains("real Launchpad  l: guide  q: quit"));
        assert!(!screen.contains("Launchpad X ("));
        assert!(!screen.contains("Cap"));
    }

    #[test]
    fn each_output_is_logged_with_its_number() {
        let (mut first, first_far) = MemoryPort::pair();
        let (mut second, second_far) = MemoryPort::pair();
        let (_launchpad, device) = MemoryPort::pair();
        let mut tui = Tui::new(Some(Simulator::new(device)), vec![first_far, second_far]);
        first.send(&[0x90, 60, 100]).unwrap();
        second.send(&[0xF8]).unwrap();
        second.send(&[0x91, 62, 90]).unwrap();
        tui.step();
        assert_eq!(
            texts(&tui),
            vec![
                "1 90 3C 64  NoteOn ch1 C3 v100",
                "2 91 3E 5A  NoteOn ch2 D3 v90"
            ]
        );
    }

    #[test]
    fn port_events_are_logged_and_the_latest_state_of_each_port_shown() {
        let mut rig = demo();
        let event = |label: &str, connected| PortEvent {
            label: label.to_string(),
            connected,
        };
        rig.tui.port_event(event("output 1 (UM-ONE)", false));
        rig.tui.port_event(event("output 2 (Minilogue)", true));
        rig.tui.port_event(event("output 1 (UM-ONE)", true));
        assert_eq!(
            texts(&rig.tui),
            vec![
                "- output 1 (UM-ONE) waiting",
                "- output 2 (Minilogue) connected",
                "- output 1 (UM-ONE) connected",
            ]
        );
        let status = "output 1 (UM-ONE): connected  output 2 (Minilogue): connected";
        assert_eq!(rig.tui.port_status(), status);
        let screen = screen(&draw(&mut rig.tui));
        assert!(screen.contains("output 1 (UM-ONE): connected"), "{screen}");
    }
}
