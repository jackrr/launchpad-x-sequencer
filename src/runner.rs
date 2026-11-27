use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::app::App;
use crate::clock::{RealClock, sleep_until};
use crate::guide::Guide;
use crate::midi_port::MidiError;
use crate::model::Project;

/// How often Launchpad input is handled between ticks.
const POLL: Duration = Duration::from_millis(1);
/// How often the guide is refreshed for the TUI.
const GUIDE_EVERY: Duration = Duration::from_millis(16);

/// Runs an app on its own thread, driven by a `RealClock`.
pub struct Runner {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    errors: Receiver<MidiError>,
    guide: Arc<Mutex<Option<Guide>>>,
}

impl Runner {
    /// Ticks follow the app's tempo, changes included. Each project change goes to `on_change`.
    pub fn spawn<A: App + Send + 'static>(
        mut app: A,
        mut on_change: impl FnMut(Project) + Send + 'static,
    ) -> Runner {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, errors) = mpsc::channel();
        let guide = Arc::new(Mutex::new(None));
        let thread = {
            let stop = Arc::clone(&stop);
            let guide = Arc::clone(&guide);
            std::thread::spawn(move || {
                let mut report = Reporter::new(tx);
                let mut clock = RealClock::new(app.bpm());
                let mut guided: Option<Instant> = None;
                while !stop.load(Ordering::Relaxed) {
                    report.result(app.poll());
                    if guided.is_none_or(|t| t.elapsed() >= GUIDE_EVERY) {
                        *guide.lock().unwrap() = app.guide();
                        guided = Some(Instant::now());
                    }
                    if let Some(project) = app.take_change() {
                        on_change(project);
                    }
                    if app.bpm() != clock.bpm() {
                        clock.set_bpm(app.bpm());
                    }
                    clock.deliver_due(Instant::now(), &mut |t| report.result(app.tick(t)));
                    let deadline = clock.next_deadline();
                    if deadline <= Instant::now() + POLL {
                        sleep_until(deadline);
                    } else {
                        std::thread::sleep(POLL);
                    }
                }
                report.result(app.shutdown());
            })
        };
        Runner {
            stop,
            thread,
            errors,
            guide,
        }
    }

    /// The app's latest guide, refreshed every `GUIDE_EVERY`.
    pub fn guide(&self) -> Option<Guide> {
        self.guide.lock().unwrap().clone()
    }

    /// Errors since the last call, repeats collapsed.
    pub fn errors(&self) -> Vec<MidiError> {
        self.errors.try_iter().collect()
    }

    /// Shuts the app down and returns any errors not yet collected.
    pub fn stop(self) -> Vec<MidiError> {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
        self.errors.try_iter().collect()
    }
}

/// Forwards errors, dropping one identical to the last so a dead port doesn't flood.
struct Reporter {
    tx: Sender<MidiError>,
    last: Option<MidiError>,
}

impl Reporter {
    fn new(tx: Sender<MidiError>) -> Self {
        Reporter { tx, last: None }
    }

    fn result(&mut self, result: Result<(), MidiError>) {
        match result {
            Ok(()) => {}
            Err(e) if self.last.as_ref() == Some(&e) => {}
            Err(e) => {
                let _ = self.tx.send(e.clone());
                self.last = Some(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Tick;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Calls {
        polls: usize,
        ticks: Vec<Tick>,
        shutdown: bool,
        changes: Vec<u16>,
    }

    struct Probe {
        calls: Arc<Mutex<Calls>>,
        fail: bool,
        /// (from tick, bpm)
        tempo_change: Option<(Tick, f64)>,
    }

    impl App for Probe {
        fn poll(&mut self) -> Result<(), MidiError> {
            self.calls.lock().unwrap().polls += 1;
            Ok(())
        }

        fn tick(&mut self, now: Tick) -> Result<(), MidiError> {
            self.calls.lock().unwrap().ticks.push(now);
            if self.fail {
                Err(MidiError::Disconnected)
            } else {
                Ok(())
            }
        }

        fn bpm(&self) -> f64 {
            let now = self.calls.lock().unwrap().ticks.len() as Tick;
            match self.tempo_change {
                Some((from, bpm)) if now >= from => bpm,
                _ => 150.0,
            }
        }

        fn shutdown(&mut self) -> Result<(), MidiError> {
            self.calls.lock().unwrap().shutdown = true;
            Ok(())
        }

        fn guide(&self) -> Option<Guide> {
            let ticks = self.calls.lock().unwrap().ticks.len();
            Some(Guide {
                mode: ticks.to_string(),
                ..Guide::default()
            })
        }

        /// A change at the 3rd tick, with BPM 3.
        fn take_change(&mut self) -> Option<Project> {
            let mut calls = self.calls.lock().unwrap();
            (calls.ticks.len() >= 3 && calls.changes.is_empty()).then(|| {
                calls.changes.push(0);
                Project {
                    bpm: 3,
                    ..Project::default()
                }
            })
        }
    }

    fn run(
        fail: bool,
        tempo_change: Option<(Tick, f64)>,
        for_: Duration,
    ) -> (Calls, Vec<MidiError>) {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let on_change = {
            let calls = Arc::clone(&calls);
            move |p: Project| calls.lock().unwrap().changes.push(p.bpm)
        };
        let runner = Runner::spawn(
            Probe {
                calls: Arc::clone(&calls),
                fail,
                tempo_change,
            },
            on_change,
        );
        std::thread::sleep(for_);
        let mut errors = runner.errors();
        errors.extend(runner.stop());
        let calls = std::mem::take(&mut *calls.lock().unwrap());
        (calls, errors)
    }

    #[test]
    fn ticks_arrive_in_order_with_polls_between_and_shutdown_on_stop() {
        let (calls, errors) = run(false, None, Duration::from_millis(100));
        let n = calls.ticks.len() as Tick;
        assert!((15..=30).contains(&n), "{n} ticks of ~4.2 ms in 100 ms");
        assert_eq!(calls.ticks, (1..=n).collect::<Vec<_>>());
        assert!(calls.polls > calls.ticks.len());
        assert!(calls.shutdown);
        assert!(errors.is_empty());
        assert_eq!(calls.changes, vec![0, 3], "taken once, then passed on");
    }

    #[test]
    fn ticks_follow_a_tempo_change() {
        let (calls, _) = run(false, Some((5, 15.0)), Duration::from_millis(100));
        let n = calls.ticks.len();
        assert!((5..=8).contains(&n), "{n}: 5 of ~4.2 ms, then ~42 ms each");
    }

    #[test]
    fn the_guide_is_refreshed_as_the_app_runs() {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let probe = Probe {
            calls: Arc::clone(&calls),
            fail: false,
            tempo_change: None,
        };
        let runner = Runner::spawn(probe, |_| {});
        std::thread::sleep(Duration::from_millis(10));
        let early: usize = runner.guide().unwrap().mode.parse().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let late: usize = runner.guide().unwrap().mode.parse().unwrap();
        runner.stop();
        assert!(late > early, "{early} then {late} ticks");
    }

    #[test]
    fn repeated_errors_are_reported_once() {
        let (calls, errors) = run(true, None, Duration::from_millis(50));
        assert!(calls.ticks.len() > 2);
        assert_eq!(errors, vec![MidiError::Disconnected]);
    }
}
