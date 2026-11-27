//! Runs the sequencer on the real clock and reports how late each MIDI clock leaves it.
//! Usage: cargo run --release --example jitter [seconds]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use launchpad_sequencer::app::Sequencer;
use launchpad_sequencer::clock::{PPQN, TICKS_PER_CLOCK};
use launchpad_sequencer::launchpad::{Button, Input};
use launchpad_sequencer::midi_port::{MemoryPort, MidiError, MidiPort};
use launchpad_sequencer::model::Project;
use launchpad_sequencer::profile::Profile;
use launchpad_sequencer::runner::Runner;

/// Records when each clock byte is sent.
struct Stamps(Arc<Mutex<Vec<Instant>>>);

impl MidiPort for Stamps {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        if message == [0xF8] {
            self.0.lock().unwrap().push(Instant::now());
        }
        Ok(())
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        Ok(None)
    }
}

fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .map(|s| s.parse().expect("seconds"))
        .unwrap_or(30);
    let stamps = Arc::new(Mutex::new(Vec::new()));
    let bpm = Project::demo().bpm;
    let (app_launchpad, mut device) = MemoryPort::pair();
    let app = Sequencer::start(
        app_launchpad,
        vec![Stamps(Arc::clone(&stamps))],
        vec![Profile::gr1()],
        Project::demo(),
    )
    .unwrap();
    device
        .send(&Input::ButtonPressed(Button::Session).encode())
        .unwrap();

    // The clock starts a few µs after this, so lateness reads slightly high.
    let spawned = Instant::now();
    let runner = Runner::spawn(app, |_| {});
    std::thread::sleep(Duration::from_secs(seconds));
    runner.stop();

    let stamps = stamps.lock().unwrap();
    let tick = 60.0 / (f64::from(bpm) * PPQN as f64);
    let mut late: Vec<f64> = stamps
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let due = (1 + i as u64 * TICKS_PER_CLOCK) as f64 * tick;
            ((*t - spawned).as_secs_f64() - due) * 1e6
        })
        .collect();
    let mean = late.iter().sum::<f64>() / late.len() as f64;
    late.sort_by(f64::total_cmp);
    let pct = |p: f64| late[((late.len() - 1) as f64 * p) as usize];
    println!("{} clocks at {bpm} BPM over {seconds} s", late.len());
    println!(
        "lateness µs: min {:.0}  mean {mean:.0}  p50 {:.0}  p99 {:.0}  p99.9 {:.0}  max {:.0}",
        late[0],
        pct(0.5),
        pct(0.99),
        pct(0.999),
        late[late.len() - 1]
    );
}
