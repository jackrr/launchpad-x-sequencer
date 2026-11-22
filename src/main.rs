use std::process::ExitCode;
use std::time::{Duration, Instant};

use launchpad_sequencer::app::{App, DemoApp};
use launchpad_sequencer::midir_port::{LAUNCHPAD_PORT, MidirPort};
use launchpad_sequencer::tui::{Launchpad, Tui, parse_args};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::execute;

const FRAME: Duration = Duration::from_millis(16);

fn main() -> ExitCode {
    let launchpad = match parse_args(std::env::args().skip(1)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}\nusage: launchpad-sequencer [--launchpad sim|real]");
            return ExitCode::FAILURE;
        }
    };
    match launchpad {
        Launchpad::Sim => run(Tui::new(DemoApp::start)),
        Launchpad::Real => run(MidirPort::open(LAUNCHPAD_PORT)
            .map_err(|e| e.to_string())
            .and_then(|port| Tui::with_launchpad(port, DemoApp::start))),
    }
}

fn run<A: App>(tui: Result<Tui<A>, String>) -> ExitCode {
    let mut tui = match tui {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let mut terminal = ratatui::init();
    let result = execute!(std::io::stdout(), EnableMouseCapture).and_then(|_| {
        let start = Instant::now();
        loop {
            tui.step();
            terminal.draw(|f| tui.render(f, start.elapsed()))?;
            if !event::poll(FRAME)? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let ctrl_c = key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL);
                    if key.code == KeyCode::Char('q') || ctrl_c {
                        return Ok(());
                    }
                }
                Event::Mouse(mouse) => tui.mouse(mouse),
                _ => {}
            }
        }
    });
    tui.shutdown();
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
