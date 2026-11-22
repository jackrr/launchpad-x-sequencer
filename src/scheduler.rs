use crate::clock::Tick;
use crate::midi_port::{MidiError, MidiPort};

const ALL_NOTES_OFF: u8 = 123;

/// Sends note-ons and the note-offs that end them. Channels are 0–15.
#[derive(Default)]
pub struct Scheduler {
    /// (due, channel, note)
    pending: Vec<(Tick, u8, u8)>,
    /// Bit n set once channel n has played.
    channels_used: u16,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Plays `note` now and ends it `length` ticks later (at least 1). Retriggering a sounding note ends it first.
    pub fn note(
        &mut self,
        port: &mut impl MidiPort,
        now: Tick,
        channel: u8,
        note: u8,
        velocity: u8,
        length: Tick,
    ) -> Result<(), MidiError> {
        if let Some(i) = self
            .pending
            .iter()
            .position(|&(_, c, n)| (c, n) == (channel, note))
        {
            self.pending.swap_remove(i);
            port.send(&[0x80 | channel, note, 0])?;
        }
        port.send(&[0x90 | channel, note, velocity])?;
        self.pending.push((now + length.max(1), channel, note));
        self.channels_used |= 1 << channel;
        Ok(())
    }

    /// Ends every note due at or before `now`.
    pub fn release_due(&mut self, port: &mut impl MidiPort, now: Tick) -> Result<(), MidiError> {
        let (due, rest) = self.pending.iter().partition(|&&(at, _, _)| at <= now);
        self.pending = rest;
        for (_, channel, note) in due {
            port.send(&[0x80 | channel, note, 0])?;
        }
        Ok(())
    }

    /// Ends every sounding note, then sends all-notes-off on each channel that has played.
    pub fn all_notes_off(&mut self, port: &mut impl MidiPort) -> Result<(), MidiError> {
        for (_, channel, note) in std::mem::take(&mut self.pending) {
            port.send(&[0x80 | channel, note, 0])?;
        }
        for channel in (0..16).filter(|c| self.channels_used & (1 << c) != 0) {
            port.send(&[0xB0 | channel, ALL_NOTES_OFF, 0])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeClock, RecordingPort, note, note_off, note_on};

    struct Rig {
        clock: FakeClock,
        port: RecordingPort,
        scheduler: Scheduler,
    }

    impl Rig {
        fn new() -> Rig {
            let clock = FakeClock::new();
            let port = clock.recording_port();
            Rig {
                clock,
                port,
                scheduler: Scheduler::new(),
            }
        }

        fn note(&mut self, channel: u8, n: u8, velocity: u8, length: Tick) {
            let now = self.clock.now();
            self.scheduler
                .note(&mut self.port, now, channel, n, velocity, length)
                .unwrap();
        }

        fn advance(&mut self, ticks: Tick) {
            let (scheduler, port) = (&mut self.scheduler, &mut self.port);
            self.clock
                .advance(ticks, &mut |t| scheduler.release_due(port, t).unwrap());
        }
    }

    #[test]
    fn note_off_follows_after_the_note_length() {
        let mut rig = Rig::new();
        rig.note(0, note("C3"), 100, 6);
        rig.advance(2);
        rig.note(2, note("E3"), 80, 1);
        rig.advance(10);
        assert_eq!(
            rig.port.sent(),
            vec![
                (0, note_on(1, note("C3"), 100)),
                (2, note_on(3, note("E3"), 80)),
                (3, note_off(3, note("E3"))),
                (6, note_off(1, note("C3"))),
            ]
        );
    }

    #[test]
    fn zero_length_lasts_one_tick() {
        let mut rig = Rig::new();
        rig.note(0, 60, 100, 0);
        rig.advance(3);
        assert_eq!(rig.port.sent()[1], (1, note_off(1, 60)));
    }

    #[test]
    fn chords_end_together() {
        let mut rig = Rig::new();
        for n in [60, 64, 67] {
            rig.note(0, n, 100, 4);
        }
        rig.advance(4);
        let offs: Vec<_> = rig.port.sent().into_iter().skip(3).collect();
        assert_eq!(
            offs,
            vec![
                (4, note_off(1, 60)),
                (4, note_off(1, 64)),
                (4, note_off(1, 67))
            ]
        );
    }

    #[test]
    fn retriggering_a_sounding_note_ends_it_first_and_keeps_the_new_length() {
        let mut rig = Rig::new();
        rig.note(0, 60, 100, 4);
        rig.advance(2);
        rig.note(0, 60, 90, 4);
        rig.note(1, 60, 90, 1);
        rig.advance(10);
        assert_eq!(
            rig.port.sent(),
            vec![
                (0, note_on(1, 60, 100)),
                (2, note_off(1, 60)),
                (2, note_on(1, 60, 90)),
                (2, note_on(2, 60, 90)),
                (3, note_off(2, 60)),
                (6, note_off(1, 60)),
            ]
        );
    }

    #[test]
    fn all_notes_off_ends_sounding_notes_and_clears_each_used_channel() {
        let mut rig = Rig::new();
        rig.note(0, 60, 100, 1);
        rig.note(3, 62, 100, 24);
        rig.note(15, 64, 100, 24);
        rig.advance(2);
        rig.port.clear();
        rig.scheduler.all_notes_off(&mut rig.port).unwrap();
        assert_eq!(
            rig.port.sent(),
            vec![
                (2, note_off(4, 62)),
                (2, note_off(16, 64)),
                (2, vec![0xB0, 123, 0]),
                (2, vec![0xB3, 123, 0]),
                (2, vec![0xBF, 123, 0]),
            ]
        );
        rig.port.clear();
        rig.advance(30);
        assert!(rig.port.sent().is_empty(), "nothing left pending");
    }
}
