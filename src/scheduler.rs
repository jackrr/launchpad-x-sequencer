use std::collections::BTreeSet;

use crate::clock::Tick;
use crate::midi_port::{MidiError, MidiPort};

const ALL_NOTES_OFF: u8 = 123;

/// A note and the track, output port and channel (0–15) that play it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    pub track: usize,
    pub port: usize,
    pub channel: u8,
    pub note: u8,
}

impl Voice {
    fn send_off(self, ports: &mut [impl MidiPort]) -> Result<(), MidiError> {
        ports[self.port].send(&[0x80 | self.channel, self.note, 0])
    }
}

/// Sends note-ons and the note-offs that end them.
#[derive(Default)]
pub struct Scheduler {
    /// (due, voice)
    pending: Vec<(Tick, Voice)>,
    /// (port, channel) pairs that have played.
    channels_used: BTreeSet<(usize, u8)>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Plays `voice` now and ends it `length` ticks later (at least 1). Retriggering a note
    /// sounding on the same port and channel ends it first.
    pub fn note(
        &mut self,
        ports: &mut [impl MidiPort],
        now: Tick,
        voice: Voice,
        velocity: u8,
        length: Tick,
    ) -> Result<(), MidiError> {
        let same =
            |v: &Voice| (v.port, v.channel, v.note) == (voice.port, voice.channel, voice.note);
        if let Some(i) = self.pending.iter().position(|(_, v)| same(v)) {
            let (_, sounding) = self.pending.swap_remove(i);
            sounding.send_off(ports)?;
        }
        ports[voice.port].send(&[0x90 | voice.channel, voice.note, velocity])?;
        self.pending.push((now + length.max(1), voice));
        self.channels_used.insert((voice.port, voice.channel));
        Ok(())
    }

    /// Ends every note due at or before `now`.
    pub fn release_due(&mut self, ports: &mut [impl MidiPort], now: Tick) -> Result<(), MidiError> {
        self.release_where(ports, |at, _| at <= now)
    }

    /// Ends every note `track` is sounding.
    pub fn release_track(
        &mut self,
        ports: &mut [impl MidiPort],
        track: usize,
    ) -> Result<(), MidiError> {
        self.release_where(ports, |_, v| v.track == track)
    }

    /// Drops the notes sounding on `port` without ending them.
    pub fn forget_port(&mut self, port: usize) {
        self.pending.retain(|(_, v)| v.port != port);
    }

    pub fn is_sounding(&self, track: usize) -> bool {
        self.pending.iter().any(|(_, v)| v.track == track)
    }

    fn release_where(
        &mut self,
        ports: &mut [impl MidiPort],
        release: impl Fn(Tick, Voice) -> bool,
    ) -> Result<(), MidiError> {
        let (due, rest): (Vec<_>, Vec<_>) =
            self.pending.iter().partition(|&&(at, v)| release(at, v));
        self.pending = rest;
        for (_, voice) in due {
            voice.send_off(ports)?;
        }
        Ok(())
    }

    /// Ends every sounding note, then sends all-notes-off on each channel that has played.
    pub fn all_notes_off(&mut self, ports: &mut [impl MidiPort]) -> Result<(), MidiError> {
        for (_, voice) in std::mem::take(&mut self.pending) {
            voice.send_off(ports)?;
        }
        for &(port, channel) in &self.channels_used {
            ports[port].send(&[0xB0 | channel, ALL_NOTES_OFF, 0])?;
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
        /// Port 0; `ports` holds it and port 1.
        port: RecordingPort,
        ports: Vec<RecordingPort>,
        scheduler: Scheduler,
    }

    impl Rig {
        fn new() -> Rig {
            let clock = FakeClock::new();
            let port = clock.recording_port();
            Rig {
                ports: vec![port.clone(), clock.recording_port()],
                clock,
                port,
                scheduler: Scheduler::new(),
            }
        }

        /// On track = channel.
        fn note(&mut self, channel: u8, n: u8, velocity: u8, length: Tick) {
            self.voice(channel as usize, channel, n, velocity, length);
        }

        fn voice(&mut self, track: usize, channel: u8, note: u8, velocity: u8, length: Tick) {
            self.voice_on(track, 0, channel, note, velocity, length);
        }

        fn voice_on(
            &mut self,
            track: usize,
            port: usize,
            channel: u8,
            note: u8,
            velocity: u8,
            length: Tick,
        ) {
            let now = self.clock.now();
            let voice = Voice {
                track,
                port,
                channel,
                note,
            };
            self.scheduler
                .note(&mut self.ports, now, voice, velocity, length)
                .unwrap();
        }

        fn advance(&mut self, ticks: Tick) {
            let (scheduler, ports) = (&mut self.scheduler, &mut self.ports);
            self.clock
                .advance(ticks, &mut |t| scheduler.release_due(ports, t).unwrap());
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
        rig.scheduler.all_notes_off(&mut rig.ports).unwrap();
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

    #[test]
    fn release_track_ends_only_that_tracks_notes_even_on_a_shared_channel() {
        let mut rig = Rig::new();
        rig.voice(0, 0, 60, 100, 24);
        rig.voice(0, 0, 64, 100, 24);
        rig.voice(1, 0, 67, 100, 24);
        rig.advance(2);
        rig.port.clear();
        rig.scheduler.release_track(&mut rig.ports, 0).unwrap();
        assert_eq!(
            rig.port.sent(),
            vec![(2, note_off(1, 60)), (2, note_off(1, 64))]
        );
        rig.port.clear();
        rig.advance(30);
        assert_eq!(rig.port.sent(), vec![(24, note_off(1, 67))]);
    }

    #[test]
    fn a_track_is_sounding_from_note_on_until_its_last_note_off() {
        let mut rig = Rig::new();
        assert!(!rig.scheduler.is_sounding(2));
        rig.voice(2, 5, 60, 100, 3);
        rig.voice(2, 5, 64, 100, 6);
        assert!(rig.scheduler.is_sounding(2));
        assert!(!rig.scheduler.is_sounding(5), "by track, not channel");
        rig.advance(3);
        assert!(rig.scheduler.is_sounding(2));
        rig.advance(3);
        assert!(!rig.scheduler.is_sounding(2));
    }

    #[test]
    fn notes_go_to_their_own_port_and_retrigger_only_there() {
        let mut rig = Rig::new();
        rig.voice_on(0, 0, 0, 60, 100, 4);
        rig.voice_on(1, 1, 0, 60, 90, 2);
        rig.advance(4);
        assert_eq!(
            rig.port.sent(),
            vec![(0, note_on(1, 60, 100)), (4, note_off(1, 60))]
        );
        assert_eq!(
            rig.ports[1].sent(),
            vec![(0, note_on(1, 60, 90)), (2, note_off(1, 60))]
        );
    }

    #[test]
    fn all_notes_off_clears_used_channels_on_each_port() {
        let mut rig = Rig::new();
        rig.voice_on(0, 0, 2, 60, 100, 1);
        rig.voice_on(1, 1, 5, 60, 100, 1);
        rig.advance(2);
        rig.ports.iter().for_each(RecordingPort::clear);
        rig.scheduler.all_notes_off(&mut rig.ports).unwrap();
        assert_eq!(rig.port.sent(), vec![(2, vec![0xB2, 123, 0])]);
        assert_eq!(rig.ports[1].sent(), vec![(2, vec![0xB5, 123, 0])]);
    }

    #[test]
    fn forgetting_a_port_drops_its_notes_without_note_offs() {
        let mut rig = Rig::new();
        rig.voice_on(0, 0, 0, 60, 100, 4);
        rig.voice_on(1, 1, 0, 62, 100, 4);
        rig.scheduler.forget_port(1);
        assert!(!rig.scheduler.is_sounding(1));
        rig.advance(4);
        assert_eq!(rig.ports[1].sent(), vec![(0, note_on(1, 62, 100))]);
        assert_eq!(rig.port.sent()[1], (4, note_off(1, 60)));
    }
}
