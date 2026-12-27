//! A simulated Quantum 650, which speaks [`crate::envelope`] instead of the
//! 810's reports. Answers and timing follow what a real one did: a write is
//! acknowledged, then announced, even when it changes nothing.

use crate::envelope::{self, key, GET, NOTIFY, SET};
use crate::hidraw::Transport;
use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

/// How long a real 650 takes to answer, roughly.
const ANSWER_AFTER: Duration = Duration::from_millis(5);

pub(crate) struct EnvelopeSim {
    values: Mutex<BTreeMap<u16, Vec<u8>>>,
    reports_tx: Sender<Vec<u8>>,
    reports_rx: Mutex<Receiver<Vec<u8>>>,
}

fn reply(command: u8, key: u16, value: &[u8]) -> Vec<u8> {
    let mut r = vec![envelope::REPLY, 0, 0xDD, command, 0, 1, 0];
    r.extend_from_slice(&(6 + value.len() as u16).to_le_bytes());
    r.extend_from_slice(&[0, 0]);
    r.extend_from_slice(&key.to_le_bytes());
    r.extend_from_slice(&(value.len() as u16).to_le_bytes());
    r.extend_from_slice(value);
    r.resize(64, 0);
    r
}

impl EnvelopeSim {
    pub fn new(connected: bool) -> Self {
        let (reports_tx, reports_rx) = mpsc::channel();
        let mut values = BTreeMap::from([
            (key::LINK, vec![if connected { 0xFF } else { 0x7F }]),
            (key::FIRMWARE, vec![25, 30, 12]),
        ]);
        if connected {
            values.extend([
                (key::BATTERY, vec![80]),
                (key::BLUETOOTH, vec![0x7F]),
                (key::AUTO_OFF, envelope::auto_off_value(30).to_vec()),
                (key::BALANCE, vec![0x80 + 50]),
                (key::SIDETONE, vec![0x01]),
                (key::MIC_PRESENT, vec![0xFF]),
                (key::MIC_MUTE, vec![0x7F]),
            ]);
        }
        Self { values: Mutex::new(values), reports_tx, reports_rx: Mutex::new(reports_rx) }
    }

    fn push(&self, report: Vec<u8>) {
        let _ = self.reports_tx.send(report);
    }

    /// As if the user had pressed a button on the headset.
    #[cfg(test)]
    pub fn announce(&self, key: u16, value: &[u8]) {
        self.values.lock().unwrap().insert(key, value.to_vec());
        self.announce_late(key, value);
    }

    /// An announcement of a value that is out of date by now.
    #[cfg(test)]
    pub fn announce_late(&self, key: u16, value: &[u8]) {
        self.push(reply(NOTIFY, key, value));
    }
}

impl Transport for EnvelopeSim {
    fn get_feature(&self, report_id: u8, _len: usize) -> io::Result<Vec<u8>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, format!("report 0x{report_id:02X} isn't one this device has")))
    }

    fn get_feature_debug(&self, report_id: u8, len: usize) -> io::Result<(i32, Vec<u8>)> {
        self.get_feature(report_id, len).map(|v| (v.len() as i32, v))
    }

    fn set_feature(&self, report: &[u8]) -> io::Result<()> {
        if report.first() != Some(&envelope::REQUEST) || report.len() != 64 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "not a request"));
        }
        std::thread::sleep(ANSWER_AFTER);
        let key = u16::from_le_bytes([report[9], report[10]]);
        let mut values = self.values.lock().unwrap();
        // With the headset off the dongle only answers for itself.
        let off = values.get(&key::LINK).is_some_and(|v| !envelope::is_on(v[0]));
        match report[3] {
            GET => match values.get(&key) {
                Some(value) => self.push(reply(GET, key, value)),
                None if off => {}
                None => self.push(reply(GET, 0, &key.to_le_bytes())),
            },
            SET if !off && values.contains_key(&key) => {
                let len = report[11] as usize;
                let mut value = report[13..13 + len].to_vec();
                match key {
                    // Reads back as ff or 7f, whatever was written.
                    key::MIC_MUTE => value = vec![if envelope::is_on(value[0]) { 0xFF } else { 0x7F }],
                    // Off keeps the level it had.
                    key::SIDETONE if value[0] == 0 => value = vec![values[&key][0] & 0x7F],
                    _ => {}
                }
                values.insert(key, value.clone());
                self.push(vec![envelope::REPLY, 0, 0xDD, SET, 0, 1, 0, 2, 0, 0, 0]);
                self.push(reply(NOTIFY, key, &value));
            }
            _ => {}
        }
        Ok(())
    }

    fn read_report(&self) -> io::Result<Vec<u8>> {
        self.reports_rx.lock().unwrap().recv().map_err(|_| closed())
    }

    fn read_report_timeout(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        match self.reports_rx.lock().unwrap().recv_timeout(timeout) {
            Ok(data) => Ok(Some(data)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(closed()),
        }
    }
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "simulated dongle closed")
}
