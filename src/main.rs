use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use launchpad_sequencer::app::Sequencer;
use launchpad_sequencer::config::{self, Config};
use launchpad_sequencer::midi_port::{MemoryPort, MidiPort};
use launchpad_sequencer::midir_port::{MidirDevices, MidirPort};
use launchpad_sequencer::model::Project;
use launchpad_sequencer::profile::{PROFILES_DIR, Profile};
use launchpad_sequencer::reconnect::{Monitored, PortEvent, Reconnecting, Watcher, WatcherThread};
use launchpad_sequencer::runner::Runner;
use launchpad_sequencer::save::{self, Saver};
use launchpad_sequencer::simulator::Simulator;
use launchpad_sequencer::tui::{Launchpad, Tui, parse_args};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::execute;

const FRAME: Duration = Duration::from_millis(16);

type Output = Monitored<Reconnecting<MidirPort>>;

fn main() -> ExitCode {
    match setup() {
        Ok(s) => run(s),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

struct Setup {
    runner: Runner,
    saver: Saver,
    tui: Tui,
    watcher: Option<WatcherThread>,
    port_events: Option<Receiver<PortEvent>>,
}

fn setup() -> Result<Setup, String> {
    let args = parse_args(std::env::args().skip(1)).map_err(|e| {
        format!(
            "{e}\nusage: launchpad-sequencer [--launchpad sim|real] [--config <file>] \
             [--project <file>]"
        )
    })?;
    let config = match args.config.or_else(config::default_path) {
        Some(path) => Config::load(&path)?,
        None => Config::default(),
    };
    let profiles = config
        .outputs
        .iter()
        .map(|o| Profile::load(&o.profile, Path::new(PROFILES_DIR)))
        .collect::<Result<Vec<_>, _>>()?;
    let path = args
        .project
        .or_else(save::default_path)
        .ok_or("no HOME to save the project under; give --project <file>")?;
    let project = save::load(&path)?;

    let real_launchpad = args.launchpad == Launchpad::Real;
    let needs_devices = real_launchpad || config.outputs.iter().any(|o| o.port.is_some());
    let mut watcher = if needs_devices {
        let devices = MidirDevices::new().map_err(|e| e.to_string())?;
        Some(Watcher::new(devices))
    } else {
        None
    };
    let launchpad = watcher
        .as_mut()
        .filter(|_| real_launchpad)
        .map(|(w, _)| w.watch("Launchpad", &config.launchpad, true));
    let mut monitors = Vec::new();
    let mut outputs: Vec<Output> = Vec::new();
    for (i, output) in config.outputs.iter().enumerate() {
        let (monitor, far) = MemoryPort::pair();
        monitors.push(far);
        let device = output.port.as_ref().map(|port| {
            let (w, _) = watcher.as_mut().expect("devices for a port");
            w.watch(&format!("output {} ({port})", i + 1), port, false)
        });
        outputs.push(Monitored::new(monitor, device));
    }
    let (watcher, port_events) = match watcher {
        Some((mut w, events)) => {
            w.scan();
            (Some(w.spawn()), Some(events))
        }
        None => (None, None),
    };

    let saver = Saver::spawn(path);
    let (runner, sim) = match launchpad {
        Some(port) => (start(port, outputs, profiles, project, &saver)?, None),
        None => {
            let (app_launchpad, device) = MemoryPort::pair();
            let runner = start(app_launchpad, outputs, profiles, project, &saver)?;
            (runner, Some(Simulator::new(device)))
        }
    };
    Ok(Setup {
        runner,
        saver,
        tui: Tui::new(sim, monitors),
        watcher,
        port_events,
    })
}

fn start<L: MidiPort + Send + 'static>(
    launchpad: L,
    outputs: Vec<Output>,
    profiles: Vec<Profile>,
    project: Project,
    saver: &Saver,
) -> Result<Runner, String> {
    let mut app = Sequencer::start(launchpad, outputs, project).map_err(|e| e.to_string())?;
    for (port, profile) in profiles.into_iter().enumerate() {
        app.set_profile(port, profile).map_err(|e| e.to_string())?;
    }
    let changes = saver.sender();
    Ok(Runner::spawn(app, move |p| {
        let _ = changes.send(p);
    }))
}

fn run(setup: Setup) -> ExitCode {
    let Setup {
        runner,
        saver,
        mut tui,
        watcher,
        port_events,
    } = setup;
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
            for e in port_events.iter().flat_map(|r| r.try_iter()) {
                tui.port_event(e);
            }
            tui.set_guide(runner.guide());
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
                    if key.code == KeyCode::Char('l') {
                        tui.toggle_log();
                    }
                }
                Event::Mouse(mouse) => tui.mouse(mouse),
                _ => {}
            }
        }
    });
    let shutdown_errors = runner.stop();
    if let Some(w) = watcher {
        w.stop();
    }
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
