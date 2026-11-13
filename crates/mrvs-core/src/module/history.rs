//! Temporal context for modules that need neighbouring fields or frames.

use std::collections::VecDeque;

/// A sliding window over a stream with `before` past units and `after` future units around a
/// "current" unit.
///
/// Push every incoming unit. Once enough future units have arrived, [`History::push`] returns
/// the index of the unit that is now current, and [`History::get`] gives its neighbours. This
/// delays output by `after` units; call [`History::drain`] at the end of the stream to process
/// the last `after` units, whose missing future neighbours read as `None`.
#[derive(Debug, Clone)]
pub struct History<T> {
    before: usize,
    after: usize,
    window: VecDeque<T>,
    /// Stream index of `window[0]`.
    first_index: u64,
    /// Stream index of the current unit, once there is one.
    current: Option<u64>,
    pushed: u64,
}

impl<T> History<T> {
    pub fn new(before: usize, after: usize) -> Self {
        History {
            before,
            after,
            window: VecDeque::with_capacity(before + after + 1),
            first_index: 0,
            current: None,
            pushed: 0,
        }
    }

    /// Output latency in units.
    pub fn latency(&self) -> usize {
        self.after
    }

    /// Adds the next unit. Returns the stream index of the unit that became current, if any.
    pub fn push(&mut self, unit: T) -> Option<u64> {
        self.window.push_back(unit);
        self.pushed += 1;
        if self.pushed <= self.after as u64 {
            return None;
        }
        Some(self.advance())
    }

    /// At end of stream: makes each remaining unit current in turn and calls `f(history, index)`.
    pub fn drain(&mut self, mut f: impl FnMut(&Self, u64)) {
        let next = self.current.map_or(0, |c| c + 1);
        for index in next..self.pushed {
            self.current = Some(index);
            self.trim();
            f(self, index);
        }
    }

    /// The unit at `offset` from the current one (−1 = previous, 0 = current, +1 = next).
    /// `None` outside the window or past either end of the stream.
    pub fn get(&self, offset: i64) -> Option<&T> {
        let target = self.current? as i64 + offset;
        if target < self.first_index as i64 {
            return None;
        }
        self.window.get((target - self.first_index as i64) as usize)
    }

    fn advance(&mut self) -> u64 {
        let current = self.pushed - 1 - self.after as u64;
        self.current = Some(current);
        self.trim();
        current
    }

    fn trim(&mut self) {
        let Some(current) = self.current else { return };
        while self.first_index + (self.before as u64) < current {
            self.window.pop_front();
            self.first_index += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_latency() {
        let mut h = History::new(1, 1);
        assert_eq!(h.latency(), 1);
        assert_eq!(h.push(10), None);
        assert_eq!(h.push(11), Some(0));
        assert_eq!(
            (h.get(-1), h.get(0), h.get(1)),
            (None, Some(&10), Some(&11))
        );
        assert_eq!(h.push(12), Some(1));
        assert_eq!(
            (h.get(-1), h.get(0), h.get(1)),
            (Some(&10), Some(&11), Some(&12))
        );
        assert_eq!(h.push(13), Some(2));
        assert_eq!(h.get(-2), None, "older than `before` is dropped");
        assert_eq!(
            (h.get(-1), h.get(0), h.get(1)),
            (Some(&11), Some(&12), Some(&13))
        );
    }

    #[test]
    fn drain_flushes_the_tail() {
        let mut h = History::new(1, 2);
        let mut seen = Vec::new();
        for v in 0..4 {
            if let Some(i) = h.push(v) {
                seen.push((i, h.get(0).copied(), h.get(2).copied()));
            }
        }
        h.drain(|h, i| seen.push((i, h.get(0).copied(), h.get(2).copied())));
        assert_eq!(
            seen,
            vec![
                (0, Some(0), Some(2)),
                (1, Some(1), Some(3)),
                (2, Some(2), None),
                (3, Some(3), None)
            ]
        );
    }

    #[test]
    fn drain_without_any_output_yet() {
        let mut h = History::new(0, 3);
        h.push('a');
        h.push('b');
        let mut seen = Vec::new();
        h.drain(|h, i| seen.push((i, *h.get(0).unwrap())));
        assert_eq!(seen, vec![(0, 'a'), (1, 'b')]);
    }
}
