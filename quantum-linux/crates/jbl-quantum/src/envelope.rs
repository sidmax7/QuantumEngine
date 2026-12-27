//! The Quantum 650 Wireless's protocol.
//!
//! The 650 has none of the 810's one-setting-per-report features. Everything
//! goes through one pair of 64-byte reports instead: a request is written to
//! feature report [`REQUEST`], and the answer comes back as input report
//! [`REPLY`], which also carries what the headset announces on its own.
//!
//! ```text
//! request  88 00 dd CMD 00 COUNT INDEX SIZE(le16) | payload
//! reply    86 00 dd CMD 00 COUNT INDEX SIZE(le16) | STATUS(le16) KEY(le16) LEN(le16) value
//! ```
//!
//! `CMD` is [`GET`] (payload: the key), [`SET`] (payload: key, length, value)
//! or, in replies only, [`NOTIFY`]. The layout and the settings' numbers were
//! first published by the jblq-650-linux and Quantum650Control projects, and the
//! wheel's direction by MyJBxHeadsetControl. Measured on a 650 (`0ecb:2125`,
//! firmware 25.30.12):
//!
//! * a `GET` is answered in about 30 ms, and has no side effects;
//! * a `SET` is acknowledged by a reply that names no key, then announced by a
//!   `NOTIFY` with the new value some 45 ms after the write, even when it
//!   changed nothing;
//! * a key the headset doesn't have answers with key 0 and the key that was
//!   asked for as the value.
//!
//! The same interface also has reports 0x06 and 0x07, which reach the
//! chip's own maintenance commands (firmware and flash). Nothing here uses
//! them.

use crate::{Event, Sidetone};

/// The feature report requests are written to.
pub const REQUEST: u8 = 0x88;
/// The input report replies and announcements arrive on.
pub const REPLY: u8 = 0x86;

/// The products that speak this: the headset itself on its USB-C cable, then
/// its dongle. The cable comes first because the dongle stays plugged in, with
/// nothing to talk to, while the headset is on it.
pub const PRODUCT_IDS: [u16; 2] = [0x2126, 0x2125];

pub const GET: u8 = 1;
pub const SET: u8 = 2;
pub const NOTIFY: u8 = 3;

/// Bytes in every report, the report ID included.
const REPORT_LEN: usize = 64;
/// Marks a report as this protocol's.
const MARK: u8 = 0xDD;
/// Bytes before the payload.
const HEADER: usize = 9;
/// A reply's status, key and length, before its value.
const REPLY_HEADER: usize = 6;
/// Set in a reply's status when the request was refused.
const REFUSED: u16 = 0x8000;
/// How on/off values are told apart: on is `0x80` and up (it reads as `ff`),
/// off is below (`7f`).
const ON: u8 = 0x80;

/// The settings, by number.
pub mod key {
    /// Whether the headset is on and linked to the dongle.
    pub const LINK: u16 = 0x0035;
    /// Three bytes, `major.minor.patch`.
    pub const FIRMWARE: u16 = 0x000C;
    /// Percentage in the low bits; the high bit is set while charging.
    pub const BATTERY: u16 = 0x000D;
    pub const BLUETOOTH: u16 = 0x0010;
    /// Seconds without sound before the headset switches off, plus `0x8000`;
    /// 0 is never.
    pub const AUTO_OFF: u16 = 0x0012;
    /// The game/chat wheel.
    pub const BALANCE: u16 = 0x0014;
    /// High bit: on. Low bits: the level, 1-3, kept while it is off.
    pub const SIDETONE: u16 = 0x0023;
    /// Whether the boom microphone is attached.
    pub const MIC_PRESENT: u16 = 0x0C00;
    pub const MIC_MUTE: u16 = 0x0C03;
}

/// The waits before switching off that JBL's app offers, in minutes; 0 is never.
pub const AUTO_OFF_CHOICES: [u16; 4] = [0, 30, 60, 120];

fn request(command: u8, payload: &[u8]) -> Vec<u8> {
    debug_assert!(payload.len() <= REPORT_LEN - HEADER, "nothing here needs more than one report");
    let mut report = vec![0; REPORT_LEN];
    report[0] = REQUEST;
    report[2] = MARK;
    report[3] = command;
    report[5] = 1; // one packet...
    report[6] = 0; // ...the first
    report[7..9].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    report[HEADER..HEADER + payload.len()].copy_from_slice(payload);
    report
}

/// The request for `key`'s value.
pub fn get(key: u16) -> Vec<u8> {
    request(GET, &key.to_le_bytes())
}

/// The request to change `key`.
pub fn set(key: u16, value: &[u8]) -> Vec<u8> {
    let mut payload = key.to_le_bytes().to_vec();
    payload.extend_from_slice(&(value.len() as u16).to_le_bytes());
    payload.extend_from_slice(value);
    request(SET, &payload)
}

/// One reply or announcement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub command: u8,
    pub refused: bool,
    pub key: u16,
    pub value: Vec<u8>,
}

impl Message {
    /// Whether this says the headset has no such setting as `key`.
    pub fn denies(&self, key: u16) -> bool {
        self.key == 0 && self.value == key.to_le_bytes()
    }
}

/// Reads an input report. `None` for anything that isn't a whole message of
/// this protocol: the volume wheel and the phone keys share the interface, and
/// a value split over several reports belongs to settings not used here.
pub fn parse(report: &[u8]) -> Option<Message> {
    if report.len() < HEADER || report[0] != REPLY || report[2] != MARK || report[5] > 1 {
        return None;
    }
    let word = |bytes: &[u8]| u16::from_le_bytes([bytes[0], bytes[1]]);
    let size = word(&report[7..9]) as usize;
    let body = report.get(HEADER..HEADER + size)?;
    if body.len() < 2 {
        return None;
    }
    let refused = word(&body[0..2]) & REFUSED != 0;
    if body.len() < REPLY_HEADER {
        // An acknowledgement: a status and nothing else.
        return Some(Message { command: report[3], refused, key: 0, value: Vec::new() });
    }
    let len = word(&body[4..6]) as usize;
    let value = body.get(REPLY_HEADER..REPLY_HEADER + len)?.to_vec();
    Some(Message { command: report[3], refused, key: word(&body[2..4]), value })
}

/// What an announcement means, or `None` for settings this crate doesn't use.
pub fn event(message: &Message) -> Option<Event> {
    let value = message.value.as_slice();
    let first = *value.first()?;
    Some(match message.key {
        key::LINK => Event::Link(is_on(first)),
        key::BATTERY => Event::Power { percent: battery(first)?, charging: is_on(first) },
        key::BLUETOOTH => Event::Bluetooth(is_on(first)),
        key::AUTO_OFF => Event::AutoOff(auto_off_minutes(value)?),
        key::BALANCE => Event::Dial(dial(first)),
        key::SIDETONE => Event::Sidetone(sidetone(first)),
        key::MIC_PRESENT => Event::MicPresent(is_on(first)),
        key::MIC_MUTE => Event::MicMuted(is_on(first)),
        _ => return None,
    })
}

pub fn is_on(byte: u8) -> bool {
    byte & ON != 0
}

pub fn on_off(on: bool) -> u8 {
    if on { ON } else { 0 }
}

/// The battery percentage, or `None` for a number that can't be one.
pub fn battery(byte: u8) -> Option<u8> {
    Some(byte & !ON).filter(|percent| *percent <= 100)
}

pub fn sidetone(byte: u8) -> Sidetone {
    match (is_on(byte), byte & !ON) {
        (false, _) | (_, 0) => Sidetone::Off,
        (true, 1) => Sidetone::Low,
        (true, 2) => Sidetone::Mid,
        (true, _) => Sidetone::High,
    }
}

pub fn sidetone_byte(level: Sidetone) -> u8 {
    match level {
        Sidetone::Off => 0,
        on => ON | on.as_byte(),
    }
}

/// Minutes without sound before the headset switches off; 0 is never.
pub fn auto_off_minutes(value: &[u8]) -> Option<u16> {
    let raw = u16::from_le_bytes([*value.first()?, *value.get(1)?]);
    Some(if raw & 0x8000 == 0 { 0 } else { (raw & 0x7FFF) / 60 })
}

pub fn auto_off_value(minutes: u16) -> [u8; 2] {
    match minutes {
        0 => [0, 0],
        m => (0x8000 | (m * 60)).to_le_bytes(),
    }
}

/// The game/chat wheel on the 810's scale: 0 is all chat, 8 the middle, 16
/// all game. The 650 counts the other way, from `0x80` (all game) up to
/// `0x80 + 100` (all chat); below `0x80` the wheel isn't mixing at all.
pub fn dial(byte: u8) -> u8 {
    if !is_on(byte) {
        return 8;
    }
    let chat = u16::from((byte & !ON).min(100));
    16 - ((chat * 16 + 50) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A captured report: these bytes, then zeros up to 64.
    fn report(start: &[u8]) -> Vec<u8> {
        let mut r = start.to_vec();
        r.resize(REPORT_LEN, 0);
        r
    }

    #[test]
    fn requests_match_what_the_headset_answered() {
        assert_eq!(get(key::BATTERY), report(&[0x88, 0, 0xdd, 1, 0, 1, 0, 2, 0, 0x0d, 0x00]));
        assert_eq!(get(key::MIC_MUTE), report(&[0x88, 0, 0xdd, 1, 0, 1, 0, 2, 0, 0x03, 0x0c]));
        assert_eq!(set(key::SIDETONE, &[0x82]), report(&[0x88, 0, 0xdd, 2, 0, 1, 0, 5, 0, 0x23, 0x00, 1, 0, 0x82]));
        assert_eq!(
            set(key::AUTO_OFF, &auto_off_value(60)),
            report(&[0x88, 0, 0xdd, 2, 0, 1, 0, 6, 0, 0x12, 0x00, 2, 0, 0x10, 0x8e])
        );
    }

    /// Every reply here was captured from a real 650.
    #[test]
    fn reads_captured_replies() {
        let battery_57 = parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 7, 0, 0, 0, 0x0d, 0, 1, 0, 0x39])).unwrap();
        assert_eq!(battery_57, Message { command: GET, refused: false, key: key::BATTERY, value: vec![0x39] });
        assert_eq!(event(&battery_57), Some(Event::Power { percent: 57, charging: false }));

        let auto_off = parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 8, 0, 0, 0, 0x12, 0, 2, 0, 0x08, 0x87])).unwrap();
        assert_eq!(event(&auto_off), Some(Event::AutoOff(30)));

        let muted = parse(&report(&[0x86, 0, 0xdd, 3, 0, 1, 0, 7, 0, 0, 0, 0x03, 0x0c, 1, 0, 0xff])).unwrap();
        assert_eq!(muted.command, NOTIFY);
        assert_eq!(event(&muted), Some(Event::MicMuted(true)));

        let firmware = parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 9, 0, 0, 0, 0x0c, 0, 3, 0, 0x19, 0x1e, 0x0c])).unwrap();
        assert_eq!(firmware.value, [25, 30, 12]);
        assert_eq!(event(&firmware), None);
    }

    #[test]
    fn an_acknowledgement_names_no_key() {
        let ack = parse(&report(&[0x86, 0, 0xdd, 2, 0, 1, 0, 2, 0, 0, 0])).unwrap();
        assert_eq!(ack, Message { command: SET, refused: false, key: 0, value: vec![] });
        assert_eq!(event(&ack), None);
        assert!(parse(&report(&[0x86, 0, 0xdd, 2, 0, 1, 0, 2, 0, 0, 0x80])).unwrap().refused);
    }

    #[test]
    fn a_missing_setting_is_told_apart_from_a_value() {
        // Asking for noise control (0x18), which the 650 doesn't have.
        let no_anc = parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 8, 0, 0, 0, 0, 0, 2, 0, 0x18, 0])).unwrap();
        assert!(no_anc.denies(0x18));
        assert!(!no_anc.denies(0x19));
        assert_eq!(event(&no_anc), None);
    }

    #[test]
    fn other_reports_and_broken_ones_are_ignored() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x2f, 0x02]), None, "the phone's mute key");
        assert_eq!(parse(&[0x0c, 0x02]), None, "the volume wheel");
        assert_eq!(parse(&report(&[0x86, 0, 0x00, 1, 0, 1, 0, 7, 0])), None);
        // Sizes that run past the report don't read past it.
        assert_eq!(parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 0xff, 0xff])), None);
        assert_eq!(parse(&report(&[0x86, 0, 0xdd, 1, 0, 1, 0, 7, 0, 0, 0, 0x0d, 0, 0xff, 0, 0x39])), None);
        // One part of a longer value.
        assert_eq!(parse(&report(&[0x86, 0, 0xdd, 1, 0, 2, 0, 7, 0, 0, 0, 0x0d, 0, 1, 0, 0x39])), None);
    }

    #[test]
    fn sidetone_levels() {
        // Off keeps the last level in the low bits: read as 01 and 03.
        for off in [0x00, 0x01, 0x03] {
            assert_eq!(sidetone(off), Sidetone::Off);
        }
        for level in [Sidetone::Off, Sidetone::Low, Sidetone::Mid, Sidetone::High] {
            assert_eq!(sidetone(sidetone_byte(level)), level);
        }
        assert_eq!([Sidetone::Low, Sidetone::Mid, Sidetone::High].map(sidetone_byte), [0x81, 0x82, 0x83]);
    }

    #[test]
    fn auto_off_times() {
        for minutes in AUTO_OFF_CHOICES {
            assert_eq!(auto_off_minutes(&auto_off_value(minutes)), Some(minutes));
        }
        assert_eq!(auto_off_value(30), [0x08, 0x87]);
        assert_eq!(auto_off_minutes(&[0x08]), None);
    }

    #[test]
    fn battery_values() {
        assert_eq!((battery(0x39), is_on(0x39)), (Some(57), false));
        assert_eq!((battery(0xe4), is_on(0xe4)), (Some(100), true));
        assert_eq!(battery(0x7f), None);
    }

    #[test]
    fn the_wheel_on_the_810s_scale() {
        assert_eq!(dial(0x80), 16);
        assert_eq!(dial(0x80 + 50), 8);
        assert_eq!(dial(0x80 + 100), 0);
        assert_eq!(dial(0xff), 0);
        assert_eq!(dial(0x00), 8);
    }
}
