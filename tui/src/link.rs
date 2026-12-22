//! Runs a session over a serial port on its own thread, reopening the port whenever it disappears.

use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::{SerialPort, SerialPortType};

use crate::protocol::Command;
use crate::session::{Event, Session};

const BAUD: u32 = 115_200;
const READ_TIMEOUT: Duration = Duration::from_millis(20);
const REOPEN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum Update {
    /// The port is open and the handshake has begun.
    Opened,
    Session(Event, Instant),
    /// CRC errors since the port was opened.
    CrcErrors(u32),
    /// The port could not be opened, or went away. The link keeps trying.
    PortError(String),
}

pub struct Link {
    updates: Receiver<Update>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Link {
    pub fn open(port: &str) -> Self {
        let (sender, updates) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let (port, stop) = (port.to_owned(), stop.clone());
            move || run(&port, &sender, &stop)
        });
        Self { updates, stop, thread: Some(thread) }
    }

    pub fn updates(&self) -> impl Iterator<Item = Update> {
        self.updates.try_iter()
    }
}

/// Closing the link tells the device to stop.
impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(port: &str, updates: &Sender<Update>, stop: &AtomicBool) {
    let mut last_error = String::new();
    while !stop.load(Ordering::Relaxed) {
        let result = open(port).and_then(|mut serial| {
            last_error.clear();
            let _ = updates.send(Update::Opened);
            exchange(serial.as_mut(), updates, stop)
        });
        let Err(error) = result else { return };
        let error = error.to_string();
        if error != last_error {
            let _ = updates.send(Update::PortError(error.clone()));
            last_error = error;
        }
        let retry = Instant::now() + REOPEN_INTERVAL;
        while Instant::now() < retry && !stop.load(Ordering::Relaxed) {
            thread::sleep(READ_TIMEOUT);
        }
    }
}

fn open(port: &str) -> io::Result<Box<dyn SerialPort>> {
    let mut serial = serialport::new(port, BAUD).timeout(READ_TIMEOUT).open()?;
    // The board stays silent without DTR. Pseudo-terminals have no such line, so failing is fine.
    let _ = serial.write_data_terminal_ready(true);
    // Whatever was buffered belongs to an earlier session.
    let _ = serial.clear(serialport::ClearBuffer::Input);
    Ok(serial)
}

/// Returns Ok when asked to stop, or an error if the port fails.
fn exchange(serial: &mut dyn SerialPort, updates: &Sender<Update>, stop: &AtomicBool) -> io::Result<()> {
    let mut session = Session::new(Instant::now());
    let mut crc_errors = 0;
    let mut buffer = [0; 1024];
    while !stop.load(Ordering::Relaxed) {
        let (event, outgoing) = session.tick(Instant::now());
        if let Some(event) = event {
            let _ = updates.send(Update::Session(event, Instant::now()));
        }
        serial.write_all(&outgoing)?;

        let count = match serial.read(&mut buffer) {
            Ok(0) => return Err(io::Error::new(ErrorKind::BrokenPipe, "the port was closed")),
            Ok(count) => count,
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
            Err(error) => return Err(error),
        };
        let now = Instant::now();
        let (events, reply) = session.receive(&buffer[..count], now);
        serial.write_all(&reply)?;
        for event in events {
            let _ = updates.send(Update::Session(event, now));
        }
        if session.crc_errors() != crc_errors {
            crc_errors = session.crc_errors();
            let _ = updates.send(Update::CrcErrors(crc_errors));
        }
    }
    serial.write_all(&Command::Stop.encode())?;
    // Give the bytes time to leave; closing the port can discard them. flush() may block forever on a dead port.
    thread::sleep(READ_TIMEOUT);
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub path: String,
    pub description: String,
}

/// USB serial ports, or every port if there are none.
pub fn list_ports() -> Vec<Port> {
    let mut usb = Vec::new();
    let mut other = Vec::new();
    for port in serialport::available_ports().unwrap_or_default() {
        match port.port_type {
            SerialPortType::UsbPort(info) => {
                let name = info.product.or(info.manufacturer).unwrap_or_else(|| "USB serial".into());
                let description = format!("{name} ({:04x}:{:04x})", info.vid, info.pid);
                usb.push(Port { path: port.port_name, description });
            }
            _ => other.push(Port { path: port.port_name, description: String::new() }),
        }
    }
    let mut ports = if usb.is_empty() { other } else { usb };
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    ports
}
