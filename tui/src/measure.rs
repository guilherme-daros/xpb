//! Turns raw samples into volts, amps and watts, keeps recent history, and integrates charge and energy.

use std::collections::VecDeque;
use std::time::Instant;

use crate::protocol::RawSample;

/// Longest time window the charts offer, in seconds.
pub const HISTORY_S: f64 = 60.0;
/// Samples further apart than this are not connected: no line in the chart, nothing added to the charge.
pub const MAX_GAP_S: f64 = 0.2;
/// The INA3221's bus register cannot hold more than 32.76 V. The firmware reports 65.528 V when a read fails.
const MAX_BUS_V: f32 = 32.77;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Missing if the sensor read failed.
    pub volts: Option<f64>,
    /// Missing if the device reports an unusable shunt value.
    pub amps: Option<f64>,
}

impl Reading {
    pub fn watts(&self) -> Option<f64> {
        Some(self.volts? * self.amps?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Seconds on a clock that never goes back, even if the device's does.
    pub at: f64,
    pub device_ms: u32,
    /// Goes up whenever the device's clock or the session restarts.
    pub segment: u32,
    pub channels: [Reading; 2],
}

/// Running totals of one channel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub coulombs: f64,
    pub joules: f64,
    pub seconds: f64,
}

impl Totals {
    pub fn milliamp_hours(&self) -> f64 {
        self.coulombs / 3.6
    }
    pub fn milliwatt_hours(&self) -> f64 {
        self.joules / 3.6
    }
}

#[derive(Clone, Default)]
pub struct Measurements {
    shunt_ohm: [f32; 2],
    history: VecDeque<Sample>,
    pub totals: [Totals; 2],
    /// Time of the last sample before the latest reset. Summaries leave out everything up to it.
    reset_at: [Option<f64>; 2],
    pub count: u64,
    pub failed_reads: u64,
    segment: u32,
    last_arrival: Option<Instant>,
}

impl Measurements {
    /// A new session: the next sample does not continue the previous one.
    pub fn start(&mut self, shunt_ohm: [f32; 2]) {
        self.shunt_ohm = shunt_ohm;
        self.segment += 1;
    }

    pub fn add(&mut self, raw: RawSample, now: Instant) -> Sample {
        let previous = self.history.back().copied();
        let mut at = 0.0;
        if let Some(previous) = previous {
            if raw.device_ms <= previous.device_ms && self.segment == previous.segment {
                self.segment += 1;
            }
            let elapsed = if self.segment == previous.segment {
                f64::from(raw.device_ms - previous.device_ms) / 1000.0
            } else {
                // The device's clock says nothing about this gap; ours does. Always leave a visible break.
                let waited = self.last_arrival.map_or(0.0, |last| now.duration_since(last).as_secs_f64());
                waited.max(MAX_GAP_S * 1.5)
            };
            at = previous.at + elapsed;
        }
        let channels = [0, 1].map(|index| {
            let shunt = self.shunt_ohm[index];
            let usable = |value: f32| value.is_finite().then_some(value);
            Reading {
                volts: usable(raw.bus_v[index]).filter(|volts| *volts < MAX_BUS_V).map(f64::from),
                amps: usable(raw.shunt_v[index])
                    .filter(|_| shunt.is_finite() && shunt > 0.0)
                    .map(|volts| f64::from(volts) / f64::from(shunt)),
            }
        });
        let sample = Sample { at, device_ms: raw.device_ms, segment: self.segment, channels };

        self.count += 1;
        self.failed_reads += channels.iter().filter(|reading| reading.volts.is_none()).count() as u64;
        self.last_arrival = Some(now);
        if let Some(previous) = previous.filter(|previous| connected(previous, &sample)) {
            self.integrate(&previous, &sample);
        }
        self.history.push_back(sample);
        while self.history.front().is_some_and(|oldest| at - oldest.at > HISTORY_S) {
            self.history.pop_front();
        }
        sample
    }

    fn integrate(&mut self, from: &Sample, to: &Sample) {
        let seconds = to.at - from.at;
        for (index, totals) in self.totals.iter_mut().enumerate() {
            let (from, to) = (from.channels[index], to.channels[index]);
            if let (Some(a), Some(b)) = (from.amps, to.amps) {
                totals.coulombs += (a + b) / 2.0 * seconds;
                totals.seconds += seconds;
            }
            // After a failed read the last good voltage is a far better guess than leaving energy out.
            let watts = |reading: Reading, other: Reading| Some(reading.volts.or(other.volts)? * reading.amps?);
            if let (Some(a), Some(b)) = (watts(from, to), watts(to, from)) {
                totals.joules += (a + b) / 2.0 * seconds;
            }
        }
    }

    /// Restarts the totals and the summaries of a channel. The history stays.
    pub fn reset(&mut self, channel: usize) {
        self.reset_at[channel] = self.latest().map(|latest| latest.at);
        self.totals[channel] = Totals::default();
    }

    pub fn latest(&self) -> Option<&Sample> {
        self.history.back()
    }

    pub fn between(&self, from: f64, to: f64) -> impl Iterator<Item = &Sample> {
        let first = self.history.partition_point(|sample| sample.at < from);
        self.history.range(first..).take_while(move |sample| sample.at <= to)
    }

    pub fn nearest(&self, at: f64) -> Option<&Sample> {
        let after = self.history.partition_point(|sample| sample.at < at);
        let candidates = [after.checked_sub(1).and_then(|index| self.history.get(index)), self.history.get(after)];
        candidates.into_iter().flatten().min_by(|a, b| (a.at - at).abs().total_cmp(&(b.at - at).abs()))
    }

    /// Covers the given period, but nothing from before a reset. None if that leaves no valid value.
    pub fn summary(&self, channel: usize, of: fn(&Reading) -> Option<f64>, from: f64, to: f64) -> Option<Summary> {
        let counts = |sample: &&Sample| self.reset_at[channel].is_none_or(|reset_at| sample.at > reset_at);
        let values = || self.between(from, to).filter(counts).filter_map(|sample| of(&sample.channels[channel]));
        Some(Summary { mean: mean(values())?, min: values().reduce(f64::min)?, max: values().reduce(f64::max)? })
    }

    /// Average of the last moments, steady enough to read.
    pub fn recent_average(&self, seconds: f64) -> [Reading; 2] {
        let Some(latest) = self.latest() else { return Default::default() };
        let recent: Vec<_> = self.between(latest.at - seconds, latest.at).collect();
        [0, 1].map(|index| Reading {
            volts: mean(recent.iter().filter_map(|sample| sample.channels[index].volts)),
            amps: mean(recent.iter().filter_map(|sample| sample.channels[index].amps)),
        })
    }
}

/// True if nothing is missing between two consecutive samples.
pub fn connected(a: &Sample, b: &Sample) -> bool {
    a.segment == b.segment && b.at - a.at <= MAX_GAP_S
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0u32), |(sum, count), value| (sum + value, count + 1));
    (count > 0).then(|| sum / f64::from(count))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub mean: f64,
    pub min: f64,
    pub max: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn raw(device_ms: u32, volts: f32, amps: f32) -> RawSample {
        RawSample { bus_v: [volts; 2], shunt_v: [amps * 0.05; 2], device_ms }
    }

    fn started() -> Measurements {
        let mut measurements = Measurements::default();
        measurements.start([0.05; 2]);
        measurements
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3 * b.abs().max(1e-3)
    }

    #[test]
    fn summarises_only_valid_values_in_the_period() {
        let mut measurements = started();
        for (ms, volts) in [(0, 9.0), (10, 1.0), (20, 65.528), (30, 2.0), (40, 6.0), (50, 0.0)] {
            measurements.add(raw(ms, volts, 0.1), Instant::now());
        }
        let summary = measurements.summary(0, |reading| reading.volts, 0.005, 0.045);
        assert_eq!(summary, Some(Summary { mean: 3.0, min: 1.0, max: 6.0 }));
        assert_eq!(measurements.summary(0, |reading| reading.volts, 7.0, 8.0), None);
    }

    #[test]
    fn a_reset_restarts_the_summary_of_one_channel() {
        let mut measurements = started();
        let volts = |reading: &Reading| reading.volts;
        measurements.add(raw(0, 9.0, 0.1), Instant::now());
        measurements.reset(0);
        assert_eq!(measurements.summary(0, volts, -30.0, 1.0), None);
        measurements.add(raw(10, 2.0, 0.1), Instant::now());
        measurements.add(raw(20, 4.0, 0.1), Instant::now());
        let summary = |channel| measurements.summary(channel, volts, -30.0, 1.0).unwrap();
        assert_eq!(summary(0), Summary { mean: 3.0, min: 2.0, max: 4.0 });
        assert_eq!(summary(1), Summary { mean: 5.0, min: 2.0, max: 9.0 });
        assert_eq!(measurements.between(-30.0, 1.0).count(), 3);
    }

    #[test]
    fn integrates_charge_and_energy() {
        let mut measurements = started();
        for ms in (0..=36_000).step_by(10) {
            measurements.add(raw(ms, 5.0, 0.1), Instant::now());
        }
        let totals = measurements.totals[0];
        assert!(close(totals.milliamp_hours(), 1.0), "{totals:?}");
        assert!(close(totals.milliwatt_hours(), 5.0), "{totals:?}");
        assert!(close(totals.seconds, 36.0));
        measurements.reset(0);
        assert_eq!(measurements.totals[0], Totals::default());
        assert!(measurements.totals[1].coulombs > 0.0);
    }

    #[test]
    fn failed_reads_are_left_out() {
        let mut measurements = started();
        for ms in 0..100 {
            let volts = if ms % 10 == 5 { 65.528 } else { 5.0 };
            measurements.add(raw(ms * 10, volts, 0.1), Instant::now());
        }
        assert_eq!(measurements.failed_reads, 20);
        assert!(close(measurements.recent_average(1.0)[0].volts.unwrap(), 5.0));
        assert!(close(measurements.totals[0].joules, 5.0 * 0.1 * 0.99));
    }

    #[test]
    fn gaps_add_nothing_to_the_totals() {
        let mut measurements = started();
        for ms in [0, 10, 710, 720] {
            measurements.add(raw(ms, 5.0, 0.1), Instant::now());
        }
        assert!(close(measurements.totals[0].seconds, 0.02));
        assert!(close(measurements.latest().unwrap().at, 0.72));
    }

    #[test]
    fn time_moves_on_when_the_device_restarts() {
        let now = Instant::now();
        let mut measurements = started();
        measurements.add(raw(50_000, 5.0, 0.1), now);
        let after = measurements.add(raw(10, 5.0, 0.1), now + Duration::from_secs(3));
        assert!(close(after.at, 3.0));
        measurements.start([0.05; 2]);
        let later = measurements.add(raw(20, 5.0, 0.1), now + Duration::from_secs(3));
        assert!(later.segment > after.segment);
        assert!(later.at - after.at > MAX_GAP_S);
        assert_eq!(measurements.totals[0], Totals::default());
    }

    #[test]
    fn history_is_limited_and_searchable() {
        let mut measurements = started();
        for ms in (0..100_000).step_by(10) {
            measurements.add(raw(ms, 5.0, 0.1), Instant::now());
        }
        assert_eq!(measurements.count, 10_000);
        assert!((6000..=6002).contains(&measurements.history.len()));
        assert!(close(measurements.nearest(70.004).unwrap().at, 70.0));
        assert_eq!(measurements.between(70.005, 70.105).count(), 10);
    }

    #[test]
    fn a_zero_shunt_gives_no_current() {
        let mut measurements = Measurements::default();
        measurements.start([0.0, 0.05]);
        let sample = measurements.add(raw(0, 5.0, 0.1), Instant::now());
        assert_eq!(sample.channels[0].amps, None);
        assert!(sample.channels[1].amps.is_some());
    }
}
