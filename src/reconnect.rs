use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::midi_port::{MemoryPort, MidiError, MidiPort};
use crate::midir_port::find_port;

/// How often the port list is scanned.
pub const SCAN: Duration = Duration::from_secs(1);
const STOP_CHECK: Duration = Duration::from_millis(50);

/// The MIDI ports present on the system.
pub trait Devices {
    type Port: MidiPort;

    /// Output port names.
    fn names(&mut self) -> Vec<String>;

    /// Opens the first port whose name contains `pattern`, with its input too if `input`.
    fn open(&mut self, pattern: &str, input: bool) -> Result<Self::Port, String>;
}

struct Shared<P> {
    port: Option<P>,
    reconnected: bool,
}

/// A port a `Watcher` connects whenever its device is present. Messages to it while
/// disconnected are dropped, and a failed send or receive disconnects it.
pub struct Reconnecting<P> {
    shared: Arc<Mutex<Shared<P>>>,
}

impl<P: MidiPort> MidiPort for Reconnecting<P> {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        let mut shared = self.shared.lock().unwrap();
        if let Some(port) = &mut shared.port
            && port.send(message).is_err()
        {
            shared.port = None;
        }
        Ok(())
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        let mut shared = self.shared.lock().unwrap();
        let Some(port) = &mut shared.port else {
            return Ok(None);
        };
        port.try_recv().or_else(|_| {
            shared.port = None;
            Ok(None)
        })
    }

    fn take_reconnected(&mut self) -> bool {
        std::mem::take(&mut self.shared.lock().unwrap().reconnected)
    }
}

/// A port connecting or disconnecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortEvent {
    pub label: String,
    pub connected: bool,
}

struct Slot<P> {
    label: String,
    pattern: String,
    input: bool,
    shared: Arc<Mutex<Shared<P>>>,
    reported: Option<bool>,
}

/// Connects watched ports when their names appear and drops them when they go.
pub struct Watcher<D: Devices> {
    devices: D,
    slots: Vec<Slot<D::Port>>,
    events: Sender<PortEvent>,
}

impl<D: Devices> Watcher<D> {
    pub fn new(devices: D) -> (Watcher<D>, Receiver<PortEvent>) {
        let (events, rx) = mpsc::channel();
        let watcher = Watcher {
            devices,
            slots: Vec::new(),
            events,
        };
        (watcher, rx)
    }

    /// A port for the first device whose name contains `pattern`, disconnected until a scan
    /// finds it. `label` names it in events.
    pub fn watch(&mut self, label: &str, pattern: &str, input: bool) -> Reconnecting<D::Port> {
        let shared = Arc::new(Mutex::new(Shared {
            port: None,
            reconnected: false,
        }));
        self.slots.push(Slot {
            label: label.to_string(),
            pattern: pattern.to_string(),
            input,
            shared: Arc::clone(&shared),
            reported: None,
        });
        Reconnecting { shared }
    }

    /// Opens ports whose device is present but not connected, and drops those whose device
    /// has gone. The first scan reports every port; later ones report changes.
    pub fn scan(&mut self) {
        let names = self.devices.names();
        for slot in &mut self.slots {
            let present = find_port(&names, &slot.pattern).is_ok();
            let mut connected = {
                let mut shared = slot.shared.lock().unwrap();
                if !present {
                    shared.port = None;
                }
                shared.port.is_some()
            };
            if present
                && !connected
                && let Ok(port) = self.devices.open(&slot.pattern, slot.input)
            {
                let mut shared = slot.shared.lock().unwrap();
                shared.port = Some(port);
                shared.reconnected = true;
                connected = true;
            }
            if slot.reported != Some(connected) {
                slot.reported = Some(connected);
                let _ = self.events.send(PortEvent {
                    label: slot.label.clone(),
                    connected,
                });
            }
        }
    }

    /// Scans every `SCAN` on its own thread, so scanning never delays a tick.
    pub fn spawn(mut self) -> WatcherThread
    where
        D: Send + 'static,
        D::Port: Send,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    self.scan();
                    let next = Instant::now() + SCAN;
                    while !stop.load(Ordering::Relaxed) && Instant::now() < next {
                        std::thread::sleep(STOP_CHECK);
                    }
                }
            })
        };
        WatcherThread { stop, thread }
    }
}

pub struct WatcherThread {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl WatcherThread {
    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

/// An output copied to a `MemoryPort` for the TUI log, and to a device if it has one.
pub struct Monitored<P> {
    monitor: MemoryPort,
    device: Option<P>,
}

impl<P> Monitored<P> {
    pub fn new(monitor: MemoryPort, device: Option<P>) -> Self {
        Monitored { monitor, device }
    }
}

impl<P: MidiPort> MidiPort for Monitored<P> {
    /// Fails only if the device does; a closed monitor is ignored.
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        let _ = self.monitor.send(message);
        self.device.as_mut().map_or(Ok(()), |d| d.send(message))
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        Ok(None)
    }

    fn take_reconnected(&mut self) -> bool {
        self.device.as_mut().is_some_and(P::take_reconnected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices whose far ends the test keeps, by name.
    #[derive(Default, Clone)]
    struct FakeDevices {
        state: Arc<Mutex<FakeState>>,
    }

    #[derive(Default)]
    struct FakeState {
        present: Vec<String>,
        /// (name, opened with input, the device's end)
        opened: Vec<(String, bool, MemoryPort)>,
        refuse: bool,
    }

    impl FakeDevices {
        fn plug(&self, name: &str) {
            self.state.lock().unwrap().present.push(name.to_string());
        }

        fn unplug(&self, name: &str) {
            let mut state = self.state.lock().unwrap();
            state.present.retain(|n| n != name);
            state.opened.retain(|(n, _, _)| n != name);
        }

        /// The device end of the latest opening of `name`.
        fn device(&self, name: &str) -> Option<MemoryPort> {
            let mut state = self.state.lock().unwrap();
            let i = state.opened.iter().rposition(|(n, _, _)| n == name)?;
            Some(state.opened.remove(i).2)
        }

        fn opened(&self) -> Vec<(String, bool)> {
            let state = self.state.lock().unwrap();
            state
                .opened
                .iter()
                .map(|(n, i, _)| (n.clone(), *i))
                .collect()
        }
    }

    impl Devices for FakeDevices {
        type Port = MemoryPort;

        fn names(&mut self) -> Vec<String> {
            self.state.lock().unwrap().present.clone()
        }

        fn open(&mut self, pattern: &str, input: bool) -> Result<MemoryPort, String> {
            let mut state = self.state.lock().unwrap();
            if state.refuse {
                return Err("busy".to_string());
            }
            let i = find_port(&state.present, pattern).map_err(|e| e.to_string())?;
            let name = state.present[i].clone();
            let (app, device) = MemoryPort::pair();
            state.opened.push((name, input, device));
            Ok(app)
        }
    }

    fn event(label: &str, connected: bool) -> PortEvent {
        PortEvent {
            label: label.to_string(),
            connected,
        }
    }

    struct Rig {
        devices: FakeDevices,
        watcher: Watcher<FakeDevices>,
        events: Receiver<PortEvent>,
    }

    fn rig() -> Rig {
        let devices = FakeDevices::default();
        let (watcher, events) = Watcher::new(devices.clone());
        Rig {
            devices,
            watcher,
            events,
        }
    }

    impl Rig {
        fn events(&self) -> Vec<PortEvent> {
            self.events.try_iter().collect()
        }
    }

    #[test]
    fn a_missing_port_drops_messages_until_its_device_appears() {
        let mut r = rig();
        let mut port = r.watcher.watch("out", "um-one", false);
        r.watcher.scan();
        assert_eq!(r.events(), vec![event("out", false)], "waiting");
        assert_eq!(port.send(&[0xF8]), Ok(()));
        assert_eq!(port.try_recv(), Ok(None));
        assert!(!port.take_reconnected());

        r.devices.plug("UM-ONE:UM-ONE MIDI 1 20:0");
        r.watcher.scan();
        assert_eq!(r.events(), vec![event("out", true)]);
        assert_eq!(
            r.devices.opened(),
            vec![("UM-ONE:UM-ONE MIDI 1 20:0".into(), false)]
        );
        assert!(port.take_reconnected());
        assert!(!port.take_reconnected(), "once");
        port.send(&[0x90, 60, 100]).unwrap();
        let mut device = r.devices.device("UM-ONE:UM-ONE MIDI 1 20:0").unwrap();
        assert_eq!(device.try_recv(), Ok(Some(vec![0x90, 60, 100])));
    }

    #[test]
    fn unplugging_disconnects_and_replugging_reconnects() {
        let mut r = rig();
        r.devices.plug("Launchpad X LPX MIDI");
        let mut port = r.watcher.watch("Launchpad", "LPX MIDI", true);
        r.watcher.scan();
        assert!(port.take_reconnected());
        let mut device = r.devices.device("Launchpad X LPX MIDI").unwrap();
        device.send(&[0x90, 11, 127]).unwrap();
        assert_eq!(port.try_recv(), Ok(Some(vec![0x90, 11, 127])));
        assert_eq!(r.devices.opened(), vec![], "taken above");

        r.devices.unplug("Launchpad X LPX MIDI");
        r.watcher.scan();
        assert_eq!(
            r.events(),
            vec![event("Launchpad", true), event("Launchpad", false)]
        );
        port.send(&[0xF8]).unwrap();
        assert_eq!(
            device.try_recv(),
            Err(MidiError::Disconnected),
            "dropped once gone"
        );
        r.watcher.scan();
        assert_eq!(r.events(), vec![], "reported once");

        r.devices.plug("Launchpad X LPX MIDI");
        r.watcher.scan();
        assert_eq!(r.events(), vec![event("Launchpad", true)]);
        assert!(port.take_reconnected());
        assert_eq!(
            r.devices.opened(),
            vec![("Launchpad X LPX MIDI".into(), true)],
            "with its input"
        );
    }

    #[test]
    fn a_failed_send_disconnects_and_the_next_scan_reopens() {
        let mut r = rig();
        r.devices.plug("Synth");
        let mut port = r.watcher.watch("out", "synth", false);
        r.watcher.scan();
        port.take_reconnected();
        drop(r.devices.device("Synth"));

        assert_eq!(port.send(&[0xF8]), Ok(()), "dropped, not an error");
        r.watcher.scan();
        assert_eq!(
            r.events(),
            vec![event("out", true)],
            "reopened within one scan"
        );
        assert!(port.take_reconnected());
        port.send(&[0xFA]).unwrap();
        assert_eq!(
            r.devices.device("Synth").unwrap().try_recv(),
            Ok(Some(vec![0xFA]))
        );
    }

    #[test]
    fn a_failed_open_stays_disconnected_and_retries() {
        let mut r = rig();
        r.devices.plug("Synth");
        r.devices.state.lock().unwrap().refuse = true;
        let mut port = r.watcher.watch("out", "synth", false);
        r.watcher.scan();
        assert_eq!(r.events(), vec![event("out", false)]);
        r.devices.state.lock().unwrap().refuse = false;
        r.watcher.scan();
        assert_eq!(r.events(), vec![event("out", true)]);
        assert!(port.take_reconnected());
    }

    #[test]
    fn the_thread_scans_at_once_and_stops() {
        let devices = FakeDevices::default();
        devices.plug("Synth");
        let (mut watcher, events) = Watcher::new(devices.clone());
        let mut port = watcher.watch("out", "synth", false);
        let thread = watcher.spawn();
        assert_eq!(
            events.recv_timeout(Duration::from_secs(1)),
            Ok(event("out", true))
        );
        thread.stop();
        assert!(port.take_reconnected());
    }

    #[test]
    fn monitored_output_copies_to_the_log_and_the_device() {
        let (monitor, mut log) = MemoryPort::pair();
        let (app, mut device) = MemoryPort::pair();
        let mut output = Monitored::new(monitor, Some(app));
        output.send(&[0xF8]).unwrap();
        assert_eq!(log.try_recv(), Ok(Some(vec![0xF8])));
        assert_eq!(device.try_recv(), Ok(Some(vec![0xF8])));

        drop(log);
        assert_eq!(output.send(&[0xFA]), Ok(()), "a closed log is ignored");
        drop(device);
        assert_eq!(output.send(&[0xFC]), Err(MidiError::Disconnected));

        let (monitor, _log) = MemoryPort::pair();
        let mut log_only = Monitored::<MemoryPort>::new(monitor, None);
        assert_eq!(log_only.send(&[0xF8]), Ok(()));
        assert!(!log_only.take_reconnected());
    }
}
