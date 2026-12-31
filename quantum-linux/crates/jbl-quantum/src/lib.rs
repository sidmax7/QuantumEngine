//! Control a JBL Quantum 810 Wireless or Quantum 650 Wireless headset over its
//! vendor HID interface.
//!
//! ```no_run
//! # fn main() -> Result<(), jbl_quantum::Error> {
//! use jbl_quantum::{Anc, Headset, CONFIRM_TIMEOUT};
//!
//! let headset = Headset::open_first()?;
//! println!("{}%", headset.battery()?);
//! let mode = headset.set_anc_confirmed(Anc::TalkThru, CONFIRM_TIMEOUT)?;
//! println!("ANC is now {}", mode.as_str());
//! # Ok(())
//! # }
//! ```
//!
//! Tested against a Quantum 810 Wireless (`0ecb:2069`) on firmware 0.7.2 /
//! 0.8.2 and a Quantum 650 Wireless (`0ecb:2125`) on firmware 25.30.12. The
//! two speak different protocols (see [`protocol`] and [`envelope`]); this
//! type hides which. Other Quantum models are not verified: they may or may
//! not share either, and guessing is how headsets get bricked. To find out safely,
//! [`Headset::discover_unverified`] lists them and [`Headset::probe_node`]
//! makes read-only requests and reports what answered.
//!
//! # Writing settings
//!
//! Each setting has two setters:
//!
//! * `set_*` writes and returns immediately. Use it from an event loop that
//!   will see the outcome as an [`Event`].
//! * `set_*_confirmed` writes and waits until the device reports the new
//!   state, returning it. Use it from one-shot tools.
//!
//! Settings do not all settle the same way (all measured on the device):
//!
//! | setting  | readable mirror after a write | event after a write |
//! |----------|-------------------------------|---------------------|
//! | ANC to Off | correct at once | ~470 ms later |
//! | ANC Off → On/TalkThru | correct at once | ~50–170 ms later |
//! | ANC On ↔ TalkThru | shows the target, then **Off**, then the target; settled after ~250–530 ms | once, at the end |
//! | ANC to its current value | unchanged | **none** |
//! | sidetone | correct at once | never — sidetone has no event |
//! | lights | correct at once | ~50 ms later, on **every** write, even a no-op |
//!
//! That is the 810. The 650 has no ANC or lights, and announces every write
//! with an event some 45 ms later.
//!
//! On↔TalkThru passes through Off because TalkThru is a separate audio path
//! (speakers off, ambient sound passed through), not a third ANC level: the
//! headset disengages one before engaging the other. So an immediate read-back
//! of ANC is not a reliable confirmation; the event is.
//!
//! # Events
//!
//! Physical controls (ANC button, dial, boom, mute button, lights hold) push
//! events on their own, and every open descriptor receives them. Some *reads*
//! also cause events:
//!
//! * reading the battery ([`Headset::battery`], [`Headset::status`]) always
//!   produces a [`Event::Battery`];
//! * reading the lights state ([`Headset::lights_on`]) can produce
//!   [`Event::Lights`], and does so almost every time when read rapidly.
//!
//! So never re-read a setting in response to its own event — for the battery
//! that is an endless loop. Use the event's value. A lights event produced by a
//! read carries the state at the time of that read and can arrive just after a
//! later write, so avoid reading the lights state around lighting writes.
//!
//! # Developing without the headset
//!
//! [`Headset::open_simulated`] returns a simulated headset that approximates
//! the settling and event behaviour above, so code built on this crate can be
//! developed and tested without the real dongle plugged in. Setting the
//! [`SIMULATE_ENV`] environment variable switches [`Headset::open_first`] to
//! it as well, which is convenient for manually trying out a client:
//! `QUANTUMENGINE_SIMULATE=1 cargo run`.

mod hidraw;
pub mod access;
pub mod envelope;
pub mod models;
pub mod probe;
pub mod protocol;
mod sim;
mod sim_envelope;

pub use envelope::AUTO_OFF_CHOICES;
pub use hidraw::HidrawNode;
pub use probe::{EnvelopeProbeReport, EnvelopeReading, ProbeReport, Reading};
pub use protocol::{Anc, Colour, Effect, Sidetone, Zone, MAX_SLOTS, PRODUCT_ID, VENDOR_ID};

use hidraw::Transport;
use protocol::feature;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A sensible timeout for the `set_*_confirmed` calls. The slowest transition
/// measured (ANC On ↔ TalkThru) completed within ~600 ms.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);

/// A lights write that gets no event within this long is sent again. Normal
/// latency measured 45–75 ms. A resend this long after a write is already
/// clear of the window in which the device ignores lights writes.
const LIGHTS_RESEND_AFTER: Duration = Duration::from_millis(250);

/// How long to wait for a Quantum 650's answer before asking once more. It
/// answers in about 30 ms.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(400);

/// Pause after the lights-off event before writing the lighting
/// configuration, to clear the window in which the device ignores writes.
const LIGHTS_SETTLE: Duration = Duration::from_millis(150);

/// Pause after every lighting packet. JBL's software waits 5 ms after each
/// one for the Quantum 810 and 20 ms for the Quantum 800, which drops
/// packets sent faster; 20 ms suits both.
const LIGHTING_PACKET_GAP: Duration = Duration::from_millis(20);

/// An animation cycle is ten segments; each key frame starts on one.
const SEGMENTS: usize = 10;

/// What one colour channel is sent as: the byte itself, the way JBL's own
/// presets send theirs (its orange for the Quantum 400 is 255, 127, 0), scaled
/// by `brightness` (0-100). Every channel is scaled by the same amount, so a
/// dimmed colour keeps its hue; the amount follows a gamma curve because half
/// the power looks nearly as bright as all of it.
///
/// Colours used to be converted from screen values to LED power first. That
/// crushed the weaker channel of any mixed colour (orange sent as red, a
/// violet logo as blue) and is gone (issue #4).
fn led_drive(channel: u8, brightness: u8) -> u8 {
    if brightness >= 100 {
        return channel;
    }
    let scale = (brightness as f32 / 100.0).powf(2.2);
    (channel as f32 * scale).round() as u8
}

/// The animation byte for a speed. The headset reads it as a period, so a
/// higher byte runs slower: speed 25-100 is sent as 100-25.
fn speed_byte(speed: u8) -> u8 {
    125 - speed.clamp(25, 100)
}

#[derive(Debug)]
pub enum Error {
    /// No matching headset dongle is plugged in.
    NotFound,
    /// The dongle is present but could not be opened. Usually the udev rule is
    /// missing — see `udev/70-jbl-quantum.rules`.
    Access(io::Error),
    /// The dongle is present but the headset is switched off or out of range.
    NotConnected,
    /// The device did not report the requested state in time.
    Timeout(String),
    Io(io::Error),
    /// The device returned a value this crate does not recognise.
    Protocol(String),
    /// A caller passed something the device cannot represent.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "no supported JBL Quantum headset found"),
            Self::Access(e) => write!(
                f,
                "cannot access the dongle: {e}\n\
                 install the udev rule and replug it (see udev/70-jbl-quantum.rules)"
            ),
            Self::NotConnected => write!(
                f,
                "the dongle is connected but the headset is not (switched off or out of range)"
            ),
            Self::Timeout(m) => write!(f, "timed out: {m}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Protocol(m) => write!(f, "unexpected value from device: {m}"),
            Self::Invalid(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::PermissionDenied => Self::Access(e),
            _ => Self::Io(e),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// Everything readable in one shot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub connected: bool,
    pub battery_percent: u8,
    pub anc: Anc,
    pub sidetone: Sidetone,
    pub mic_active: bool,
    /// Game/chat dial, 0 = full chat, 8 = centre, 16 = full game.
    pub dial: u8,
    pub lights_on: bool,
    pub serial: String,
    /// Four `major.minor.patch` triplets. Which component each belongs to is
    /// not established.
    pub firmware: Vec<String>,
    /// The name the headset has for the paired host.
    pub device_name: String,
}

/// Lighting for one zone, for [`Headset::set_lighting_zones`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneLighting {
    pub zone: Zone,
    /// 0-100. The device has no brightness setting, so this dims the colours
    /// themselves before they are sent. Only [`Effect::SOLID`] shows it: the
    /// animations run at full brightness, so they are sent undimmed.
    pub brightness: u8,
    /// How fast the animation runs, 0-100, higher being faster. JBL's
    /// software offers 25, 50, 75 and 100; anything below 25 runs as 25.
    pub speed: u8,
    /// 1..=[`MAX_SLOTS`] colours, sent as their bytes.
    pub palette: Vec<Colour>,
    pub effect: Effect,
}

/// An open connection to the headset dongle, real or simulated.
pub struct Headset {
    hid: Box<dyn Transport>,
    /// Events that arrived while a `set_*_confirmed` call was waiting for
    /// something else. Handed out by `next_event*` before new ones.
    pending: Mutex<VecDeque<Event>>,
    simulated: bool,
    product_id: u16,
    /// The catalogue entry for the dongle's model, if it is listed.
    model: Option<&'static models::Model>,
    /// Whether this device speaks the 650's envelope protocol (0x88/0x86):
    /// either listed in [`envelope::PRODUCT_IDS`], or its report descriptor
    /// declares 0x88 without the 810's 0x68 link report.
    envelope: bool,
    /// The serial number the dongle gave over USB, for a model with no report
    /// for it.
    usb_serial: String,
}

/// The environment variable that switches [`Headset::open_first`] to a
/// simulated headset instead of discovering real hardware. Any value works,
/// except `off`, which simulates the dongle being plugged in but the headset
/// itself being switched off — see [`Headset::open_simulated_disconnected`] —
/// and `650`, which simulates a Quantum 650 instead of an 810.
pub const SIMULATE_ENV: &str = "QUANTUMENGINE_SIMULATE";

impl Headset {
    /// Whether this crate controls `product` (from [`VENDOR_ID`]) without the
    /// user having to opt in: a Quantum 810 or 650.
    pub fn supports(product: u16) -> bool {
        product == PRODUCT_ID || envelope::PRODUCT_IDS.contains(&product)
    }

    /// List every dongle, or headset on a cable, that can be controlled.
    pub fn discover() -> Result<Vec<HidrawNode>> {
        let mut found = hidraw::discover(VENDOR_ID, PRODUCT_ID)?;
        for product in envelope::PRODUCT_IDS {
            // The 650's dongle drops its control interface while the headset
            // is on the cable, so what counts is the interface, not the ID.
            found.extend(
                hidraw::discover(VENDOR_ID, product)?
                    .into_iter()
                    .filter(|node| hidraw::declares_feature(node, envelope::REQUEST)),
            );
        }
        Ok(found)
    }

    /// Dongles from the same vendor that this crate has not been verified
    /// against (a different product ID). They are listed, never opened for
    /// control: see [`probe`] for how a user finds out whether one works.
    pub fn discover_unverified() -> Result<Vec<HidrawNode>> {
        Ok(hidraw::discover_vendor(VENDOR_ID)?
            .into_iter()
            .filter(|n| !Self::supports(n.product_id))
            .collect())
    }

    /// Open the first dongle found, or a simulated headset if
    /// [`SIMULATE_ENV`] is set — handy for development and manual testing
    /// without the real hardware plugged in.
    pub fn open_first() -> Result<Self> {
        if let Ok(mode) = std::env::var(SIMULATE_ENV) {
            return Ok(match mode.to_ascii_lowercase().as_str() {
                "off" => Self::open_simulated_disconnected(),
                "650" => Self::open_simulated_650(),
                _ => Self::open_simulated(),
            });
        }
        let node = Self::discover()?.into_iter().next().ok_or(Error::NotFound)?;
        Self::open(&node)
    }

    pub fn open(node: &HidrawNode) -> Result<Self> {
        let hid = Box::new(hidraw::Hidraw::open(&node.path)?);
        let ids = hidraw::node_feature_ids(node);
        let envelope = Self::selects_envelope(node.product_id, ids.as_ref());
        Ok(Self {
            model: models::lookup(node.vendor_id, node.product_id),
            envelope,
            usb_serial: hidraw::usb_serial(node),
            ..Self::over(hid, node.product_id)
        })
    }

    fn over(hid: Box<dyn Transport>, product_id: u16) -> Self {
        Self {
            hid,
            pending: Mutex::new(VecDeque::new()),
            simulated: false,
            product_id,
            model: None,
            envelope: false,
            usb_serial: String::new(),
        }
    }

    /// A simulated headset that behaves as though connected, for tests and
    /// development without hardware. See the `sim` module docs for how
    /// closely it matches the real device.
    pub fn open_simulated() -> Self {
        Self { simulated: true, ..Self::over(Box::new(sim::SimTransport::new()), PRODUCT_ID) }
    }

    /// Like [`Headset::open_simulated`], but the simulated headset reads as
    /// switched off — for testing the "dongle present, headset off" path.
    pub fn open_simulated_disconnected() -> Self {
        Self { simulated: true, ..Self::over(Box::new(sim::SimTransport::new_disconnected()), PRODUCT_ID) }
    }

    /// A simulated Quantum 650 Wireless, which has no ANC or lights but can
    /// mute its microphone and switch itself off.
    pub fn open_simulated_650() -> Self {
        Self::simulated_650(sim_envelope::EnvelopeSim::new(true))
    }

    pub(crate) fn simulated_650(sim: impl Transport + 'static) -> Self {
        let product = 0x2125;
        Self {
            simulated: true,
            model: models::lookup(VENDOR_ID, product),
            envelope: true,
            usb_serial: "SIM0650-0000000".into(),
            ..Self::over(Box::new(sim), product)
        }
    }

    /// Whether this is a simulated headset rather than real hardware.
    pub fn is_simulated(&self) -> bool {
        self.simulated
    }

    /// `vendor:product`, e.g. `0ecb:2069`.
    pub fn id(&self) -> String {
        format!("{VENDOR_ID:04x}:{:04x}", self.product_id)
    }

    /// Decides whether `product_id` uses [`envelope`] rather than the 810's
    /// regular reports. Models stay on the 810's reports by default (so
    /// variants like 910P/910X keep using 810 bytes); envelope is selected
    /// only for verified [`envelope::PRODUCT_IDS`] or when the descriptor
    /// itself declares `0x88` without the 810's `0x68` link report.
    fn selects_envelope(product_id: u16, feature_ids: Option<&std::collections::BTreeSet<u8>>) -> bool {
        envelope::PRODUCT_IDS.contains(&product_id)
            || feature_ids.is_some_and(|ids| ids.contains(&envelope::REQUEST) && !ids.contains(&feature::CONNECTION))
    }

    /// Whether this model speaks [`envelope`] rather than the 810's reports.
    fn is_envelope(&self) -> bool {
        self.envelope
    }

    /// Whether the microphone can be muted from here, and the time before the
    /// headset switches itself off be set. The 810 has neither.
    pub fn has_mic_mute(&self) -> bool {
        self.is_envelope()
    }

    /// Whether game and chat share one sound output, so that the dial only
    /// reports where it is and mixing the two is up to the PC. An 810 has an
    /// output for each and mixes them itself.
    pub fn single_output(&self) -> bool {
        self.is_envelope()
    }

    /// The waits before switching off the headset offers, in minutes (0 is
    /// never), or nothing when it has no such setting.
    pub fn auto_off_choices(&self) -> &'static [u16] {
        if self.is_envelope() { &AUTO_OFF_CHOICES } else { &[] }
    }

    /// The catalogue entry for this dongle's model, if it is listed.
    pub fn model(&self) -> Option<&'static models::Model> {
        self.model
    }

    /// Whether this is a USB-wired model, which has no wireless link,
    /// battery or noise control to read.
    pub fn is_wired(&self) -> bool {
        self.model.is_some_and(|m| m.family == models::Family::Wired)
    }

    /// Whether the catalogue says this model lacks `feature` outright (see
    /// [`models::Status::Absent`]), so nothing should ask the device for it.
    /// An unlisted or simulated model is not known to lack anything.
    pub fn lacks(&self, feature: models::Feature) -> bool {
        self.model
            .and_then(|m| m.features)
            .is_some_and(|f| f.get(feature).status == models::Status::Absent)
    }

    /// Raw `GET_REPORT(Feature)`, for diagnostics and for reports this crate
    /// does not model. Returns the payload without the report-ID byte, and
    /// fails if the report does not answer.
    pub fn raw_feature(&self, report: u8, len: usize) -> Result<Vec<u8>> {
        Ok(self.hid.get_feature(report, len)?)
    }

    /// Unvalidated read, for probing which reports answer. The first byte of
    /// the returned buffer is whatever report the kernel handed back.
    #[doc(hidden)]
    pub fn raw_feature_debug(&self, report: u8, len: usize) -> Result<(i32, Vec<u8>)> {
        Ok(self.hid.get_feature_debug(report, len)?)
    }

    fn read_u8(&self, report: u8) -> Result<u8> {
        let data = self.hid.get_feature(report, 1)?;
        data.first().copied().ok_or_else(|| {
            Error::Protocol(format!("report 0x{report:02X} returned no data"))
        })
    }

    /// Asks a Quantum 650 for one of its settings. Announcements that arrive
    /// meanwhile are kept for `next_event*`.
    fn ask(&self, key: u16) -> Result<Vec<u8>> {
        for _ in 0..2 {
            self.hid.set_feature(&envelope::get(key))?;
            let deadline = Instant::now() + ANSWER_TIMEOUT;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                let Some(report) = self.hid.read_report_timeout(left)? else { break };
                match envelope::parse(&report) {
                    Some(m) if m.command == envelope::GET && m.key == key => {
                        if m.refused || m.value.is_empty() {
                            return Err(Error::Protocol(format!("the headset refused to give setting 0x{key:04X}")));
                        }
                        return Ok(m.value);
                    }
                    Some(m) if m.command == envelope::GET && m.denies(key) => {
                        return Err(Error::Protocol(format!("the headset has no setting 0x{key:04X}")));
                    }
                    Some(m) if m.command == envelope::NOTIFY => {
                        self.pending.lock().unwrap().extend(envelope::event(&m));
                    }
                    // An acknowledgement, or an answer to another program.
                    _ => {}
                }
            }
        }
        Err(Error::Timeout(format!("the headset did not answer for setting 0x{key:04X}")))
    }

    fn ask_byte(&self, key: u16) -> Result<u8> {
        Ok(self.ask(key)?[0])
    }

    /// Changes one of a Quantum 650's settings and waits until it announces
    /// `done`, or, failing that, until `check` reads the setting as changed.
    fn change(
        &self,
        what: &str,
        key: u16,
        value: &[u8],
        done: Event,
        check: impl Fn() -> Result<bool>,
        timeout: Duration,
    ) -> Result<()> {
        self.require_connected()?;
        self.hid.set_feature(&envelope::set(key, value))?;
        if self.wait_for(|e| *e == done, timeout)? || check()? {
            // What was announced about this setting before is out of date.
            let kind = std::mem::discriminant(&done);
            self.pending.lock().unwrap().retain(|e| std::mem::discriminant(e) != kind);
            return Ok(());
        }
        Err(Error::Timeout(format!("the headset did not change its {what}")))
    }

    /// Fails for a model without `what`, instead of asking it for a report it
    /// doesn't have.
    fn has_reports(&self, what: &str) -> Result<()> {
        if self.is_envelope() {
            return Err(Error::Invalid(format!("this headset has no {what}")));
        }
        Ok(())
    }

    fn has_envelope(&self, what: &str) -> Result<()> {
        if !self.is_envelope() {
            return Err(Error::Invalid(format!("this headset has no {what}")));
        }
        Ok(())
    }

    fn require_connected(&self) -> Result<()> {
        if self.connected()? {
            Ok(())
        } else {
            Err(Error::NotConnected)
        }
    }

    /// Battery level as a percentage.
    ///
    /// Each call makes the device emit an [`Event::Battery`].
    ///
    /// Not on the 650, which only answers; see [`Headset::charging`] too.
    pub fn battery(&self) -> Result<u8> {
        if self.is_envelope() {
            let raw = self.ask_byte(envelope::key::BATTERY)?;
            return envelope::battery(raw).ok_or_else(|| Error::Protocol(format!("battery value 0x{raw:02X}")));
        }
        self.read_u8(feature::BATTERY)
    }

    /// Whether the battery is charging, or `None` for a model that doesn't say.
    pub fn charging(&self) -> Result<Option<bool>> {
        if !self.is_envelope() {
            return Ok(None);
        }
        Ok(Some(envelope::is_on(self.ask_byte(envelope::key::BATTERY)?)))
    }

    /// Whether the headset itself is switched on and linked to the dongle.
    /// The dongle answers regardless, so this is the headset's state, not the
    /// dongle's. A wired model has no link to report (JBL's app reads none
    /// for the Quantum 400) and is on whenever it is plugged in.
    pub fn connected(&self) -> Result<bool> {
        if self.is_wired() {
            return Ok(true);
        }
        if self.is_envelope() {
            return Ok(envelope::is_on(self.ask_byte(envelope::key::LINK)?));
        }
        Ok(self.read_u8(feature::CONNECTION)? != 0)
    }

    /// Current ANC mode. Mid-way through an On ↔ TalkThru change this reads
    /// Off for a few hundred milliseconds; see the crate docs.
    pub fn anc(&self) -> Result<Anc> {
        self.has_reports("noise control")?;
        // The setter 0x46 does not answer reads; its mirror does.
        let raw = self.read_u8(feature::ANC_MIRROR)?;
        Anc::from_byte(raw).ok_or_else(|| Error::Protocol(format!("ANC value 0x{raw:02X}")))
    }

    /// Write the ANC mode and return immediately.
    pub fn set_anc(&self, mode: Anc) -> Result<()> {
        self.has_reports("noise control")?;
        Ok(self.hid.set_feature(&[feature::ANC, mode.as_byte()])?)
    }

    /// Write the ANC mode and wait until the headset reports it.
    pub fn set_anc_confirmed(&self, mode: Anc, timeout: Duration) -> Result<Anc> {
        self.require_connected()?;
        let before = self.anc()?;
        self.set_anc(mode)?;
        // Writing the current mode produces no event, so there is nothing to
        // wait for. The write still goes out: if an On <-> TalkThru change is
        // in flight the mirror can momentarily read Off, and skipping the write
        // would then leave the headset in the wrong mode.
        if before == mode {
            return Ok(mode);
        }
        if self.wait_for(|e| *e == Event::Anc(mode), timeout)? {
            return Ok(mode);
        }
        match self.anc()? {
            now if now == mode => Ok(mode),
            now => Err(Error::Timeout(format!(
                "ANC still reads {} after asking for {}",
                now.as_str(),
                mode.as_str()
            ))),
        }
    }

    pub fn sidetone(&self) -> Result<Sidetone> {
        if self.is_envelope() {
            return Ok(envelope::sidetone(self.ask_byte(envelope::key::SIDETONE)?));
        }
        // The setter 0x5D does not answer reads; its mirror does.
        let raw = self.read_u8(feature::SIDETONE_MIRROR)?;
        Sidetone::from_byte(raw)
            .ok_or_else(|| Error::Protocol(format!("sidetone value 0x{raw:02X}")))
    }

    /// Write the sidetone level and return immediately.
    ///
    /// The device emits no event for sidetone, so an event-driven client will
    /// not see the change — read it back instead.
    pub fn set_sidetone(&self, level: Sidetone) -> Result<()> {
        if self.is_envelope() {
            let value = [envelope::sidetone_byte(level)];
            return Ok(self.hid.set_feature(&envelope::set(envelope::key::SIDETONE, &value))?);
        }
        Ok(self.hid.set_feature(&[feature::SIDETONE, level.as_byte()])?)
    }

    /// Write the sidetone level and wait until it reads back.
    pub fn set_sidetone_confirmed(&self, level: Sidetone, timeout: Duration) -> Result<Sidetone> {
        if self.is_envelope() {
            self.change(
                "sidetone",
                envelope::key::SIDETONE,
                &[envelope::sidetone_byte(level)],
                Event::Sidetone(level),
                || Ok(self.sidetone()? == level),
                timeout,
            )?;
            return Ok(level);
        }
        self.require_connected()?;
        self.set_sidetone(level)?;
        // Measured as correct on the first read; poll briefly in case not.
        let deadline = Instant::now() + timeout;
        loop {
            let now = self.sidetone()?;
            if now == level {
                return Ok(level);
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "sidetone still reads {} after asking for {}",
                    now.as_str(),
                    level.as_str()
                )));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whether the microphone is live: boom down *and* not muted.
    ///
    /// On the 650, whose boom comes off instead of folding: attached and not
    /// muted.
    pub fn mic_active(&self) -> Result<bool> {
        if self.is_envelope() {
            return Ok(self.mic_present()? && !self.mic_muted()?);
        }
        Ok(self.read_u8(feature::MIC_ACTIVE)? != 0)
    }

    /// Whether the boom microphone is attached (Quantum 650 only).
    pub fn mic_present(&self) -> Result<bool> {
        self.has_envelope("detachable microphone")?;
        Ok(envelope::is_on(self.ask_byte(envelope::key::MIC_PRESENT)?))
    }

    /// Whether the microphone is muted on the headset (Quantum 650 only; the
    /// 810 only tells whether it is live, see [`Headset::mic_active`]).
    pub fn mic_muted(&self) -> Result<bool> {
        self.has_envelope("microphone mute")?;
        Ok(envelope::is_on(self.ask_byte(envelope::key::MIC_MUTE)?))
    }

    /// Mutes or unmutes the microphone on the headset, as its own button
    /// does, and waits until it says so (Quantum 650 only).
    pub fn set_mic_muted_confirmed(&self, muted: bool, timeout: Duration) -> Result<bool> {
        self.has_envelope("microphone mute")?;
        self.change(
            "microphone mute",
            envelope::key::MIC_MUTE,
            &[envelope::on_off(muted)],
            Event::MicMuted(muted),
            || Ok(self.mic_muted()? == muted),
            timeout,
        )?;
        Ok(muted)
    }

    /// Minutes without sound before the headset switches itself off, 0 for
    /// never (Quantum 650 only).
    pub fn auto_off(&self) -> Result<u16> {
        self.has_envelope("automatic power-off setting")?;
        let raw = self.ask(envelope::key::AUTO_OFF)?;
        envelope::auto_off_minutes(&raw).ok_or_else(|| Error::Protocol(format!("auto-off value {raw:02X?}")))
    }

    /// Sets [`Headset::auto_off`] to one of [`Headset::auto_off_choices`] and
    /// waits until the headset says so.
    pub fn set_auto_off_confirmed(&self, minutes: u16, timeout: Duration) -> Result<u16> {
        self.has_envelope("automatic power-off setting")?;
        if !AUTO_OFF_CHOICES.contains(&minutes) {
            return Err(Error::Invalid(format!("the headset can switch off after 30, 60 or 120 minutes, or 0 for never, not {minutes}")));
        }
        self.change(
            "automatic power-off",
            envelope::key::AUTO_OFF,
            &envelope::auto_off_value(minutes),
            Event::AutoOff(minutes),
            || Ok(self.auto_off()? == minutes),
            timeout,
        )?;
        Ok(minutes)
    }

    /// Game/chat dial position, 0-16.
    pub fn dial(&self) -> Result<u8> {
        if self.is_envelope() {
            return Ok(envelope::dial(self.ask_byte(envelope::key::BALANCE)?));
        }
        self.read_u8(feature::DIAL)
    }

    /// Whether the lights are on.
    ///
    /// May make the device emit an [`Event::Lights`]; see the crate docs.
    pub fn lights_on(&self) -> Result<bool> {
        self.has_reports("lights")?;
        // The setter 0x4B does not answer reads; its mirror does.
        Ok(self.read_u8(feature::LIGHTS_MIRROR)? != 0)
    }

    /// Switch the lights on or off and return immediately.
    pub fn set_lights(&self, on: bool) -> Result<()> {
        self.has_reports("lights")?;
        Ok(self.hid.set_feature(&[feature::LIGHTS, u8::from(on)])?)
    }

    /// Switch the lights on or off and wait until the headset reports it.
    ///
    /// The device ignores a lights write that arrives roughly 50–100 ms after
    /// the previous lights write was acknowledged (measured: 17 of 120 writes
    /// in a randomized test, all inside that window). Such a write is
    /// acknowledged with no event, so this re-sends when the event is late.
    /// Re-sending is harmless: every lights write is acknowledged, changed or
    /// not.
    pub fn set_lights_confirmed(&self, on: bool, timeout: Duration) -> Result<bool> {
        self.require_connected()?;
        if self.is_wired() {
            // Written once, as JBL's app does, and read back: switching a
            // wired model to the state it is already in may send no event,
            // and resending until one comes would repeat the write for the
            // whole timeout.
            self.set_lights(on)?;
            std::thread::sleep(LIGHTING_PACKET_GAP);
            return match self.lights_on()? {
                now if now == on => Ok(on),
                _ => Err(Error::Timeout(format!("lights did not switch {}", if on { "on" } else { "off" }))),
            };
        }
        let deadline = Instant::now() + timeout;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            self.set_lights(on)?;
            if self.wait_for(|e| *e == Event::Lights(on), left.min(LIGHTS_RESEND_AFTER))? {
                return Ok(on);
            }
        }
        match self.lights_on()? {
            now if now == on => Ok(on),
            _ => Err(Error::Timeout(format!(
                "lights did not switch {}",
                if on { "on" } else { "off" }
            ))),
        }
    }

    /// The name the headset has for the paired host, e.g. `PC-myhost #1`.
    pub fn device_name(&self) -> Result<String> {
        self.has_reports("name for this computer")?;
        let data = self.hid.get_feature(feature::DEVICE_NAME, 63)?;
        Ok(parse_device_name(&data))
    }

    pub fn serial(&self) -> Result<String> {
        if self.is_envelope() {
            return Ok(self.usb_serial.clone());
        }
        let data = self.hid.get_feature(feature::SERIAL, 16)?;
        Ok(String::from_utf8_lossy(&data).trim_end_matches('\0').trim().to_string())
    }

    /// Firmware versions, as `major.minor.patch` strings: four on the 810,
    /// one on the 650.
    pub fn firmware(&self) -> Result<Vec<String>> {
        let data = if self.is_envelope() {
            self.ask(envelope::key::FIRMWARE)?
        } else {
            self.hid.get_feature(feature::FIRMWARE, 12)?
        };
        Ok(data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| format!("{}.{}.{}", c[0], c[1], c[2]))
            .collect())
    }

    /// Read everything in one pass, for a model that has all of it (the 810).
    ///
    /// Reads the battery and the lights state, so it makes the device emit a
    /// battery event and possibly a lights event.
    pub fn status(&self) -> Result<Status> {
        Ok(Status {
            connected: self.connected()?,
            battery_percent: self.battery()?,
            anc: self.anc()?,
            sidetone: self.sidetone()?,
            mic_active: self.mic_active()?,
            dial: self.dial()?,
            lights_on: self.lights_on()?,
            serial: self.serial()?,
            firmware: self.firmware()?,
            device_name: self.device_name()?,
        })
    }

    /// Configure one lighting zone and switch the lights on.
    ///
    /// The configuration latches when the lights are switched on — writing it
    /// while they are already on has no visible effect — so this switches off,
    /// writes, then switches on. Both zones are affected by the off/on. The
    /// off and on switches are confirmed, and the configuration is written
    /// only once the device is past the window in which it ignores writes, so
    /// this takes a few hundred milliseconds.
    ///
    /// `palette` must hold 1..=[`MAX_SLOTS`] colours; the device animates
    /// through them. A single colour with [`Effect::SOLID`] gives a steady
    /// zone. The configuration cannot be read back.
    pub fn set_lighting(
        &self,
        zone: Zone,
        brightness: u8,
        speed: u8,
        palette: &[Colour],
        effect: Effect,
    ) -> Result<()> {
        self.set_lighting_zones(&[ZoneLighting {
            zone,
            brightness,
            speed,
            palette: palette.to_vec(),
            effect,
        }])
    }

    /// Like [`Headset::set_lighting`] for several zones at once, switching
    /// the lights once instead of once per zone.
    pub fn set_lighting_zones(&self, zones: &[ZoneLighting]) -> Result<()> {
        for z in zones {
            validate_lighting(z.brightness, z.speed, &z.palette)?;
        }
        if self.is_wired() {
            // A wired Quantum 400 (issue #4, confirmed by a Windows Wireshark
            // capture of JBL QuantumENGINE) only accepts Zone::Logo frames
            // directly — no GET_REPORT 0x4A and no lights-off 0x4B 0x00 —
            // followed by 0x4B 0x01 after the last frame to apply them live.
            let logo: Vec<ZoneLighting> = zones.iter().filter(|z| z.zone == Zone::Logo).cloned().collect();
            if logo.is_empty() {
                return Ok(());
            }
            self.send_lighting_packets(&logo)?;
            self.set_lights(true)?;
            std::thread::sleep(LIGHTING_PACKET_GAP);
            return Ok(());
        }
        // The 810 takes the frames while its lights are off.
        self.set_lights_confirmed(false, CONFIRM_TIMEOUT)?;
        std::thread::sleep(LIGHTS_SETTLE);
        self.send_lighting_packets(zones)?;
        self.set_lights_confirmed(true, CONFIRM_TIMEOUT).map(|_| ())
    }

    fn send_lighting_packets(&self, zones: &[ZoneLighting]) -> Result<()> {
        for z in zones {
            for packet in lighting_packets(z) {
                self.hid.set_feature(&packet)?;
                std::thread::sleep(LIGHTING_PACKET_GAP);
            }
        }
        Ok(())
    }

    /// Block until the device pushes an event.
    ///
    /// Writes are echoed back as events, so a client that reacts to events
    /// must not treat its own writes as external changes.
    pub fn next_event(&self) -> Result<Event> {
        if let Some(e) = self.pending.lock().unwrap().pop_front() {
            return Ok(e);
        }
        loop {
            if let Some(e) = self.decode(&self.hid.read_report()?) {
                return Ok(e);
            }
        }
    }

    /// Like [`Headset::next_event`], but gives up after `timeout`.
    pub fn next_event_timeout(&self, timeout: Duration) -> Result<Option<Event>> {
        let pending = self.pending.lock().unwrap().pop_front();
        let event = match pending {
            Some(e) => Some(e),
            None => self.fetch(timeout)?,
        };
        // Muted and unmuted in quick succession, a Quantum 650 announces the
        // old state last. What it answers when asked is right.
        if let Some(Event::MicMuted(announced)) = event {
            return Ok(Some(Event::MicMuted(self.mic_muted().unwrap_or(announced))));
        }
        if let Some(Event::Dial(announced)) = event {
            if self.is_envelope() {
                let dial = self.dial().unwrap_or(announced);
                // Rapid wheel spins queue extra Dial notifications during the
                // read; drop them so we don't fire redundant GET round-trips.
                self.pending.lock().unwrap().retain(|e| !matches!(e, Event::Dial(_)));
                return Ok(Some(Event::Dial(dial)));
            }
        }
        Ok(event)
    }

    /// What a report from this model means. `None` for a Quantum 650's
    /// answers, volume wheel and phone keys, which aren't events.
    fn decode(&self, report: &[u8]) -> Option<Event> {
        if self.is_envelope() {
            let message = envelope::parse(report)?;
            return (message.command == envelope::NOTIFY).then(|| envelope::event(&message)).flatten();
        }
        Some(Event::decode(report))
    }

    /// The next event from the device itself, waiting at most `timeout`.
    fn fetch(&self, timeout: Duration) -> Result<Option<Event>> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.hid.read_report_timeout(left)? {
                None => return Ok(None),
                Some(report) => {
                    if let Some(e) = self.decode(&report) {
                        return Ok(Some(e));
                    }
                }
            }
        }
    }

    /// Wait for a fresh event matching `want`, keeping every other event for
    /// later. Events already pending predate the caller's write, so they are
    /// not considered.
    fn wait_for(&self, want: impl Fn(&Event) -> bool, timeout: Duration) -> Result<bool> {
        let mut stash = Vec::new();
        let found = await_matching(
            timeout,
            |left| self.fetch(left),
            want,
            &mut stash,
        );
        self.pending.lock().unwrap().extend(stash);
        found
    }
}

/// Pull events from `fetch` until one satisfies `want` or `timeout` passes.
/// Non-matching events are appended to `stash` in arrival order.
fn await_matching(
    timeout: Duration,
    mut fetch: impl FnMut(Duration) -> Result<Option<Event>>,
    want: impl Fn(&Event) -> bool,
    stash: &mut Vec<Event>,
) -> Result<bool> {
    let deadline = Instant::now() + timeout;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match fetch(left)? {
            Some(e) if want(&e) => return Ok(true),
            Some(e) => stash.push(e),
            None => return Ok(false),
        }
    }
    Ok(false)
}

fn validate_lighting(brightness: u8, speed: u8, palette: &[Colour]) -> Result<()> {
    if palette.is_empty() || palette.len() > MAX_SLOTS {
        return Err(Error::Invalid(format!(
            "palette must have 1 to {MAX_SLOTS} colours, got {}",
            palette.len()
        )));
    }
    if brightness > 100 {
        return Err(Error::Invalid(format!(
            "brightness must be 0-100, got {brightness}"
        )));
    }
    if speed > 100 {
        return Err(Error::Invalid(format!("speed must be 0-100, got {speed}")));
    }
    Ok(())
}

/// The reports that configure one zone: its animation (`0x4C`: zone, speed,
/// key-frame count), then one key frame per colour (`0x4D`: zone, index,
/// R, G, B, effect, start segment). The key frames share the cycle's ten
/// segments evenly, so five colours start on segments 0, 2, 4, 6 and 8.
fn lighting_packets(z: &ZoneLighting) -> Vec<Vec<u8>> {
    let n = z.palette.len();
    // Animated effects brighten whatever they get to full, so dimming them
    // only loses the weaker channels: violet at 5% rounds to pure blue.
    let brightness = if z.effect == Effect::SOLID { z.brightness } else { 100 };
    let dim = |c: u8| led_drive(c, brightness);
    let mut packets = vec![vec![feature::LIGHT_CONFIG, z.zone.as_byte(), speed_byte(z.speed), n as u8]];
    for (i, colour) in z.palette.iter().enumerate() {
        packets.push(vec![
            feature::LIGHT_COLOUR,
            z.zone.as_byte(),
            i as u8,
            dim(colour.r),
            dim(colour.g),
            dim(colour.b),
            z.effect.0,
            (i * SEGMENTS / n) as u8,
        ]);
    }
    packets
}

/// Layout: length byte, one unknown byte, then `length` bytes of ASCII.
/// Anything past the declared length is stale buffer content, not name.
fn parse_device_name(data: &[u8]) -> String {
    let len = data.first().copied().unwrap_or(0) as usize;
    let text = data.get(2..2 + len).unwrap_or(&[]);
    String::from_utf8_lossy(text).trim().to_string()
}

/// An event pushed by the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Anc(Anc),
    /// Bluetooth link became active or inactive.
    Bluetooth(bool),
    MicActive(bool),
    /// Lights state. Also produced by writes that change nothing, and by reads
    /// of the lights state.
    Lights(bool),
    /// Battery percentage. Produced by every read of the battery, not only
    /// when the level changes — never re-read the battery in response.
    Battery(u8),
    /// Game/chat dial position, 0-16.
    Dial(u8),
    /// The headset itself went on or off (Quantum 650).
    Link(bool),
    /// Battery percentage and whether it is charging (Quantum 650).
    Power { percent: u8, charging: bool },
    /// The microphone was muted or unmuted on the headset (Quantum 650).
    MicMuted(bool),
    /// The boom microphone was attached or removed (Quantum 650).
    MicPresent(bool),
    /// Sidetone level (Quantum 650; the 810 has no event for it).
    Sidetone(Sidetone),
    /// Minutes without sound before switching off, 0 for never (Quantum 650).
    AutoOff(u16),
    /// A report this crate does not decode, kept verbatim.
    Unknown { report_id: u8, data: Vec<u8> },
}

impl Event {
    fn decode(data: &[u8]) -> Self {
        use protocol::event as ev;
        let (Some(&id), Some(&value)) = (data.first(), data.get(1)) else {
            return Self::Unknown {
                report_id: data.first().copied().unwrap_or(0),
                data: data.to_vec(),
            };
        };
        match id {
            ev::ANC => Anc::from_byte(value).map_or_else(
                || Self::Unknown { report_id: id, data: data.to_vec() },
                Self::Anc,
            ),
            ev::BLUETOOTH => Self::Bluetooth(value != 0),
            ev::MIC => Self::MicActive(value != 0),
            ev::LIGHTS => Self::Lights(value != 0),
            ev::BATTERY => Self::Battery(value),
            ev::DIAL => Self::Dial(value),
            _ => Self::Unknown { report_id: id, data: data.to_vec() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_known_events() {
        assert_eq!(Event::decode(&[0x02, 0x02]), Event::Anc(Anc::TalkThru));
        assert_eq!(Event::decode(&[0x03, 0x01]), Event::Bluetooth(true));
        assert_eq!(Event::decode(&[0x06, 0x00]), Event::MicActive(false));
        assert_eq!(Event::decode(&[0x07, 0x01]), Event::Lights(true));
        assert_eq!(Event::decode(&[0x08, 0x28]), Event::Battery(40));
        assert_eq!(Event::decode(&[0x10, 0x10]), Event::Dial(16));
    }

    #[test]
    fn keeps_undecodable_events_verbatim() {
        // 0x09 appears in the connect burst but its meaning is unknown; it must
        // survive rather than be silently dropped.
        assert_eq!(
            Event::decode(&[0x09, 0x01]),
            Event::Unknown { report_id: 0x09, data: vec![0x09, 0x01] }
        );
        // An out-of-range ANC value is not forced into the enum.
        assert!(matches!(
            Event::decode(&[0x02, 0x7F]),
            Event::Unknown { report_id: 0x02, .. }
        ));
        // A truncated report does not panic.
        assert!(matches!(Event::decode(&[0x02]), Event::Unknown { .. }));
        assert!(matches!(Event::decode(&[]), Event::Unknown { .. }));
    }

    /// A scripted event source standing in for the device.
    fn script(events: Vec<Event>) -> impl FnMut(Duration) -> Result<Option<Event>> {
        let mut queue = VecDeque::from(events);
        move |_| Ok(queue.pop_front())
    }

    #[test]
    fn waiting_finds_the_matching_event_and_keeps_the_rest() {
        // The On <-> TalkThru path: a battery event and a dial move arrive
        // before the ANC confirmation.
        let mut stash = Vec::new();
        let found = await_matching(
            Duration::from_secs(1),
            script(vec![Event::Battery(50), Event::Dial(8), Event::Anc(Anc::TalkThru)]),
            |e| *e == Event::Anc(Anc::TalkThru),
            &mut stash,
        )
        .unwrap();
        assert!(found);
        assert_eq!(stash, vec![Event::Battery(50), Event::Dial(8)]);
    }

    #[test]
    fn waiting_does_not_accept_a_different_value() {
        // A stale ANC event for another mode must not count as confirmation.
        let mut stash = Vec::new();
        let found = await_matching(
            Duration::from_secs(1),
            script(vec![Event::Anc(Anc::Off)]),
            |e| *e == Event::Anc(Anc::On),
            &mut stash,
        )
        .unwrap();
        assert!(!found);
        assert_eq!(stash, vec![Event::Anc(Anc::Off)]);
    }

    #[test]
    fn waiting_gives_up_when_the_source_times_out() {
        let mut stash = Vec::new();
        let found = await_matching(
            Duration::from_secs(1),
            script(vec![]),
            |_| true,
            &mut stash,
        )
        .unwrap();
        assert!(!found);
        assert!(stash.is_empty());
    }

    #[test]
    fn waiting_respects_an_already_expired_deadline() {
        let mut calls = 0;
        let found = await_matching(
            Duration::ZERO,
            |_| {
                calls += 1;
                Ok(Some(Event::Battery(1)))
            },
            |_| true,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(!found);
        assert_eq!(calls, 0);
    }

    #[test]
    fn device_name_honours_the_length_prefix() {
        // Shaped like a real capture: the name, then the tail of the serial number
        // left over in the device's buffer.
        let mut data = vec![0x0c, 0x00];
        data.extend_from_slice(b"PC-myhost #1123");
        data.resize(63, 0);
        assert_eq!(parse_device_name(&data), "PC-myhost #1");
    }

    #[test]
    fn device_name_survives_a_bad_length() {
        let data = vec![0x40, 0x00, b'a', b'b'];
        assert_eq!(parse_device_name(&data), "");
        assert_eq!(parse_device_name(&[]), "");
    }

    #[test]
    fn lighting_validation() {
        let red = Colour::new(0xff, 0, 0);
        assert!(validate_lighting(100, 100, &[red]).is_ok());
        assert!(validate_lighting(0, 0, &[red; MAX_SLOTS]).is_ok());
        assert!(validate_lighting(101, 50, &[red]).is_err());
        assert!(validate_lighting(50, 101, &[red]).is_err());
        assert!(validate_lighting(50, 50, &[]).is_err());
        assert!(validate_lighting(50, 50, &[red; MAX_SLOTS + 1]).is_err());
    }

    /// Byte for byte what JBL's software sends: 0x4C zone, speed, count;
    /// 0x4D zone, index, RGB, effect, start segment.
    #[test]
    fn lighting_packets_match_the_vendor_layout() {
        let z = ZoneLighting {
            zone: Zone::Ring,
            brightness: 100,
            speed: 50,
            palette: vec![Colour::new(0xff, 0, 0), Colour::new(0, 0xff, 0), Colour::new(0, 0, 0xff), Colour::new(1, 2, 3), Colour::new(128, 188, 255)],
            effect: Effect::SPIN_COUNTER_CLOCKWISE,
        };
        let p = lighting_packets(&z);
        assert_eq!(p[0], [0x4C, 0x01, 75, 5]);
        assert_eq!(p[1], [0x4D, 0x01, 0, 0xff, 0, 0, 5, 0]);
        assert_eq!(p[5], [0x4D, 0x01, 4, 128, 188, 255, 5, 8]);
        // Start segments spread over the ten-segment cycle.
        let starts: Vec<u8> = p[1..].iter().map(|k| k[7]).collect();
        assert_eq!(starts, [0, 2, 4, 6, 8]);
        let three = ZoneLighting { palette: z.palette[..3].to_vec(), ..z.clone() };
        assert_eq!(lighting_packets(&three)[1..].iter().map(|k| k[7]).collect::<Vec<_>>(), [0, 3, 6]);
        let ten = ZoneLighting { palette: vec![Colour::new(9, 9, 9); 10], ..z.clone() };
        assert_eq!(lighting_packets(&ten)[1..].iter().map(|k| k[7]).collect::<Vec<_>>(), (0..10).collect::<Vec<u8>>());
    }

    #[test]
    fn brightness_dims_the_colours() {
        let z = ZoneLighting {
            zone: Zone::Logo,
            brightness: 50,
            speed: 100,
            palette: vec![Colour::new(255, 188, 1)],
            effect: Effect::SOLID,
        };
        // Half as bright to the eye is about a fifth of the power, and every
        // channel gets the same share, so the hue stays.
        assert_eq!(lighting_packets(&z)[1][3..6], [55, 41, 0]);
        let off = ZoneLighting { brightness: 0, ..z.clone() };
        assert_eq!(lighting_packets(&off)[1][3..6], [0, 0, 0]);
        // Animations go out undimmed, keeping their mix: violet stays violet.
        let breathing = ZoneLighting { brightness: 5, palette: vec![Colour::new(0x80, 0, 0xff)], effect: Effect::BREATHING, ..z };
        assert_eq!(lighting_packets(&breathing)[1][3..6], [128, 0, 255]);
    }

    #[test]
    fn higher_speed_runs_faster() {
        assert_eq!([25, 50, 75, 100].map(speed_byte), [100, 75, 50, 25]);
        assert_eq!(speed_byte(0), 100, "below JBL's range runs at its slowest");
    }

    #[test]
    fn colours_are_sent_as_picked() {
        // JBL's own orange for the Quantum 400 (issue #4). Converting it from
        // screen values to LED power made it 255, 55, 0: red.
        assert_eq!([255, 127, 0].map(|c| led_drive(c, 100)), [255, 127, 0]);
        assert_eq!([0x80, 0, 0xff].map(|c| led_drive(c, 100)), [0x80, 0, 0xff]);
    }

    /// The simulator, noting which report each write went to.
    struct Recorder {
        inner: sim::SimTransport,
        writes: std::sync::Arc<Mutex<Vec<(u8, u8)>>>,
    }

    impl Transport for Recorder {
        fn get_feature(&self, report_id: u8, len: usize) -> std::io::Result<Vec<u8>> {
            self.inner.get_feature(report_id, len)
        }
        fn get_feature_debug(&self, report_id: u8, len: usize) -> std::io::Result<(i32, Vec<u8>)> {
            self.inner.get_feature_debug(report_id, len)
        }
        fn set_feature(&self, payload: &[u8]) -> std::io::Result<()> {
            self.writes.lock().unwrap().push((payload[0], payload.get(1).copied().unwrap_or(0)));
            self.inner.set_feature(payload)
        }
        fn read_report(&self) -> std::io::Result<Vec<u8>> {
            self.inner.read_report()
        }
        fn read_report_timeout(&self, timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
            self.inner.read_report_timeout(timeout)
        }
    }

    #[test]
    fn a_wired_model_gets_only_the_frames_it_needs() {
        let writes = std::sync::Arc::new(Mutex::new(Vec::new()));
        let h = Headset {
            model: models::lookup(VENDOR_ID, 0x20EE),
            ..Headset::over(Box::new(Recorder { inner: sim::SimTransport::new(), writes: writes.clone() }), 0x20EE)
        };
        let reports = |w: &Mutex<Vec<(u8, u8)>>| w.lock().unwrap().iter().map(|(r, _)| *r).collect::<Vec<_>>();
        // Wired models (Quantum 400, issue #4 Wireshark capture) send the logo
        // animation and frames directly without reading 0x4A or turning off,
        // then finish with lights-on (0x4B 0x01) to apply them live.
        h.set_lighting(Zone::Logo, 100, 50, &[Colour::new(255, 0, 0)], Effect::BREATHING).unwrap();
        assert_eq!(
            reports(&writes),
            [feature::LIGHT_CONFIG, feature::LIGHT_COLOUR, feature::LIGHTS],
            "{:?}",
            writes.lock().unwrap()
        );
        assert_eq!(writes.lock().unwrap()[2], (feature::LIGHTS, 1));
        // Ring-only requests are ignored on a wired logo-only model.
        writes.lock().unwrap().clear();
        h.set_lighting(Zone::Ring, 100, 50, &[Colour::new(255, 0, 0)], Effect::SOLID).unwrap();
        assert!(writes.lock().unwrap().is_empty(), "{:?}", writes.lock().unwrap());
        // The lights switch on its own is written once too, and read back.
        writes.lock().unwrap().clear();
        assert!(!h.set_lights_confirmed(false, CONFIRM_TIMEOUT).unwrap());
        assert_eq!(*writes.lock().unwrap(), [(feature::LIGHTS, 0)]);
    }

    #[test]
    fn a_wired_model_is_on_while_plugged_in() {
        // The simulated dongle reports its headset off; a wired model has no
        // link to ask about (the Quantum 400 doesn't answer 0x68 at all).
        let mut h = Headset::open_simulated_disconnected();
        assert!(!h.connected().unwrap());
        h.model = models::lookup(VENDOR_ID, 0x20EE);
        assert!(h.is_wired());
        assert!(h.connected().unwrap());
    }

    #[test]
    fn the_350_is_not_asked_for_features_it_lacks() {
        let h = Headset {
            model: models::lookup(VENDOR_ID, 0x206B),
            ..Headset::over(Box::new(sim::SimTransport::new()), 0x206B)
        };
        assert!(h.lacks(models::Feature::NoiseControl));
        assert!(h.lacks(models::Feature::Lights));
        assert!(h.lacks(models::Feature::Lighting));
        assert!(!h.lacks(models::Feature::Reads));
        assert!(!h.lacks(models::Feature::Sidetone));
        assert!(!h.is_wired());
        assert_eq!(h.model().map(|m| m.name), Some("Quantum 350 Wireless"));
    }

    #[test]
    fn headset_can_move_between_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Headset>();
    }

    #[test]
    fn a_650_reads_through_its_own_protocol() {
        let h = Headset::open_simulated_650();
        assert_eq!(h.id(), "0ecb:2125");
        assert_eq!(h.model().map(|m| m.name), Some("Quantum 650 Wireless"));
        assert!(h.connected().unwrap());
        assert_eq!(h.battery().unwrap(), 80);
        assert_eq!(h.charging().unwrap(), Some(false));
        assert_eq!(h.sidetone().unwrap(), Sidetone::Off);
        assert!(h.mic_active().unwrap());
        assert!(!h.mic_muted().unwrap());
        assert_eq!(h.dial().unwrap(), 8);
        assert_eq!(h.auto_off().unwrap(), 30);
        assert_eq!(h.firmware().unwrap(), ["25.30.12"]);
        assert_eq!(h.serial().unwrap(), "SIM0650-0000000");
    }

    #[test]
    fn a_650_confirms_its_writes() {
        let h = Headset::open_simulated_650();
        for level in [Sidetone::High, Sidetone::High, Sidetone::Low, Sidetone::Off] {
            assert_eq!(h.set_sidetone_confirmed(level, CONFIRM_TIMEOUT).unwrap(), level);
            assert_eq!(h.sidetone().unwrap(), level);
        }
        assert!(h.set_mic_muted_confirmed(true, CONFIRM_TIMEOUT).unwrap());
        assert!(h.mic_muted().unwrap());
        assert!(!h.mic_active().unwrap());
        assert!(!h.set_mic_muted_confirmed(false, CONFIRM_TIMEOUT).unwrap());
        assert!(h.mic_active().unwrap());
        for &minutes in h.auto_off_choices() {
            assert_eq!(h.set_auto_off_confirmed(minutes, CONFIRM_TIMEOUT).unwrap(), minutes);
            assert_eq!(h.auto_off().unwrap(), minutes);
        }
        assert!(matches!(h.set_auto_off_confirmed(45, CONFIRM_TIMEOUT), Err(Error::Invalid(_))));
        // A confirmation isn't handed out again as a change.
        assert_eq!(h.next_event_timeout(Duration::from_millis(20)).unwrap(), None);
    }

    #[test]
    fn a_650_has_no_noise_control_or_lights() {
        let h = Headset::open_simulated_650();
        for feature in [models::Feature::NoiseControl, models::Feature::Lights, models::Feature::Lighting] {
            assert!(h.lacks(feature), "{feature:?}");
        }
        assert!(matches!(h.anc(), Err(Error::Invalid(_))));
        assert!(matches!(h.set_anc_confirmed(Anc::On, CONFIRM_TIMEOUT), Err(Error::Invalid(_))));
        assert!(matches!(h.set_lights_confirmed(true, CONFIRM_TIMEOUT), Err(Error::Invalid(_))));
        assert!(matches!(h.set_lighting(Zone::Logo, 100, 50, &[Colour::new(1, 2, 3)], Effect::SOLID), Err(Error::Invalid(_))));
    }

    #[test]
    fn an_810_has_no_mic_mute_or_auto_off() {
        let h = Headset::open_simulated();
        assert!(!h.has_mic_mute());
        assert!(h.auto_off_choices().is_empty());
        assert_eq!(h.charging().unwrap(), None);
        assert!(matches!(h.set_mic_muted_confirmed(true, CONFIRM_TIMEOUT), Err(Error::Invalid(_))));
        assert!(matches!(h.auto_off(), Err(Error::Invalid(_))));
    }

    #[test]
    fn a_650s_buttons_arrive_as_events_even_during_a_read() {
        let sim = std::sync::Arc::new(sim_envelope::EnvelopeSim::new(true));
        struct Shared(std::sync::Arc<sim_envelope::EnvelopeSim>);
        impl Transport for Shared {
            fn get_feature(&self, r: u8, len: usize) -> std::io::Result<Vec<u8>> {
                self.0.get_feature(r, len)
            }
            fn get_feature_debug(&self, r: u8, len: usize) -> std::io::Result<(i32, Vec<u8>)> {
                self.0.get_feature_debug(r, len)
            }
            fn set_feature(&self, payload: &[u8]) -> std::io::Result<()> {
                self.0.set_feature(payload)
            }
            fn read_report(&self) -> std::io::Result<Vec<u8>> {
                self.0.read_report()
            }
            fn read_report_timeout(&self, timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
                self.0.read_report_timeout(timeout)
            }
        }
        let h = Headset::simulated_650(Shared(sim.clone()));
        sim.announce(envelope::key::MIC_MUTE, &[0xff]);
        sim.announce(envelope::key::BALANCE, &[0x80]);
        sim.announce(envelope::key::BATTERY, &[0x80 | 81]);
        // The read finds its own answer among them and loses none.
        assert_eq!(h.auto_off().unwrap(), 30);
        let mut seen = Vec::new();
        while let Some(e) = h.next_event_timeout(Duration::from_millis(20)).unwrap() {
            seen.push(e);
        }
        assert_eq!(seen, [Event::MicMuted(true), Event::Dial(16), Event::Power { percent: 81, charging: true }]);

        // Muted and unmuted at once, it announces the mute last of all.
        sim.announce(envelope::key::MIC_MUTE, &[0x7f]);
        sim.announce_late(envelope::key::MIC_MUTE, &[0xff]);
        for _ in 0..2 {
            assert_eq!(h.next_event_timeout(Duration::from_millis(20)).unwrap(), Some(Event::MicMuted(false)));
        }

        sim.announce_late(envelope::key::BALANCE, &[0x00]);
        assert_eq!(h.next_event_timeout(Duration::from_millis(20)).unwrap(), Some(Event::Dial(16)));

        // Queued duplicate Dial announcements are dropped after re-reading.
        h.pending.lock().unwrap().push_back(Event::Dial(4));
        h.pending.lock().unwrap().push_back(Event::Dial(8));
        h.pending.lock().unwrap().push_back(Event::Battery(79));
        assert_eq!(h.next_event_timeout(Duration::from_millis(20)).unwrap(), Some(Event::Dial(16)));
        assert_eq!(h.next_event_timeout(Duration::from_millis(20)).unwrap(), Some(Event::Battery(79)));
    }

    #[test]
    fn a_650_that_is_off_says_so() {
        let h = Headset::simulated_650(sim_envelope::EnvelopeSim::new(false));
        assert!(!h.connected().unwrap());
        assert_eq!(h.firmware().unwrap(), ["25.30.12"]);
        assert!(matches!(h.set_sidetone_confirmed(Sidetone::Low, CONFIRM_TIMEOUT), Err(Error::NotConnected)));
        assert!(matches!(h.battery(), Err(Error::Timeout(_))));
    }

    #[test]
    fn supported_products() {
        for product in [0x2069, 0x2125, 0x2126] {
            assert!(Headset::supports(product));
            assert!(models::lookup(VENDOR_ID, product).unwrap().verified(), "{product:04x}");
        }
        assert!(!Headset::supports(0x213B), "the 650X is another product");
        assert!(!Headset::supports(0x203E));
    }

    #[test]
    fn envelope_selection_keeps_810_family_on_default_reports() {
        let q650_ids = hidraw::feature_ids(include_bytes!("testdata/quantum650.rdesc"));
        let q810_like: std::collections::BTreeSet<u8> = [feature::CONNECTION, feature::BATTERY].into_iter().collect();
        let both: std::collections::BTreeSet<u8> = [feature::CONNECTION, envelope::REQUEST].into_iter().collect();

        // Verified 650 always uses envelope.
        assert!(Headset::selects_envelope(0x2125, None));
        assert!(Headset::selects_envelope(0x2126, None));
        // Unverified 650X uses envelope when its descriptor declares 0x88 without 0x68.
        assert!(Headset::selects_envelope(0x213B, Some(&q650_ids)));
        assert!(!Headset::selects_envelope(0x213B, None));
        // Default stays on the 810's regular reports (e.g. 910P/910X, or if 0x68 is present).
        assert!(!Headset::selects_envelope(0x209D, Some(&q810_like)));
        assert!(!Headset::selects_envelope(0x20A2, Some(&q810_like)));
        assert!(!Headset::selects_envelope(0x209D, Some(&both)));
        assert!(!Headset::selects_envelope(0x2069, None));
    }

    /// Run with `cargo test -p jbl-quantum real_650 -- --ignored --nocapture`
    /// with a 650 switched on. Changes ordinary settings and puts each back;
    /// the headset beeps for the microphone.
    #[test]
    #[ignore = "needs a Quantum 650 plugged in and switched on"]
    fn a_real_650_reads_and_confirms_its_writes() {
        let node = Headset::discover()
            .unwrap()
            .into_iter()
            .find(|n| envelope::PRODUCT_IDS.contains(&n.product_id))
            .expect("a Quantum 650");
        let h = Headset::open(&node).unwrap();
        assert!(h.connected().unwrap(), "switch the headset on");
        println!(
            "{} serial {:?} firmware {:?} battery {}% charging {:?} dial {}",
            h.id(),
            h.serial().unwrap(),
            h.firmware().unwrap(),
            h.battery().unwrap(),
            h.charging().unwrap(),
            h.dial().unwrap()
        );
        let (sidetone, auto_off, muted) = (h.sidetone().unwrap(), h.auto_off().unwrap(), h.mic_muted().unwrap());
        println!("sidetone {sidetone:?} auto-off {auto_off} muted {muted} mic present {}", h.mic_present().unwrap());
        for level in [Sidetone::Low, Sidetone::Mid, Sidetone::High, Sidetone::Off, sidetone] {
            let took = Instant::now();
            assert_eq!(h.set_sidetone_confirmed(level, CONFIRM_TIMEOUT).unwrap(), level);
            println!("sidetone {level:?} confirmed in {:?}", took.elapsed());
            assert_eq!(h.sidetone().unwrap(), level);
        }
        for minutes in [0, 60, 120, 30, auto_off] {
            h.set_auto_off_confirmed(minutes, CONFIRM_TIMEOUT).unwrap();
            assert_eq!(h.auto_off().unwrap(), minutes);
        }
        for want in [!muted, muted] {
            h.set_mic_muted_confirmed(want, CONFIRM_TIMEOUT).unwrap();
            assert_eq!(h.mic_muted().unwrap(), want);
        }
    }
}
