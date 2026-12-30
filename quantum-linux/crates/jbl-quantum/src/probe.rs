//! Read-only compatibility probing.
//!
//! This crate is verified against two products only (see [`Headset::supports`]).
//! Other models from the same vendor may share the protocol, may share part of
//! it, or may not share it at all, and there is no way to know without trying.
//! [`probe`](Headset::probe_node) is the safe way to try: it sends nothing but
//! `GET_REPORT` reads of reports this crate already knows, never a write, and
//! reports what answered and whether the answer looked plausible. Its text is
//! meant to be pasted into an issue, so a model's support can be built up from
//! real reports.

use crate::hidraw::{self, Hidraw, HidrawNode, Transport};
use crate::protocol::feature;
use crate::{envelope, Anc, Headset, Sidetone};
use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, Instant};

const ENVELOPE_PROBE_TIMEOUT: Duration = Duration::from_millis(400);

/// One read, and what came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// What the report is, e.g. `battery`.
    pub name: &'static str,
    pub report: u8,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The device answered. `plausible` says whether the value makes sense for
    /// what the report is supposed to hold; `shown` is how to display it.
    Answered { bytes: Vec<u8>, plausible: bool, shown: String },
    /// No answer, or an error.
    Failed(String),
}

impl Reading {
    pub fn answered(&self) -> bool {
        matches!(self.outcome, Outcome::Answered { .. })
    }

    pub fn plausible(&self) -> bool {
        matches!(self.outcome, Outcome::Answered { plausible: true, .. })
    }
}

/// Everything one probe of one device node found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub vendor_id: u16,
    pub product_id: u16,
    pub name: String,
    pub path: String,
    /// Why the node could not be opened, if it could not.
    pub open_error: Option<String>,
    /// Feature report IDs declared by the device's HID report descriptor, if
    /// readable from sysfs.
    pub feature_ids: Option<BTreeSet<u8>>,
    pub readings: Vec<Reading>,
}

impl ProbeReport {
    /// How many reads answered at all.
    pub fn answered(&self) -> usize {
        self.readings.iter().filter(|r| r.answered()).count()
    }

    /// How many answered with a value that made sense.
    pub fn plausible(&self) -> usize {
        self.readings.iter().filter(|r| r.plausible()).count()
    }

    /// `0ecb:203e`.
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor_id, self.product_id)
    }
}

impl fmt::Display for ProbeReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "QuantumEngine compatibility report (jbl-quantum {})", env!("CARGO_PKG_VERSION"))?;
        writeln!(f, "Device:   {} \"{}\" at {}", self.id(), self.name, self.path)?;
        match crate::models::lookup(self.vendor_id, self.product_id) {
            Some(m) => writeln!(f, "Model:    JBL {} ({}, {})", m.name, m.family.label().to_lowercase(), m.kind().as_str())?,
            None => writeln!(f, "Model:    not in QuantumEngine's list of models")?,
        }
        writeln!(
            f,
            "Verified: no (this library is only verified on the JBL Quantum 810 and 650 Wireless)"
        )?;
        if let Some(ids) = &self.feature_ids {
            if ids.is_empty() {
                writeln!(f, "Features: none declared in report descriptor")?;
            } else {
                let list = ids.iter().map(|id| format!("0x{id:02X}")).collect::<Vec<_>>().join(", ");
                writeln!(f, "Features: {list}")?;
            }
            if ids.contains(&envelope::REQUEST) {
                writeln!(
                    f,
                    "Protocol: declares 0x{:02X}, likely the envelope protocol (0x{:02X}/0x{:02X}, like the Quantum 650); not queried here because envelope reads send SET_REPORT",
                    envelope::REQUEST,
                    envelope::REQUEST,
                    envelope::REPLY
                )?;
            }
        }
        if let Some(e) = &self.open_error {
            return writeln!(f, "Could not open the device: {e}");
        }
        writeln!(f, "Reads only; nothing was written to the device.")?;
        for r in &self.readings {
            match &r.outcome {
                Outcome::Answered { shown, plausible, .. } => writeln!(
                    f,
                    "  0x{:02X} {:<12} answered   {:<18} {}",
                    r.report,
                    r.name,
                    shown,
                    if *plausible { "plausible" } else { "unexpected value" }
                )?,
                Outcome::Failed(why) => writeln!(f, "  0x{:02X} {:<12} no answer  {}", r.report, r.name, why)?,
            }
        }
        writeln!(
            f,
            "Summary: {} of {} reads answered, {} plausible.",
            self.answered(),
            self.readings.len(),
            self.plausible()
        )
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn printable(bytes: &[u8]) -> bool {
    let text: Vec<u8> = bytes.iter().copied().take_while(|b| *b != 0).collect();
    !text.is_empty() && text.iter().all(|b| (0x20..0x7f).contains(b))
}

/// A one-byte read and a test of its value.
fn byte_read(
    hid: &dyn Transport,
    name: &'static str,
    report: u8,
    sensible: impl Fn(u8) -> bool,
    describe: impl Fn(u8) -> String,
) -> Reading {
    let outcome = match hid.get_feature(report, 1) {
        Ok(bytes) => match bytes.first().copied() {
            Some(b) => Outcome::Answered { plausible: sensible(b), shown: describe(b), bytes },
            None => Outcome::Failed("empty answer".into()),
        },
        Err(e) => Outcome::Failed(e.to_string()),
    };
    Reading { name, report, outcome }
}

/// A multi-byte read and a test of its bytes.
fn bytes_read(
    hid: &dyn Transport,
    name: &'static str,
    report: u8,
    len: usize,
    sensible: impl Fn(&[u8]) -> bool,
) -> Reading {
    let outcome = match hid.get_feature(report, len) {
        Ok(bytes) => Outcome::Answered { plausible: sensible(&bytes), shown: hex(&bytes), bytes },
        Err(e) => Outcome::Failed(e.to_string()),
    };
    Reading { name, report, outcome }
}

/// One Quantum 650-style envelope (`0x88`/`0x86`) `GET` read and its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeReading {
    pub name: &'static str,
    pub key: u16,
    pub outcome: EnvelopeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeOutcome {
    /// The device answered with a value.
    Answered { bytes: Vec<u8>, plausible: bool, shown: String },
    /// The device answered that it has no such setting (`key == 0`).
    Unsupported,
    /// The device refused the read (`REFUSED` status bit).
    Refused,
    /// Timed out, skipped while off, or transport error.
    Failed(String),
}

impl EnvelopeReading {
    pub fn answered(&self) -> bool {
        matches!(self.outcome, EnvelopeOutcome::Answered { .. })
    }

    pub fn plausible(&self) -> bool {
        matches!(self.outcome, EnvelopeOutcome::Answered { plausible: true, .. })
    }
}

/// Results of running read-only `envelope::GET` queries on a `0x88` interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeProbeReport {
    pub vendor_id: u16,
    pub product_id: u16,
    pub name: String,
    pub path: String,
    pub open_error: Option<String>,
    pub skipped_reason: Option<String>,
    pub readings: Vec<EnvelopeReading>,
}

impl EnvelopeProbeReport {
    pub fn answered(&self) -> usize {
        self.readings.iter().filter(|r| r.answered()).count()
    }

    pub fn plausible(&self) -> usize {
        self.readings.iter().filter(|r| r.plausible()).count()
    }

    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor_id, self.product_id)
    }
}

impl fmt::Display for EnvelopeProbeReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "QuantumEngine envelope probe (jbl-quantum {})", env!("CARGO_PKG_VERSION"))?;
        writeln!(f, "Device:   {} \"{}\" at {}", self.id(), self.name, self.path)?;
        if let Some(why) = &self.skipped_reason {
            return writeln!(f, "Skipped:  {why}");
        }
        if let Some(e) = &self.open_error {
            return writeln!(f, "Could not open the device: {e}");
        }
        writeln!(f, "Envelope GET queries only (0x88/0x86); no settings were changed.")?;
        for r in &self.readings {
            match &r.outcome {
                EnvelopeOutcome::Answered { shown, plausible, .. } => writeln!(
                    f,
                    "  0x{:04X} {:<12} answered     {:<22} {}",
                    r.key,
                    r.name,
                    shown,
                    if *plausible { "plausible" } else { "unexpected value" }
                )?,
                EnvelopeOutcome::Unsupported => {
                    writeln!(f, "  0x{:04X} {:<12} unsupported  not on this device", r.key, r.name)?
                }
                EnvelopeOutcome::Refused => writeln!(f, "  0x{:04X} {:<12} refused      headset refused read", r.key, r.name)?,
                EnvelopeOutcome::Failed(why) => writeln!(f, "  0x{:04X} {:<12} no answer    {}", r.key, r.name, why)?,
            }
        }
        writeln!(
            f,
            "Summary: {} of {} envelope GET reads answered, {} plausible.",
            self.answered(),
            self.readings.len(),
            self.plausible()
        )
    }
}

fn envelope_get(hid: &dyn Transport, key: u16) -> Result<Vec<u8>, EnvelopeOutcome> {
    hid.set_feature(&envelope::get(key)).map_err(|e| EnvelopeOutcome::Failed(e.to_string()))?;
    let deadline = Instant::now() + ENVELOPE_PROBE_TIMEOUT;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Some(report) = hid.read_report_timeout(left).map_err(|e| EnvelopeOutcome::Failed(e.to_string()))? else {
            break;
        };
        match envelope::parse(&report) {
            Some(m) if m.command == envelope::GET && m.key == key => {
                if m.refused {
                    return Err(EnvelopeOutcome::Refused);
                }
                if m.value.is_empty() {
                    return Err(EnvelopeOutcome::Failed("empty answer".into()));
                }
                return Ok(m.value);
            }
            Some(m) if m.command == envelope::GET && m.denies(key) => {
                return Err(EnvelopeOutcome::Unsupported);
            }
            // Ignore unrelated announcements or answers while probing.
            _ => {}
        }
    }
    Err(EnvelopeOutcome::Failed("timed out".into()))
}

fn envelope_read(
    hid: &dyn Transport,
    name: &'static str,
    key: u16,
    decode: impl Fn(&[u8]) -> (bool, String),
) -> EnvelopeReading {
    let outcome = match envelope_get(hid, key) {
        Ok(bytes) => {
            let (plausible, shown) = decode(&bytes);
            EnvelopeOutcome::Answered { bytes, plausible, shown }
        }
        Err(err) => err,
    };
    EnvelopeReading { name, key, outcome }
}

fn probe_envelope_reads(hid: &dyn Transport) -> Vec<EnvelopeReading> {
    use envelope::key;
    let link = envelope_read(hid, "link", key::LINK, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({})", if envelope::is_on(raw) { "on" } else { "off" }))
    });
    let headset_on = !matches!(
        &link.outcome,
        EnvelopeOutcome::Answered { bytes, .. } if bytes.first().is_some_and(|b| !envelope::is_on(*b))
    );
    let firmware = envelope_read(hid, "firmware", key::FIRMWARE, |b| {
        if b.len() >= 3 && b.len() % 3 == 0 {
            let text = b.as_chunks::<3>().0.iter().map(|c| format!("{}.{}.{}", c[0], c[1], c[2])).collect::<Vec<_>>().join(", ");
            (true, format!("{} ({text})", hex(b)))
        } else {
            (false, hex(b))
        }
    });
    let mut readings = vec![link, firmware];
    let rest: [(&'static str, u16); 7] = [
        ("battery", key::BATTERY),
        ("sidetone", key::SIDETONE),
        ("mic present", key::MIC_PRESENT),
        ("mic mute", key::MIC_MUTE),
        ("dial", key::BALANCE),
        ("auto-off", key::AUTO_OFF),
        ("bluetooth", key::BLUETOOTH),
    ];
    if !headset_on {
        for (name, key) in rest {
            readings.push(EnvelopeReading {
                name,
                key,
                outcome: EnvelopeOutcome::Failed("skipped (headset is off)".into()),
            });
        }
        return readings;
    }
    readings.push(envelope_read(hid, "battery", key::BATTERY, |b| {
        let raw = b[0];
        match envelope::battery(raw) {
            Some(pct) => {
                let state = if envelope::is_on(raw) { ", charging" } else { "" };
                (true, format!("{raw:02x} ({pct}%{state})"))
            }
            None => (false, hex(b)),
        }
    }));
    readings.push(envelope_read(hid, "sidetone", key::SIDETONE, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({})", envelope::sidetone(raw).as_str()))
    }));
    readings.push(envelope_read(hid, "mic present", key::MIC_PRESENT, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({})", if envelope::is_on(raw) { "yes" } else { "no" }))
    }));
    readings.push(envelope_read(hid, "mic mute", key::MIC_MUTE, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({})", if envelope::is_on(raw) { "muted" } else { "unmuted" }))
    }));
    readings.push(envelope_read(hid, "dial", key::BALANCE, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({}/16)", envelope::dial(raw)))
    }));
    readings.push(envelope_read(hid, "auto-off", key::AUTO_OFF, |b| match envelope::auto_off_minutes(b) {
        Some(0) => (true, format!("{} (never)", hex(b))),
        Some(mins) => (true, format!("{} ({mins} min)", hex(b))),
        None => (false, hex(b)),
    }));
    readings.push(envelope_read(hid, "bluetooth", key::BLUETOOTH, |b| {
        let raw = b[0];
        (true, format!("{raw:02x} ({})", if envelope::is_on(raw) { "on" } else { "off" }))
    }));
    readings
}

impl Headset {
    /// Reads, and only reads, the reports this crate knows, from `node`.
    ///
    /// Never writes. Each read is a plain `GET_REPORT` of a report the 810
    /// answers; the battery read makes the 810 emit a battery event, which is
    /// harmless. Safe to call on a model that has not been verified.
    pub fn probe_node(node: &HidrawNode) -> ProbeReport {
        let mut report = ProbeReport {
            vendor_id: node.vendor_id,
            product_id: node.product_id,
            name: node.name.clone(),
            path: node.path.display().to_string(),
            open_error: None,
            feature_ids: hidraw::node_feature_ids(node),
            readings: Vec::new(),
        };
        match Hidraw::open(&node.path) {
            Ok(hid) => report.readings = probe_reads(&hid),
            Err(e) => report.open_error = Some(e.to_string()),
        }
        report
    }

    /// The same reads, on an already open headset.
    pub fn probe(&self) -> Vec<Reading> {
        probe_reads(self.hid.as_ref())
    }

    /// Sends only `envelope::GET` queries to a node whose descriptor declares
    /// `0x88` (no settings are changed, and maintenance reports are never
    /// touched). Nodes without `0x88` are skipped without opening them.
    pub fn probe_envelope_node(node: &HidrawNode) -> EnvelopeProbeReport {
        let mut report = EnvelopeProbeReport {
            vendor_id: node.vendor_id,
            product_id: node.product_id,
            name: node.name.clone(),
            path: node.path.display().to_string(),
            open_error: None,
            skipped_reason: None,
            readings: Vec::new(),
        };
        if !hidraw::declares_feature(node, envelope::REQUEST) {
            report.skipped_reason = Some(format!("report 0x{:02X} isn't listed in its report descriptor", envelope::REQUEST));
            return report;
        }
        match Hidraw::open(&node.path) {
            Ok(hid) => report.readings = probe_envelope_reads(&hid),
            Err(e) => report.open_error = Some(e.to_string()),
        }
        report
    }

    /// The same envelope `GET` queries on an already open headset.
    pub fn probe_envelope(&self) -> Vec<EnvelopeReading> {
        probe_envelope_reads(self.hid.as_ref())
    }

    /// Whether this is the model's control interface; see
    /// [`is_control_interface`]. Only reads are made.
    pub fn speaks_protocol(&self) -> bool {
        if self.is_envelope() {
            return true;
        }
        is_control_interface(&self.probe(), self.is_wired())
    }
}

/// Whether one interface's readings make it this protocol's control
/// interface: it answers the headset-link read, or, on a wired model, which
/// has no link (the Quantum 400 never answers it), the sidetone or lights
/// read.
pub fn is_control_interface(readings: &[Reading], wired: bool) -> bool {
    let answers = |report| readings.iter().any(|r| r.report == report && r.plausible());
    answers(feature::CONNECTION) || (wired && (answers(feature::SIDETONE_MIRROR) || answers(feature::LIGHTS_MIRROR)))
}

fn probe_reads(hid: &dyn Transport) -> Vec<Reading> {
    vec![
        byte_read(hid, "link", feature::CONNECTION, |b| b <= 1, |b| format!("{b:02x}")),
        byte_read(hid, "battery", feature::BATTERY, |b| b <= 100, |b| format!("{b:02x} ({b}%)")),
        byte_read(hid, "noise ctl", feature::ANC_MIRROR, |b| Anc::from_byte(b).is_some(), |b| format!("{b:02x}")),
        byte_read(hid, "sidetone", feature::SIDETONE_MIRROR, |b| Sidetone::from_byte(b).is_some(), |b| format!("{b:02x}")),
        byte_read(hid, "mic", feature::MIC_ACTIVE, |b| b <= 1, |b| format!("{b:02x}")),
        byte_read(hid, "dial", feature::DIAL, |b| b <= 16, |b| format!("{b:02x} ({b}/16)")),
        byte_read(hid, "lights", feature::LIGHTS_MIRROR, |b| b <= 1, |b| format!("{b:02x}")),
        bytes_read(hid, "serial", feature::SERIAL, 16, printable),
        // Three bytes per version: the 810 reports four (headset and dongle
        // parts), a wired Quantum 400 just one.
        bytes_read(hid, "firmware", feature::FIRMWARE, 12, |b| !b.is_empty() && b.len() % 3 == 0),
        bytes_read(hid, "host name", feature::DEVICE_NAME, 63, |b| b.first().is_some_and(|n| *n as usize <= 61)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_simulated_headset_probes_clean() {
        let h = Headset::open_simulated();
        let reads = h.probe();
        assert_eq!(reads.len(), 10);
        // The simulator doesn't model every report, but what it answers is plausible.
        assert!(reads.iter().filter(|r| r.answered()).all(|r| r.plausible() || r.report == feature::DEVICE_NAME));
        assert!(reads.iter().any(|r| r.report == feature::CONNECTION && r.plausible()));
    }

    #[test]
    fn a_wired_model_is_recognised_without_a_link() {
        // What a Quantum 400 answers (issue #4): no link, but sidetone and lights.
        let read = |report, ok: bool| Reading {
            name: "",
            report,
            outcome: if ok {
                Outcome::Answered { bytes: vec![0], plausible: true, shown: String::new() }
            } else {
                Outcome::Failed("did not answer".into())
            },
        };
        let q400 = [read(feature::CONNECTION, false), read(feature::SIDETONE_MIRROR, true), read(feature::LIGHTS_MIRROR, true)];
        assert!(is_control_interface(&q400, true));
        assert!(!is_control_interface(&q400, false), "a wireless model still needs its link");
        let other_interface = [read(feature::CONNECTION, false), read(feature::SIDETONE_MIRROR, false)];
        assert!(!is_control_interface(&other_interface, true));
    }

    #[test]
    fn the_report_reads_as_text_for_an_issue() {
        let report = ProbeReport {
            vendor_id: 0x0ecb,
            product_id: 0x203e,
            name: "Test".into(),
            path: "/dev/hidraw9".into(),
            open_error: None,
            feature_ids: Some([envelope::REQUEST].into_iter().collect()),
            readings: vec![
                Reading {
                    name: "battery",
                    report: feature::BATTERY,
                    outcome: Outcome::Answered { bytes: vec![75], plausible: true, shown: "4b (75%)".into() },
                },
                Reading { name: "dial", report: feature::DIAL, outcome: Outcome::Failed("did not answer".into()) },
            ],
        };
        let text = report.to_string();
        assert!(text.contains("0ecb:203e"));
        assert!(text.contains("Model:    JBL Quantum 800 (wireless flagship, headset)"), "{text}");
        assert!(text.contains("Features: 0x88"), "{text}");
        assert!(text.contains("likely the envelope protocol"), "{text}");
        assert!(text.contains("Verified: no"));
        assert!(text.contains("nothing was written"));
        assert!(text.contains("1 of 2 reads answered, 1 plausible"));
        assert_eq!(report.id(), "0ecb:203e");
    }

    #[test]
    fn a_node_that_cannot_be_opened_says_why() {
        let node = HidrawNode {
            path: "/dev/does-not-exist".into(),
            vendor_id: 0x0ecb,
            product_id: 0x203e,
            name: "x".into(),
        };
        let report = Headset::probe_node(&node);
        assert!(report.open_error.is_some());
        assert!(report.readings.is_empty());
        assert!(report.to_string().contains("Could not open"));
    }

    #[test]
    fn an_envelope_interface_speaks_protocol() {
        let h = Headset::open_simulated_650();
        assert!(h.speaks_protocol());
    }

    #[test]
    fn the_simulated_650_envelope_probes_clean() {
        let h = Headset::open_simulated_650();
        let reads = h.probe_envelope();
        assert_eq!(reads.len(), 9);
        assert!(reads.iter().all(|r| r.plausible()), "{reads:?}");
    }

    #[test]
    fn envelope_probe_skips_when_headset_is_off() {
        let h = Headset::simulated_650(crate::sim_envelope::EnvelopeSim::new(false));
        let reads = h.probe_envelope();
        assert_eq!(reads.len(), 9);
        assert!(reads[0].plausible()); // link (off)
        assert!(reads[1].plausible()); // firmware
        assert!(reads[2..].iter().all(|r| matches!(&r.outcome, EnvelopeOutcome::Failed(s) if s.contains("headset is off"))));
    }

    #[test]
    fn envelope_probe_skips_nodes_without_0x88() {
        let node = HidrawNode {
            path: "/dev/does-not-exist".into(),
            vendor_id: 0x0ecb,
            product_id: 0x2069,
            name: "810".into(),
        };
        let report = Headset::probe_envelope_node(&node);
        assert!(report.skipped_reason.is_some());
        assert!(report.open_error.is_none());
        assert!(report.to_string().contains("Skipped:"));
    }
}
