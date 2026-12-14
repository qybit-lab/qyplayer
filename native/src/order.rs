//! The decoder plays monotonically increasing slots. Only translate at the
//! edges, so prefetch, gapless boundaries and seeks keep working in shuffle.
use std::{
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Mode {
    #[default]
    Sequence = 0,
    Single = 1,
    Shuffle = 3,
}

#[derive(Default, Clone)]
pub(crate) struct Order {
    pub mode: Mode,
    round: Arc<[u32]>,
    previous: Option<Arc<[u32]>>,
    forward: Option<Arc<[u32]>>,
}

impl Order {
    pub fn reset(&mut self, mode: Mode, count: u32, track: u32) {
        *self = Self {
            mode,
            ..Self::default()
        };
        if mode == Mode::Shuffle && count != 0 {
            self.round = shuffled(count, track);
        }
    }

    pub fn slot(&self, track: u32) -> u32 {
        match self.mode {
            Mode::Sequence => track,
            Mode::Single => 0,
            Mode::Shuffle => self.round.iter().position(|&n| n == track).unwrap_or(0) as u32,
        }
    }

    pub fn index(&self, slot: u32, start: u32) -> u32 {
        match self.mode {
            Mode::Sequence => slot,
            Mode::Single => start,
            Mode::Shuffle => self.round.get(slot as usize).copied().unwrap_or(start),
        }
    }

    // Manual skips are allowed even in single-track repeat.
    pub fn step(&mut self, track: u32, count: u32, delta: i32) -> u32 {
        if count <= 1 {
            return 0;
        }
        if self.mode != Mode::Shuffle {
            return (i64::from(track) + i64::from(delta)).rem_euclid(i64::from(count)) as u32;
        }
        let at = self.slot(track);
        if delta > 0 && at + 1 == count {
            return self.next_round(track, count);
        }
        if delta < 0 && at == 0 {
            if let Some(before) = self.previous.take() {
                self.forward = Some(std::mem::replace(&mut self.round, before));
            }
            return self.round[count as usize - 1];
        }
        self.round[(at as i64 + i64::from(delta)) as usize]
    }

    pub fn next_round(&mut self, last: u32, count: u32) -> u32 {
        if count <= 1 {
            return last;
        }
        let next = self.forward.take().unwrap_or_else(|| {
            // Uniform choice among all except the track that just ended.
            let n = (RandomState::new().hash_one(last) % u64::from(count - 1)) as u32;
            shuffled(count, n + u32::from(n >= last))
        });
        self.previous = Some(std::mem::replace(&mut self.round, next));
        self.round[0]
    }
}

fn shuffled(count: u32, first: u32) -> Arc<[u32]> {
    let mut indices: Vec<u32> = (0..count).collect();
    indices.swap(0, first as usize);
    let random = RandomState::new();
    for end in (2..indices.len()).rev() {
        let pick = 1 + random.hash_one(end) as usize % end;
        indices.swap(end, pick);
    }
    indices.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffle_plays_each_track_once_and_can_step_back_across_rounds() {
        for count in 1..=20 {
            let mut order = Order::default();
            order.reset(Mode::Shuffle, count, count / 2);
            assert_eq!(order.index(0, 0), count / 2);
            for _ in 0..8 {
                let mut heard = Vec::new();
                let mut t = order.index(0, 0);
                for i in 0..count {
                    assert_eq!(order.slot(t), i);
                    assert_eq!(order.index(i, 0), t);
                    heard.push(t);
                    if i + 1 < count {
                        t = order.step(t, count, 1);
                    }
                }
                heard.sort_unstable();
                assert_eq!(heard, (0..count).collect::<Vec<_>>());
                let next = order.step(t, count, 1);
                if count > 1 {
                    assert_ne!(t, next);
                }
                assert_eq!(order.step(next, count, -1), t);
                assert_eq!(order.step(t, count, 1), next);
            }
        }
    }
}
