//! Honest time-remaining estimate.
//!
//! Byte progress lies when big files go first: 90 % of the bytes can be done while 40,000
//! small files (the slow part) are still waiting. So the work is split into two classes with
//! their own measured rates:
//!   * big files, measured in bytes,
//!   * small files, measured in file count.
//! Each rate comes from a sliding window of recent samples. Because the two lanes run side by
//! side, the estimate is the slower of the two. A class that has no measured rate yet makes
//! the answer a lower bound ("more than ...") instead of a made-up number.

use std::collections::VecDeque;

const WINDOW: f64 = 8.0;
const MIN_SPAN: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Eta {
    /// Nothing measured yet.
    Unknown,
    /// At least this many seconds (some work has no measured rate yet).
    AtLeast(f64),
    /// Estimate from measured rates.
    Exact(f64),
}

#[derive(Default)]
pub struct EtaTracker {
    samples: VecDeque<(f64, u64, u64)>, // time, big units done, small files done
}

impl EtaTracker {
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn push(&mut self, t: f64, big_done: u64, small_done: u64) {
        self.samples.push_back((t, big_done, small_done));
        while self.samples.front().map(|s| t - s.0 > WINDOW).unwrap_or(false) {
            self.samples.pop_front();
        }
    }

    fn rates(&self) -> Option<(f64, f64)> {
        let (a, b) = (self.samples.front()?, self.samples.back()?);
        let span = b.0 - a.0;
        if span < MIN_SPAN {
            return None;
        }
        Some(((b.1 - a.1) as f64 / span, (b.2 - a.2) as f64 / span))
    }

    pub fn estimate(&self, big_total: u64, big_done: u64, small_total: u64, small_done: u64, sequential: bool) -> Eta {
        let big_left = big_total.saturating_sub(big_done) as f64;
        let small_left = small_total.saturating_sub(small_done) as f64;
        if big_left <= 0.0 && small_left <= 0.0 {
            return Eta::Exact(0.0);
        }
        let Some((rb, rs)) = self.rates() else { return Eta::Unknown };

        let class = |left: f64, rate: f64| -> Option<f64> {
            if left <= 0.0 {
                Some(0.0)
            } else if rate > 0.0 {
                Some(left / rate)
            } else {
                None
            }
        };
        let (tb, ts) = (class(big_left, rb), class(small_left, rs));
        match (tb, ts) {
            (Some(a), Some(b)) => Eta::Exact(if sequential { a + b } else { a.max(b) }),
            (Some(a), None) | (None, Some(a)) => {
                if a > 0.0 { Eta::AtLeast(a) } else { Eta::Unknown }
            }
            (None, None) => Eta::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(t: &mut EtaTracker, secs: u32, big_rate: u64, small_rate: u64) {
        for s in 0..=secs {
            t.push(s as f64, big_rate * s as u64, small_rate * s as u64);
        }
    }

    #[test]
    fn slower_lane_wins() {
        let mut t = EtaTracker::default();
        feed(&mut t, 5, 100, 50); // 100 units/s big, 50 files/s small
        // 1000 big left (10 s), 1000 small left (20 s)
        let e = t.estimate(1500, 500, 1250, 250, false);
        assert_eq!(e, Eta::Exact(20.0));
    }

    #[test]
    fn many_small_files_left_is_not_two_seconds() {
        // The reported bug: 10,259 of 47,598 files done, bytes nearly done -> old ETA said 2 s.
        let mut t = EtaTracker::default();
        feed(&mut t, 6, 0, 1700); // big lane finished, ~1700 small files/s
        let e = t.estimate(1_000_000, 1_000_000, 40_000, 10_259, false);
        match e {
            Eta::Exact(s) => assert!(s > 15.0 && s < 25.0, "{s}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sequential_adds() {
        let mut t = EtaTracker::default();
        feed(&mut t, 5, 100, 50);
        assert_eq!(t.estimate(1500, 500, 1250, 250, true), Eta::Exact(30.0));
    }

    #[test]
    fn unmeasured_class_gives_lower_bound() {
        let mut t = EtaTracker::default();
        feed(&mut t, 4, 100, 0); // small files have not started
        assert_eq!(t.estimate(1000, 400, 500, 0, false), Eta::AtLeast(6.0));
    }

    #[test]
    fn needs_a_measurement_first() {
        let t = EtaTracker::default();
        assert_eq!(t.estimate(10, 0, 10, 0, false), Eta::Unknown);
    }

    #[test]
    fn done_is_zero() {
        let t = EtaTracker::default();
        assert_eq!(t.estimate(10, 10, 5, 5, false), Eta::Exact(0.0));
    }
}
