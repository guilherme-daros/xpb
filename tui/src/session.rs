//! The client side of an XPB session, without any I/O: bytes and time go in, bytes and events come out.

use std::time::{Duration, Instant};

use crate::protocol::{Command, Message, Parser, RawSample};

/// The device ignores START for up to 1.5 s if an earlier handshake was cut short, so keep asking.
const START_INTERVAL: Duration = Duration::from_secs(1);
/// Silence after which the device has probably restarted and needs a new START.
const STALLED_AFTER: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// The handshake finished; samples follow.
    Started {
        shunt_ohm: [f32; 2],
        version: u8,
    },
    Sample(RawSample),
    /// The device went silent. The session keeps trying to start it again.
    Stalled,
}

enum State {
    Starting { next_start: Instant },
    Streaming { last_data: Instant },
}

pub struct Session {
    parser: Parser,
    state: State,
}

impl Session {
    pub fn new(now: Instant) -> Self {
        Self { parser: Parser::default(), state: State::Starting { next_start: now } }
    }

    pub fn crc_errors(&self) -> u32 {
        self.parser.crc_errors()
    }

    /// Handles received bytes. Returns what happened, and what to send back.
    pub fn receive(&mut self, bytes: &[u8], now: Instant) -> (Vec<Event>, Vec<u8>) {
        let mut events = Vec::new();
        let mut reply = Vec::new();
        for message in self.parser.feed(bytes) {
            match message {
                Message::Config { shunt_ohm, version } => {
                    // Also acknowledge while streaming: then our previous ACK was lost.
                    reply.extend(Command::ConfigAck.encode());
                    if matches!(self.state, State::Starting { .. }) {
                        events.push(Event::Started { shunt_ohm, version });
                    }
                    self.state = State::Streaming { last_data: now };
                }
                Message::Data(sample) => {
                    // Before CONFIG this is a leftover of someone else's session, with an unknown shunt.
                    if let State::Streaming { last_data } = &mut self.state {
                        *last_data = now;
                        events.push(Event::Sample(sample));
                    }
                }
            }
        }
        (events, reply)
    }

    /// Call often. Returns what happened, and what to send.
    pub fn tick(&mut self, now: Instant) -> (Option<Event>, Vec<u8>) {
        match &mut self.state {
            State::Starting { next_start } if now >= *next_start => {
                *next_start = now + START_INTERVAL;
                (None, Command::Start.encode())
            }
            State::Streaming { last_data } if now.duration_since(*last_data) >= STALLED_AFTER => {
                self.state = State::Starting { next_start: now };
                (Some(Event::Stalled), Vec::new())
            }
            _ => (None, Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::tests::{CONFIG_FRAME, DATA_FRAME, SAMPLE};

    const STARTED: Event = Event::Started { shunt_ohm: [0.05; 2], version: 1 };

    #[test]
    fn normal_session() {
        let now = Instant::now();
        let mut session = Session::new(now);
        assert_eq!(session.tick(now), (None, Command::Start.encode()));
        assert_eq!(session.tick(now), (None, vec![]));
        assert_eq!(session.receive(&DATA_FRAME, now), (vec![], vec![]), "data before CONFIG means nothing");
        assert_eq!(session.receive(&CONFIG_FRAME, now), (vec![STARTED], Command::ConfigAck.encode()));
        assert_eq!(session.receive(&DATA_FRAME, now), (vec![Event::Sample(SAMPLE)], vec![]));
    }

    #[test]
    fn repeats_start_until_answered() {
        let now = Instant::now();
        let mut session = Session::new(now);
        let starts = (0..5000).step_by(20).filter(|ms| !session.tick(now + Duration::from_millis(*ms)).1.is_empty());
        assert_eq!(starts.count(), 5);
    }

    #[test]
    fn acknowledges_a_repeated_config_without_starting_over() {
        let now = Instant::now();
        let mut session = Session::new(now);
        session.receive(&CONFIG_FRAME, now);
        assert_eq!(session.receive(&CONFIG_FRAME, now), (vec![], Command::ConfigAck.encode()));
    }

    #[test]
    fn starts_again_after_silence() {
        let now = Instant::now();
        let mut session = Session::new(now);
        session.receive(&CONFIG_FRAME, now);
        assert_eq!(session.tick(now + Duration::from_millis(1999)), (None, vec![]));
        let later = now + Duration::from_secs(2);
        assert_eq!(session.tick(later), (Some(Event::Stalled), vec![]));
        assert_eq!(session.tick(later), (None, Command::Start.encode()));
        assert_eq!(session.receive(&CONFIG_FRAME, later).0, [STARTED]);
    }
}
