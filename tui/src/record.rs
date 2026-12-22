//! Writes samples to a CSV file as they arrive.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, SecondsFormat, Utc};

use crate::measure::Sample;

const HEADER: &str = "time_utc,segment,device_ms,a_voltage_v,a_current_a,a_power_w,b_voltage_v,b_current_a,b_power_w";
/// At most this much is lost if the program is killed.
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

pub struct Recorder {
    path: PathBuf,
    out: BufWriter<File>,
    rows: u64,
    flushed: Instant,
}

impl Recorder {
    /// Creates a new file named after the current time. Never overwrites one.
    pub fn create(folder: &Path) -> io::Result<Self> {
        let stem = Local::now().format("powerbread-%Y%m%d-%H%M%S").to_string();
        let mut path = folder.join(format!("{stem}.csv"));
        let mut attempt = 1;
        let file = loop {
            match File::create_new(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                    attempt += 1;
                    path = folder.join(format!("{stem}-{attempt}.csv"));
                }
                result => break result?,
            }
        };
        let mut out = BufWriter::new(file);
        writeln!(out, "{HEADER}")?;
        Ok(Self { path, out, rows: 0, flushed: Instant::now() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// Failed readings become empty fields.
    pub fn add(&mut self, sample: &Sample, time: DateTime<Utc>) -> io::Result<()> {
        write!(
            self.out,
            "{},{},{}",
            time.to_rfc3339_opts(SecondsFormat::Millis, true),
            sample.segment,
            sample.device_ms
        )?;
        for channel in &sample.channels {
            for (value, digits) in [(channel.volts, 3), (channel.amps, 6), (channel.watts(), 6)] {
                match value {
                    Some(value) => write!(self.out, ",{value:.digits$}")?,
                    None => write!(self.out, ",")?,
                }
            }
        }
        writeln!(self.out)?;
        self.rows += 1;
        if self.flushed.elapsed() >= FLUSH_INTERVAL {
            self.flushed = Instant::now();
            self.out.flush()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::Reading;

    #[test]
    fn writes_rows_and_never_overwrites() {
        let folder = std::env::temp_dir().join(format!("powerbread-tui-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut first = Recorder::create(&folder).unwrap();
        let second = Recorder::create(&folder).unwrap();
        assert_ne!(first.path(), second.path());
        let sample = Sample {
            at: 0.0,
            device_ms: 42,
            segment: 1,
            channels: [Reading { volts: Some(5.0), amps: Some(0.05) }, Reading { volts: None, amps: Some(-0.0008) }],
        };
        first.add(&sample, DateTime::from_timestamp_millis(1_700_000_000_123).unwrap()).unwrap();
        let path = first.path().to_owned();
        first.finish().unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text, format!("{HEADER}\n2023-11-14T22:13:20.123Z,1,42,5.000,0.050000,0.250000,,-0.000800,\n"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
