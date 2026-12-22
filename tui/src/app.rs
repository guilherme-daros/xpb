//! What the program knows and how it reacts to keys. Drawing is in `ui`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::link::{Link, Port, Update, list_ports};
use crate::measure::{Measurements, Reading, Sample};
use crate::record::Recorder;
use crate::session::Event;

pub const WINDOWS_S: [f64; 4] = [5.0, 10.0, 30.0, 60.0];
/// How often the large numbers change. Faster is unreadable.
const READOUT_INTERVAL: Duration = Duration::from_millis(200);
const LOG_LINES: usize = 200;
const CHANNEL_NAMES: [&str; 2] = ["A", "B"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    PortMissing,
    Handshake,
    Streaming,
}

pub struct Device {
    pub shunt_ohm: [f32; 2],
    pub version: u8,
}

pub struct Picker {
    pub ports: Vec<Port>,
    pub selected: usize,
    refreshed: Instant,
}

/// A frozen picture of the measurements, and where the cursor is.
pub struct Paused {
    pub measurements: Measurements,
    readout: [Reading; 2],
    pub cursor: f64,
}

#[derive(Debug)]
pub struct LogEntry {
    pub time: DateTime<Local>,
    pub text: String,
}

pub struct App {
    pub port: Option<String>,
    link: Option<Link>,
    pub status: Status,
    pub device: Option<Device>,
    live: Measurements,
    readout: [Reading; 2],
    readout_at: Instant,
    pub paused: Option<Paused>,
    window: usize,
    pub first_chart: usize,
    /// Whether to show power, current and voltage.
    pub charts: [bool; 3],
    arrivals: VecDeque<Instant>,
    crc_errors: u32,
    crc_errors_before: u32,
    pub picker: Option<Picker>,
    pub recorder: Option<Recorder>,
    record_folder: PathBuf,
    /// Where the last finished recording is, in full. The log has room for its name only.
    pub saved: Option<String>,
    pub log: VecDeque<LogEntry>,
    pub quit: bool,
}

impl App {
    pub fn new(port: Option<String>, record_folder: PathBuf) -> Self {
        let mut app = Self {
            port,
            link: None,
            status: Status::Disconnected,
            device: None,
            live: Measurements::default(),
            readout: Default::default(),
            readout_at: Instant::now(),
            paused: None,
            window: 2,
            first_chart: 0,
            charts: [true; 3],
            arrivals: VecDeque::new(),
            crc_errors: 0,
            crc_errors_before: 0,
            picker: None,
            recorder: None,
            record_folder,
            saved: None,
            log: VecDeque::new(),
            quit: false,
        };
        if app.port.is_some() {
            app.connect();
        } else {
            app.open_picker();
        }
        app
    }

    // ----- what is on screen -----

    /// The measurements to draw: live, or frozen while paused.
    pub fn shown(&self) -> &Measurements {
        self.paused.as_ref().map_or(&self.live, |paused| &paused.measurements)
    }

    pub fn window_s(&self) -> f64 {
        WINDOWS_S[self.window]
    }

    /// The readings for the large numbers: the sample at the cursor while paused, otherwise a short average.
    pub fn readings(&self) -> [Reading; 2] {
        match &self.paused {
            Some(paused) => self.cursor_sample().map_or(paused.readout, |sample| sample.channels),
            None if self.status == Status::Streaming => self.readout,
            None => Default::default(),
        }
    }

    pub fn cursor_sample(&self) -> Option<&Sample> {
        let paused = self.paused.as_ref()?;
        paused.measurements.nearest(paused.cursor)
    }

    /// Samples per second over the last two seconds.
    pub fn rate(&self) -> f64 {
        self.arrivals.len() as f64 / 2.0
    }

    pub fn since_last_sample(&self) -> Option<Duration> {
        self.arrivals.back().map(Instant::elapsed)
    }

    pub fn crc_errors(&self) -> u32 {
        self.crc_errors_before + self.crc_errors
    }

    // ----- time and data -----

    /// Call before each redraw.
    pub fn update(&mut self) {
        let updates: Vec<_> = self.link.iter().flat_map(Link::updates).collect();
        for update in updates {
            self.apply(update);
        }
        let now = Instant::now();
        while self.arrivals.front().is_some_and(|arrival| now.duration_since(*arrival) > Duration::from_secs(2)) {
            self.arrivals.pop_front();
        }
        if now.duration_since(self.readout_at) >= READOUT_INTERVAL {
            self.readout_at = now;
            self.readout = self.live.recent_average(READOUT_INTERVAL.as_secs_f64());
        }
        if let Some(picker) = &mut self.picker
            && picker.refreshed.elapsed() >= Duration::from_secs(1)
        {
            let selected = picker.ports.get(picker.selected).cloned();
            picker.ports = list_ports();
            picker.selected = picker
                .ports
                .iter()
                .position(|port| Some(&port.path) == selected.as_ref().map(|s| &s.path))
                .unwrap_or(0);
            picker.refreshed = Instant::now();
        }
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Opened => {
                self.status = Status::Handshake;
                self.crc_errors_before += std::mem::take(&mut self.crc_errors);
                self.log("Port open");
            }
            Update::PortError(error) => {
                self.status = Status::PortMissing;
                self.log(format!("Port: {error}"));
            }
            Update::CrcErrors(count) => self.crc_errors = count,
            Update::Session(Event::Started { shunt_ohm, version }, _) => {
                self.status = Status::Streaming;
                self.log("Streaming started");
                if version != 1 {
                    self.log(format!("Unknown protocol v{version}: readings may be wrong"));
                }
                for (name, shunt) in CHANNEL_NAMES.iter().zip(shunt_ohm) {
                    if !(shunt.is_finite() && shunt > 0.0) {
                        self.log(format!("Channel {name}: shunt is {shunt} ohm, no current"));
                    }
                }
                self.live.start(shunt_ohm);
                self.device = Some(Device { shunt_ohm, version });
            }
            Update::Session(Event::Stalled, _) => {
                self.status = Status::Handshake;
                self.log("No data, restarting");
            }
            Update::Session(Event::Sample(raw), at) => {
                let sample = self.live.add(raw, at);
                self.arrivals.push_back(at);
                if let Some(recorder) = &mut self.recorder
                    && let Err(error) = recorder.add(&sample, Utc::now() - at.elapsed())
                {
                    self.recorder = None;
                    self.log(format!("Recording stopped: {error}"));
                }
            }
        }
    }

    /// Texts of up to 21 characters fit on one line.
    fn log(&mut self, text: impl Into<String>) {
        self.log.push_back(LogEntry { time: Local::now(), text: text.into() });
        if self.log.len() > LOG_LINES {
            self.log.pop_front();
        }
    }

    // ----- actions -----

    pub fn key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if self.picker.is_some() {
            self.picker_key(key.code);
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('c') => self.open_picker(),
            KeyCode::Char('d') => self.disconnect(),
            KeyCode::Char('p' | ' ') => self.toggle_pause(),
            KeyCode::Char('w') => self.window = (self.window + 1) % WINDOWS_S.len(),
            KeyCode::Char('r') => self.toggle_recording(),
            KeyCode::Char('1') => self.charts[0] ^= true,
            KeyCode::Char('2') => self.charts[1] ^= true,
            KeyCode::Char('3') => self.charts[2] ^= true,
            KeyCode::Char('a') => self.live.reset(0),
            KeyCode::Char('b') => self.live.reset(1),
            KeyCode::Tab => self.first_chart = (self.first_chart + 1) % 3,
            KeyCode::Left => self.move_cursor(-0.01),
            KeyCode::Right => self.move_cursor(0.01),
            KeyCode::Esc if self.paused.is_some() => self.paused = None,
            _ => {}
        }
    }

    fn picker_key(&mut self, code: KeyCode) {
        let Some(picker) = &mut self.picker else { return };
        match code {
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => picker.selected = (picker.selected + 1).min(picker.ports.len().saturating_sub(1)),
            KeyCode::Enter => {
                if let Some(port) = picker.ports.get(picker.selected) {
                    self.port = Some(port.path.clone());
                    self.picker = None;
                    self.connect();
                }
            }
            KeyCode::Esc => self.picker = None,
            KeyCode::Char('q') => self.quit = true,
            _ => {}
        }
    }

    fn open_picker(&mut self) {
        self.picker = Some(Picker { ports: list_ports(), selected: 0, refreshed: Instant::now() });
    }

    fn connect(&mut self) {
        let Some(port) = self.port.clone() else { return };
        self.link = None; // closes the old one first
        self.log(format!("Connecting to {}", file_name(Path::new(&port))));
        self.status = Status::PortMissing;
        self.link = Some(Link::open(&port));
    }

    fn disconnect(&mut self) {
        if self.link.take().is_some() {
            self.status = Status::Disconnected;
            self.arrivals.clear();
            self.log("Disconnected");
        }
    }

    fn toggle_pause(&mut self) {
        self.paused = match self.paused.take() {
            Some(_) => None,
            None => self.live.latest().map(|latest| Paused {
                cursor: latest.at,
                measurements: self.live.clone(),
                readout: self.readout,
            }),
        };
    }

    /// Moves by a fraction of the window. Pauses first, since a cursor on moving data is no use.
    fn move_cursor(&mut self, fraction: f64) {
        if self.paused.is_none() {
            self.toggle_pause();
        }
        let window = self.window_s();
        if let Some(paused) = &mut self.paused
            && let Some(latest) = paused.measurements.latest()
        {
            paused.cursor = (paused.cursor + fraction * window).clamp((latest.at - window).max(0.0), latest.at);
        }
    }

    fn toggle_recording(&mut self) {
        let message = match self.recorder.take() {
            Some(recorder) => {
                let (rows, path) = (recorder.rows(), recorder.path().to_owned());
                match recorder.finish() {
                    Ok(()) => {
                        self.saved = Some(format!("Saved {rows} rows to {}", path.display()));
                        format!("Saved {rows} rows to {}", file_name(&path))
                    }
                    Err(error) => format!("Recording incomplete: {error}"),
                }
            }
            None => match Recorder::create(&self.record_folder) {
                Ok(recorder) => {
                    self.recorder = Some(recorder);
                    "Recording started".into()
                }
                Err(error) => format!("Cannot record: {error}"),
            },
        };
        self.log(message);
    }

    /// Finishes the recording and tells the device to stop.
    pub fn close(&mut self) {
        if self.recorder.is_some() {
            self.toggle_recording();
        }
        self.disconnect();
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RawSample;

    fn app() -> App {
        let mut app = App::new(None, std::env::temp_dir());
        app.picker = None;
        app.apply(Update::Session(Event::Started { shunt_ohm: [0.05; 2], version: 1 }, Instant::now()));
        app
    }

    fn feed(app: &mut App, ms: impl Iterator<Item = u32>) {
        for device_ms in ms {
            let raw = RawSample { bus_v: [5.0, 3.3], shunt_v: [0.0025; 2], device_ms };
            app.apply(Update::Session(Event::Sample(raw), Instant::now()));
        }
    }

    fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn pausing_freezes_the_view_but_not_the_measurement() {
        let mut app = app();
        feed(&mut app, (0..1000).step_by(10));
        press(&mut app, KeyCode::Char('p'));
        feed(&mut app, (1000..2000).step_by(10));
        assert_eq!(app.shown().count, 100);
        press(&mut app, KeyCode::Char('p'));
        assert_eq!(app.shown().count, 200);
    }

    #[test]
    fn the_cursor_stays_inside_the_window() {
        let mut app = app();
        feed(&mut app, (0..40_000).step_by(10));
        for _ in 0..500 {
            press(&mut app, KeyCode::Left);
        }
        assert!((app.cursor_sample().unwrap().at - 9.99).abs() < 0.02);
        for _ in 0..500 {
            press(&mut app, KeyCode::Right);
        }
        assert!((app.cursor_sample().unwrap().at - 39.99).abs() < 0.001);
    }

    #[test]
    fn crc_errors_add_up_across_reconnects() {
        let mut app = app();
        app.apply(Update::CrcErrors(3));
        app.apply(Update::Opened);
        app.apply(Update::CrcErrors(2));
        assert_eq!(app.crc_errors(), 5);
    }
}
