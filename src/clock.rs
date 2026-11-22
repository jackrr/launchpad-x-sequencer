/// One tick is 1/`PPQN` of a beat, matching MIDI clock.
pub type Tick = u64;

pub const PPQN: Tick = 24;

/// Anything driven by the clock; called once per tick, in order.
pub trait Ticked {
    fn tick(&mut self, now: Tick);
}

impl<F: FnMut(Tick)> Ticked for F {
    fn tick(&mut self, now: Tick) {
        self(now)
    }
}
