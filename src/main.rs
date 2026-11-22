use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use launchpad_sequencer::app::Sequencer;
use launchpad_sequencer::midi_port::{MemoryPort, MidiPort};
use launchpad_sequencer::midir_port::{LAUNCHPAD_PORT, MidirPort};
use launchpad_sequencer::model::Project;
use launchpad_sequencer::profile::{PROFILES_DIR, Profile};
use launchpad_sequencer::runner::Runner;
use launchpad_sequencer::save::{self, Saver};
use launchpad_sequencer::simulator::Simulator;
use launchpad_sequencer::tui::{Launchpad, Tui, parse_args};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::execute;

const FRAME: Duration = Duration::from_millis(16);

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!(
                "{e}\nusage: launchpad-sequencer [--launchpad sim|real] [--profile <name>] \
                 [--project <file>]"
            );
            return ExitCode::FAILURE;
        }
    };
    let profile = match Profile::load(&args.profile, Path::new(PROFILES_DIR)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(path) = args.project.or_else(save::default_path) else {
        eprintln!("no HOME to save the project under; give --project <file>");
        return ExitCode::FAILURE;
    };
    let project = match save::load(&path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let saver = Saver::spawn(path);
    let started = match args.launchpad {
        Launchpad::Sim => {
            let (app_launchpad, device) = MemoryPort::pair();
            start(
                app_launchpad,
                Some(Simulator::new(device)),
                profile,
                project,
                &saver,
            )
        }
        Launchpad::Real => MidirPort::open(LAUNCHPAD_PORT)
            .map_err(|e| e.to_string())
            .and_then(|port| start(port, None, profile, project, &saver)),
    };
    match started {
        Ok((runner, tui)) => run(runner, saver, tui),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn start<L: MidiPort + Send + 'static>(
    launchpad: L,
    sim: Option<Simulator<MemoryPort>>,
    profile: Profile,
    project: Project,
    saver: &Saver,
) -> Result<(Runner, Tui), String> {
    let (app_instrument, instrument) = MemoryPort::pair();
    let mut app =
        Sequencer::start(launchpad, app_instrument, project).map_err(|e| e.to_string())?;
    app.set_profile(0, profile).map_err(|e| e.to_string())?;
    let changes = saver.sender();
    let runner = Runner::spawn(app, move |p| {
        let _ = changes.send(p);
    });
    Ok((runner, Tui::new(sim, instrument)))
}

fn run(runner: Runner, saver: Saver, mut tui: Tui) -> ExitCode {
    let mut terminal = ratatui::init();
    let result = execute!(std::io::stdout(), EnableMouseCapture).and_then(|_| {
        let start = Instant::now();
        loop {
            for e in runner.errors() {
                tui.app_error(e);
            }
            for e in saver.errors() {
                tui.save_error(e);
            }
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
    let shutdown_errors = runner.stop();
    let save_errors = saver.stop();
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    for e in shutdown_errors {
        eprintln!("app: {e}");
    }
    for e in save_errors {
        eprintln!("save: {e}");
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
