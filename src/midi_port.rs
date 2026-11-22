use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiError {
    Disconnected,
}

impl fmt::Display for MidiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiError::Disconnected => write!(f, "MIDI port disconnected"),
        }
    }
}

impl std::error::Error for MidiError {}

pub trait MidiPort {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError>;

    /// Returns the next received message without blocking, or `Ok(None)` if none is waiting.
    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError>;

    /// True once each time the device behind the port connects.
    fn take_reconnected(&mut self) -> bool {
        false
    }
}

pub struct MemoryPort {
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
}

impl MemoryPort {
    pub fn pair() -> (MemoryPort, MemoryPort) {
        let (a_tx, b_rx) = mpsc::channel();
        let (b_tx, a_rx) = mpsc::channel();
        (
            MemoryPort { tx: a_tx, rx: a_rx },
            MemoryPort { tx: b_tx, rx: b_rx },
        )
    }
}

impl MidiPort for MemoryPort {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiError> {
        self.tx
            .send(message.to_vec())
            .map_err(|_| MidiError::Disconnected)
    }

    fn try_recv(&mut self) -> Result<Option<Vec<u8>>, MidiError> {
        match self.rx.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(MidiError::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_sent_on_one_end_are_received_on_the_other() {
        let (mut app, mut device) = MemoryPort::pair();

        app.send(&[0x90, 60, 100]).unwrap();
        app.send(&[0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01, 0xF7])
            .unwrap();
        device.send(&[0x80, 60, 0]).unwrap();

        assert_eq!(device.try_recv(), Ok(Some(vec![0x90, 60, 100])));
        assert_eq!(
            device.try_recv(),
            Ok(Some(vec![
                0xF0, 0x00, 0x20, 0x29, 0x02, 0x0C, 0x0E, 0x01, 0xF7
            ]))
        );
        assert_eq!(device.try_recv(), Ok(None));
        assert_eq!(app.try_recv(), Ok(Some(vec![0x80, 60, 0])));
        assert_eq!(app.try_recv(), Ok(None));
    }

    #[test]
    fn dropping_one_end_disconnects_the_other() {
        let (mut app, device) = MemoryPort::pair();
        drop(device);

        assert_eq!(app.send(&[0xF8]), Err(MidiError::Disconnected));
        assert_eq!(app.try_recv(), Err(MidiError::Disconnected));
    }

    #[test]
    fn port_can_move_to_another_thread() {
        let (mut app, mut device) = MemoryPort::pair();
        std::thread::spawn(move || device.send(&[0xFA]).unwrap())
            .join()
            .unwrap();

        assert_eq!(app.try_recv(), Ok(Some(vec![0xFA])));
    }
}
