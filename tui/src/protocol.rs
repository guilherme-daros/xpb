//! XPB binary protocol v1: `AA 55 | TYPE | LEN | PAYLOAD | CRC8`, little-endian.

const SYNC: [u8; 2] = [0xaa, 0x55];
/// Longest payload accepted. Every v1 frame fits; a larger LEN means we locked on to noise.
const MAX_PAYLOAD: usize = 32;

const DATA: u8 = 0x01;
const START: u8 = 0xc0;
const CONFIG_ACK: u8 = 0xc1;
const STOP: u8 = 0xc2;
const CONFIG: u8 = 0xfe;

/// What the client can send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Start,
    ConfigAck,
    Stop,
}

impl Command {
    pub fn encode(self) -> Vec<u8> {
        let kind = match self {
            Command::Start => START,
            Command::ConfigAck => CONFIG_ACK,
            Command::Stop => STOP,
        };
        encode(kind, &[])
    }
}

/// What the device sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Message {
    Config { shunt_ohm: [f32; 2], version: u8 },
    Data(RawSample),
}

/// One DATA frame as received. Index 0 is channel A, 1 is channel B.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawSample {
    pub bus_v: [f32; 2],
    pub shunt_v: [f32; 2],
    pub device_ms: u32,
}

/// Polynomial 0x31, init 0, not reflected. The spec says CRC-8/MAXIM, but the catalogued CRC of that name is reflected.
fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ byte, |crc, _| if crc & 0x80 != 0 { (crc << 1) ^ 0x31 } else { crc << 1 })
    })
}

fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = SYNC.to_vec();
    frame.extend([kind, payload.len() as u8]);
    frame.extend(payload);
    frame.push(crc8(&frame[2..]));
    frame
}

/// Finds messages in a byte stream, skipping text, noise and unknown frames.
#[derive(Default)]
pub struct Parser {
    buffer: Vec<u8>,
    crc_errors: u32,
}

impl Parser {
    pub fn crc_errors(&self) -> u32 {
        self.crc_errors
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Message> {
        self.buffer.extend(bytes);
        let mut messages = Vec::new();
        let mut at = 0;
        loop {
            let rest = &self.buffer[at..];
            let Some(found) = rest.windows(2).position(|pair| pair == SYNC) else {
                // A trailing AA may be the first half of the next sync word.
                at += rest.len() - usize::from(rest.last() == Some(&SYNC[0]));
                break;
            };
            at += found;
            let rest = &self.buffer[at..];
            let Some(&length) = rest.get(3) else { break };
            let length = usize::from(length);
            if length > MAX_PAYLOAD {
                at += 2;
                continue;
            }
            let Some(frame) = rest.get(..length + 5) else { break };
            if crc8(&frame[2..length + 4]) == frame[length + 4] {
                messages.extend(decode(frame[2], &frame[4..length + 4]));
                at += length + 5;
            } else {
                // Rescan from just after the sync word: a good frame may start inside what looked like this one.
                self.crc_errors += 1;
                at += 2;
            }
        }
        self.buffer.drain(..at);
        messages
    }
}

fn decode(kind: u8, payload: &[u8]) -> Option<Message> {
    let word = |index: usize| -> Option<[u8; 4]> { payload.get(index * 4..index * 4 + 4)?.try_into().ok() };
    let float = |index| word(index).map(f32::from_le_bytes);
    match (kind, payload.len()) {
        (CONFIG, 9) => Some(Message::Config { shunt_ohm: [float(0)?, float(1)?], version: payload[8] }),
        (DATA, 20) => Some(Message::Data(RawSample {
            bus_v: [float(0)?, float(2)?],
            shunt_v: [float(1)?, float(3)?],
            device_ms: u32::from_le_bytes(word(4)?),
        })),
        _ => None,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    // Worked out from the spec by polynomial long division, not with crc8().
    pub const CONFIG_FRAME: [u8; 14] =
        [0xaa, 0x55, 0xfe, 0x09, 0xcd, 0xcc, 0x4c, 0x3d, 0xcd, 0xcc, 0x4c, 0x3d, 0x01, 0x82];
    pub const DATA_FRAME: [u8; 25] = [
        0xaa, 0x55, 0x01, 0x14, 0x00, 0x00, 0xa0, 0x40, 0x0a, 0xd7, 0x23, 0x3b, 0x33, 0x33, 0x53, 0x40, 0xa6, 0x9b,
        0xc4, 0x3a, 0x04, 0x03, 0x02, 0x01, 0x88,
    ];
    pub const SAMPLE: RawSample = RawSample { bus_v: [5.0, 3.3], shunt_v: [0.0025, 0.0015], device_ms: 0x0102_0304 };

    #[test]
    fn commands_match_the_reference_frames() {
        assert_eq!(Command::Start.encode(), [0xaa, 0x55, 0xc0, 0x00, 0xaa]);
        assert_eq!(Command::ConfigAck.encode(), [0xaa, 0x55, 0xc1, 0x00, 0x5e]);
        assert_eq!(Command::Stop.encode(), [0xaa, 0x55, 0xc2, 0x00, 0x73]);
    }

    #[test]
    fn decodes_the_reference_frames_in_any_chunking() {
        let stream = [b"A: 5.00V\r\n\xaa".as_slice(), &CONFIG_FRAME, b"noise\xaa\xaa", &DATA_FRAME].concat();
        let expected = [Message::Config { shunt_ohm: [0.05; 2], version: 1 }, Message::Data(SAMPLE)];
        for size in 1..=stream.len() {
            let mut parser = Parser::default();
            let messages: Vec<_> = stream.chunks(size).flat_map(|chunk| parser.feed(chunk)).collect();
            assert_eq!(messages, expected, "chunks of {size}");
            assert_eq!(parser.crc_errors(), 0);
            assert!(parser.buffer.is_empty());
        }
    }

    #[test]
    fn a_damaged_frame_is_counted_and_does_not_hide_the_next() {
        for index in 4..DATA_FRAME.len() {
            let mut damaged = DATA_FRAME;
            damaged[index] ^= 0x10;
            let mut parser = Parser::default();
            assert_eq!(parser.feed(&[damaged, DATA_FRAME].concat()), [Message::Data(SAMPLE)]);
            assert_eq!(parser.crc_errors(), 1);
        }
    }

    #[test]
    fn a_cut_off_frame_does_not_swallow_the_next() {
        let mut parser = Parser::default();
        let stream = [&DATA_FRAME[..9], &DATA_FRAME, &DATA_FRAME].concat();
        assert_eq!(parser.feed(&stream), [Message::Data(SAMPLE); 2]);
    }

    #[test]
    fn unknown_and_oversized_frames_are_skipped() {
        let mut parser = Parser::default();
        let stream = [encode(0x77, &[1, 2, 3]), vec![0xaa, 0x55, 0x01, 0xff], DATA_FRAME.to_vec()].concat();
        assert_eq!(parser.feed(&stream), [Message::Data(SAMPLE)]);
        assert_eq!(parser.crc_errors(), 0);
    }
}
