use std::fmt;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use midir::{
    Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection, MidiOutputPort,
};

use crate::midi_port::{MidiError, MidiPort};
use crate::reconnect::Devices;

const CLIENT: &str = "launchpad-sequencer";
pub const LAUNCHPAD_PORT: &str = "LPX MIDI";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    NotFound {
        pattern: String,
        available: Vec<String>,
    },
    Midi(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotFound { pattern, available } => {
                write!(f, "no MIDI port matching {pattern:?}; available:")?;
                if available.is_empty() {
                    write!(f, " none")?;
                }
                for name in available {
                    write!(f, "\n  {name}")?;
                }
                Ok(())
            }
            OpenError::Midi(e) => write!(f, "MIDI: {e}"),
        }
    }
}

impl std::error::Error for OpenError {}

fn midi_error(e: impl fmt::Display) -> OpenError {
    OpenError::Midi(e.to_string())
}

/// The first name containing `pattern`, ignoring case.
pub fn find_port(names: &[String], pattern: &str) -> Result<usize, OpenError> {
    let wanted = pattern.to_lowercase();
    names
        .iter()
        .position(|n| n.to_lowercase().contains(&wanted))
        .ok_or_else(|| OpenError::NotFound {
            pattern: pattern.to_string(),
            available: names.to_vec(),
        })
}

/// A hardware MIDI output, and its input unless opened output-only, opened by port name.
pub struct MidirPort {
    output: MidiOutputConnection,
    input: Option<(Receiver<Vec<u8>>, MidiInputConnection<()>)>,
}

impl MidirPort {
    /// Opens the first output whose name contains `pattern`, ignoring case. Nothing is received.
    pub fn open_output(pattern: &str) -> Result<MidirPort, OpenError> {
        Ok(MidirPort {
            output: connect_output(pattern)?,
            input: None,
        })
    }

    /// Opens the first input and output whose names contain `pattern`, ignoring case.
    pub fn open(pattern: &str) -> Result<MidirPort, OpenError> {
        let mut input = MidiInput::new(CLIENT).map_err(midi_error)?;
        input.ignore(Ignore::None);
        let in_ports = input.ports();
        let in_names: Vec<String> = in_ports
            .iter()
            .map(|p| input.port_name(p).unwrap_or_default())
            .collect();
        let in_port = &in_ports[find_port(&in_names, pattern)?];
        let output = connect_output(pattern)?;

        let (tx, rx) = mpsc::channel();
        let input = input
            .connect(
                in_port,
                CLIENT,
                move |_, message, _| {
                    let _ = tx.send(message.to_vec());
                },
                (),
            )
            .map_err(midi_error)?;
        Ok(MidirPort {
            output,
            input: Some((rx, input)),
        })
    }
}

fn output_names(output: &MidiOutput) -> (Vec<MidiOutputPort>, Vec<String>) {
    let ports = output.ports();
    let names = ports
        .iter()
        .map(|p| output.port_name(p).unwrap_or_default())
        .collect();
    (ports, names)
}

fn connect_output(pattern: &str) -> Result<MidiOutputConnection, OpenError> {
    let output = MidiOutput::new(CLIENT).map_err(midi_error)?;
    let (ports, names) = output_names(&output);
    let port = &ports[find_port(&names, pattern)?];
    output.connect(port, CLIENT).map_err(midi_error)
}

/// The system's MIDI ports, for a `Watcher`.
pub struct MidirDevices {
    output: MidiOutput,
}

impl MidirDevices {
    pub fn new() -> Result<MidirDevices, OpenError> {
        Ok(MidirDevices {
            output: MidiOutput::new(CLIENT).map_err(midi_error)?,
        })
    }
}

impl Devices for MidirDevices {
    type Port = MidirPort;

    fn names(&mut self) -> Vec<String> {
        output_names(&self.output).1
    }

    fn open(&mut self, pattern: &str, input: bool) -> Result<MidirPort, String> {
        let port = if input {
            MidirPort::open(pattern)
        } else {
            MidirPort::open_output(pattern)
        };
        port.map_err(|e| e.to_string())
    }
}

impl MidiPort for MidirPort {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        self.output
            .send(message)
            .map_err(|_| MidiError::Disconnected)
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        let Some((rx, _)) = &self.input else {
            return Ok(None);
        };
        match rx.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(MidiError::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ports_match_by_substring_ignoring_case() {
        let ports = names(&[
            "Midi Through:Midi Through Port-0 14:0",
            "Launchpad X:Launchpad X LPX DAW In 24:0",
            "Launchpad X:Launchpad X LPX MIDI In 24:1",
        ]);
        assert_eq!(find_port(&ports, "LPX MIDI"), Ok(2));
        assert_eq!(find_port(&ports, "lpx midi"), Ok(2));
        assert_eq!(find_port(&ports, "Launchpad"), Ok(1), "first match wins");
    }

    #[test]
    fn missing_port_lists_the_available_ones() {
        let ports = names(&["Midi Through:Midi Through Port-0 14:0"]);
        let err = find_port(&ports, "LPX MIDI").unwrap_err();
        assert_eq!(
            err.to_string(),
            "no MIDI port matching \"LPX MIDI\"; available:\n  Midi Through:Midi Through Port-0 14:0"
        );
        assert_eq!(
            find_port(&[], "LPX MIDI").unwrap_err().to_string(),
            "no MIDI port matching \"LPX MIDI\"; available: none"
        );
    }

    fn recv_within(port: &mut MidirPort, timeout: Duration) -> Option<Vec<u8>> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Some(m) = port.try_recv().unwrap() {
                return Some(m);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    #[test]
    #[ignore = "needs the ALSA sequencer"]
    fn round_trips_through_alsa_virtual_ports() {
        use midir::os::unix::{VirtualInput, VirtualOutput};

        let name = format!("lpseq-test-{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let _device_in = MidiInput::new("lpseq-test")
            .unwrap()
            .create_virtual(
                &name,
                move |_, m, _| {
                    let _ = tx.send(m.to_vec());
                },
                (),
            )
            .unwrap();
        let mut device_out = MidiOutput::new("lpseq-test")
            .unwrap()
            .create_virtual(&name)
            .unwrap();

        let mut port = MidirPort::open(&name.to_uppercase()).unwrap();
        let sysex = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01, 0xF7];
        port.send(&sysex).unwrap();
        port.send(&[0x90, 11, 5]).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)), Ok(sysex.to_vec()));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Ok(vec![0x90, 11, 5])
        );

        device_out.send(&[0x90, 11, 100]).unwrap();
        device_out.send(&sysex).unwrap();
        let wait = Duration::from_secs(1);
        assert_eq!(recv_within(&mut port, wait), Some(vec![0x90, 11, 100]));
        assert_eq!(recv_within(&mut port, wait), Some(sysex.to_vec()));
    }

    /// Setting the mode also makes the device reply with it.
    fn drain(port: &mut MidirPort) {
        while recv_within(port, Duration::from_millis(200)).is_some() {}
    }

    fn read_mode(port: &mut MidirPort) -> Option<u8> {
        drain(port);
        port.send(&[0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0xF7])
            .unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            let reply = recv_within(port, Duration::from_millis(100));
            if let Some([0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, mode, 0xF7]) = reply.as_deref() {
                return Some(*mode);
            }
        }
        None
    }

    #[test]
    #[ignore = "needs a Launchpad X plugged in"]
    fn real_launchpad_enters_and_leaves_programmer_mode() {
        use crate::launchpad::Output;

        let mut port = MidirPort::open(LAUNCHPAD_PORT).unwrap();
        port.send(&Output::EnterProgrammerMode.encode()).unwrap();
        assert_eq!(read_mode(&mut port), Some(1));
        port.send(&Output::ExitProgrammerMode.encode()).unwrap();
        assert_eq!(read_mode(&mut port), Some(0));
    }
}
