//! Runs the real serial code against the simulator, over a pseudo-terminal. Build the simulator first (see the
//! README), then: cargo test -- --include-ignored
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use powerbread_tui::app::{App, Status};
use powerbread_tui::measure::{MAX_GAP_S, Reading};
use ratatui::crossterm::event::KeyCode;

struct Simulator {
    process: Child,
    port: String,
}

impl Simulator {
    fn start(scenario: &str) -> Self {
        let binary = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sim/build/xpb-sim");
        let mut process = Command::new(&binary)
            .args(["--scenario", scenario])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("{}: {error}", binary.display()));
        let mut line = String::new();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        output.read_line(&mut line).unwrap();
        // Keep reading, or the simulator would eventually block on a full pipe.
        std::thread::spawn(move || output.lines().for_each(drop));
        Self { process, port: line.trim().strip_prefix("port: ").unwrap().to_owned() }
    }
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn run_until(app: &mut App, seconds: f64, done: impl Fn(&App) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < deadline {
        app.update();
        if done(app) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn run(app: &mut App, seconds: f64) {
    run_until(app, seconds, |_| false);
}

fn connect(simulator: &Simulator) -> App {
    let mut app = App::new(Some(simulator.port.clone()), std::env::temp_dir());
    assert!(run_until(&mut app, 3.0, |app| app.status == Status::Streaming), "no stream: {:?}", app.log);
    app
}

fn readings(app: &App, channel: usize) -> Vec<Reading> {
    app.shown().between(0.0, f64::MAX).map(|sample| sample.channels[channel]).collect()
}

#[test]
#[ignore = "needs the simulator"]
fn clean() {
    let simulator = Simulator::start("clean");
    let mut app = connect(&simulator);
    run(&mut app, 4.0);
    let count = app.shown().count;
    assert!((380..=410).contains(&count), "{count} samples in 4 s");
    assert!((95.0..=105.0).contains(&app.rate()), "{} Hz", app.rate());
    let [a, b] = app.readings();
    assert!((4.9..5.1).contains(&a.volts.unwrap()) && (3.2..3.4).contains(&b.volts.unwrap()));
    assert!((0.03..0.07).contains(&a.amps.unwrap()));
    // About 50 mA for 4 s.
    let charge = app.shown().totals[0].milliamp_hours();
    assert!((0.045..0.065).contains(&charge), "{charge} mAh");
    assert_eq!((app.crc_errors(), app.shown().failed_reads), (0, 0));

    // Disconnecting sends STOP, so the device goes idle and a new session starts at once.
    app.key(KeyCode::Char('d').into());
    assert_eq!(app.status, Status::Disconnected);
    let again = connect(&simulator);
    drop(again);
}

#[test]
#[ignore = "needs the simulator"]
fn failed_reads() {
    let simulator = Simulator::start("failed-reads");
    let mut app = connect(&simulator);
    run(&mut app, 4.0);
    assert!(app.shown().failed_reads > 3);
    assert!(readings(&app, 0).iter().filter_map(|reading| reading.volts).all(|volts| volts < 5.1));
}

#[test]
#[ignore = "needs the simulator"]
fn noisy_link() {
    let simulator = Simulator::start("noisy-link");
    let mut app = connect(&simulator);
    run(&mut app, 6.0);
    assert!(app.crc_errors() > 2);
    assert!(readings(&app, 0).iter().all(|reading| (4.9..5.1).contains(&reading.volts.unwrap())));
    assert_eq!(app.status, Status::Streaming, "a 700 ms gap must not end the session");
    let times: Vec<_> = app.shown().between(0.0, f64::MAX).map(|sample| sample.at).collect();
    assert!(times.windows(2).any(|pair| pair[1] - pair[0] > MAX_GAP_S));
}

#[test]
#[ignore = "needs the simulator"]
fn lost_handshake() {
    let simulator = Simulator::start("lost-handshake");
    let mut app = connect(&simulator);
    run(&mut app, 0.5);
    assert!(app.shown().count > 30);
}

#[test]
#[ignore = "needs the simulator"]
fn reboot() {
    let simulator = Simulator::start("reboot");
    let mut app = connect(&simulator);
    // Reconnecting can be too quick to see in the status, so look at what it leaves behind.
    let restarted = |app: &App| {
        let samples: Vec<_> = app.shown().between(0.0, f64::MAX).collect();
        samples.windows(2).any(|pair| pair[1].device_ms < pair[0].device_ms && pair[1].at > pair[0].at + 1.5)
    };
    assert!(run_until(&mut app, 16.0, restarted), "did not recover: {:#?}", app.log);
    assert_eq!(app.status, Status::Streaming);
    assert!(app.log.iter().any(|entry| entry.text.starts_with("No data")), "{:#?}", app.log);
}

#[test]
#[ignore = "needs the simulator"]
fn extremes() {
    let simulator = Simulator::start("extremes");
    let mut app = connect(&simulator);
    run(&mut app, 12.5);
    let amps: Vec<_> = readings(&app, 0).iter().filter_map(|reading| reading.amps).collect();
    assert!(amps.iter().any(|amps| *amps > 3.1) && amps.iter().any(|amps| *amps < -0.09));
}

#[test]
#[ignore = "needs the simulator"]
fn the_port_disappearing_is_noticed() {
    let simulator = Simulator::start("clean");
    let mut app = connect(&simulator);
    drop(simulator);
    assert!(run_until(&mut app, 2.0, |app| app.status == Status::PortMissing), "{:?}", app.log);
}
