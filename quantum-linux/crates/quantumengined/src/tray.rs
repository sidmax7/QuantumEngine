//! The system tray icon. Reads [`device::Snapshot`] and sends
//! [`device::Command`]s, exactly like the window — it never touches the
//! headset itself.
//!
//! ksni only re-renders the icon, tooltip and menu when told to, via
//! [`ksni::blocking::Handle::update`]. Nothing here needs the tray's own
//! state changed for that (everything it renders lives in [`device::Shared`]
//! already), so [`refresh`] passes an empty closure — its only job is to
//! prompt ksni to call the render methods below again and diff the result.

use crate::device::{self, Link, Shared, Snapshot};
use crate::eq::{self, profiles::Correction};
use crate::chatmix;
use crate::surround;
use crate::update;
use jbl_quantum::models::{self, Feature, Status};
use jbl_quantum::Anc;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::MenuItem;
use std::cell::Cell;
use std::sync::mpsc::Sender;
use std::sync::LazyLock;

/// Battery percentage at or below which the tray asks for attention and
/// notifies once.
const LOW_BATTERY: u8 = 15;

const ICON_PNG: &[u8] = include_bytes!("../icon.png");

static ICON: LazyLock<ksni::Icon> = LazyLock::new(|| {
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .expect("bundled icon.png is a valid PNG")
        .into_rgba8();
    let (width, height) = (img.width() as i32, img.height() as i32);
    let mut data = img.into_vec();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1); // RGBA -> ARGB, as ksni::Icon wants
    }
    ksni::Icon { width, height, data }
});

pub struct QuantumTray {
    shared: Shared,
    commands: Sender<device::Command>,
    eq: eq::Handle,
    surround: surround::Handle,
    chat_mix: chatmix::Handle,
    updater: update::Handle,
    /// Whether the last-seen battery level already triggered a
    /// notification, so a level that stays low doesn't repeat it.
    battery_notified: Cell<bool>,
}

impl QuantumTray {
    fn snap(&self) -> Snapshot {
        self.shared.lock().unwrap().clone()
    }

    fn send(&self, cmd: device::Command) {
        drop(self.commands.send(cmd));
    }
}

impl ksni::Tray for QuantumTray {
    fn id(&self) -> String {
        "quantumengine".into()
    }

    fn title(&self) -> String {
        "QuantumEngine".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ICON.clone()]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        open_window();
    }

    /// `NeedsAttention` makes most trays visually emphasise the icon
    /// (Plasma, for instance, keeps it out of the "hidden" overflow area).
    /// Also where the one-shot low-battery notification is decided: this is
    /// called exactly once per real change, since [`refresh`] is the only
    /// thing that ever asks ksni to re-render.
    fn status(&self) -> ksni::Status {
        let snap = self.snap();
        let low = is_low_battery(&snap);
        // Records the current state and returns what was previously
        // recorded, in one step: notify only on the transition into low
        // battery, and let a later drop notify again once it's cleared.
        let already_notified = self.battery_notified.replace(low);
        if low && !already_notified {
            notify_low_battery(snap.battery.unwrap_or(0));
        }
        if low { ksni::Status::NeedsAttention } else { ksni::Status::Active }
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let snap = self.snap();
        ksni::ToolTip { title: tooltip_text(&snap), ..Default::default() }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snap = self.snap();
        let chat_mix = self.chat_mix.state();
        let mut items = update_items(&self.updater.state());
        items.extend(headset_items(&snap));
        items.extend([
            eq_menu(&self.eq.state()),
            CheckmarkItem {
                label: "Virtual surround 7.1".into(),
                checked: self.surround.state().enabled,
                activate: Box::new(|this: &mut Self| {
                    let on = !this.surround.state().enabled;
                    this.surround.send(surround::Command::Enable(on, surround::no_reply()));
                }),
                ..Default::default()
            }
            .into(),
        ]);
        if snap.single_output || chat_mix.enabled {
            items.push(
                CheckmarkItem {
                    label: "Game/chat dial".into(),
                    checked: chat_mix.enabled,
                    activate: Box::new(|this: &mut Self| {
                        let on = !this.chat_mix.state().enabled;
                        this.chat_mix.send(chatmix::Command::Enable(on, chatmix::no_reply()));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.extend([
            MenuItem::Separator,
            StandardItem {
                label: "Open window".into(),
                activate: Box::new(|_: &mut Self| open_window()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_: &mut Self| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        ]);
        items
    }
}

/// The headset's own settings, without the ones its model doesn't have.
fn headset_items(snap: &Snapshot) -> Vec<MenuItem<QuantumTray>> {
    let model = models::lookup_id(&snap.model_id).and_then(|m| m.features);
    let has = |f: Feature| model.is_none_or(|features| features.get(f).status != Status::Absent);
    let mut items: Vec<MenuItem<QuantumTray>> = Vec::new();
    if has(Feature::NoiseControl) {
        items.push(
            SubMenu { label: "Noise control".into(), submenu: vec![anc_radio_group(snap)], ..Default::default() }.into(),
        );
    }
    if let Some(muted) = snap.mic_muted {
        items.push(
            CheckmarkItem {
                label: "Mute microphone".into(),
                checked: muted,
                activate: Box::new(|this: &mut QuantumTray| {
                    let now = this.shared.lock().unwrap().mic_muted.unwrap_or(false);
                    this.send(device::Command::MicMute(!now, device::no_reply()));
                }),
                ..Default::default()
            }
            .into(),
        );
    }
    if has(Feature::Sidetone) {
        items.push(
            SubMenu { label: "Sidetone".into(), submenu: vec![sidetone_radio_group(snap)], ..Default::default() }.into(),
        );
    }
    if !snap.auto_off_choices.is_empty() {
        items.push(
            SubMenu {
                label: "Switch off when silent".into(),
                submenu: vec![auto_off_radio_group(snap)],
                ..Default::default()
            }
            .into(),
        );
    }
    if has(Feature::Lights) {
        items.push(
            CheckmarkItem {
                label: "Lights".into(),
                checked: snap.lights_on.unwrap_or(false),
                activate: Box::new(|this: &mut QuantumTray| {
                    let now = this.shared.lock().unwrap().lights_on.unwrap_or(false);
                    this.send(device::Command::Lights(!now, device::no_reply()));
                }),
                ..Default::default()
            }
            .into(),
        );
    }
    items
}

fn auto_off_radio_group(snap: &Snapshot) -> MenuItem<QuantumTray> {
    let choices = snap.auto_off_choices;
    RadioGroup {
        selected: choices.iter().position(|&m| Some(m) == snap.auto_off).unwrap_or(0),
        select: Box::new(move |this: &mut QuantumTray, index| {
            this.send(device::Command::AutoOff(choices[index], device::no_reply()));
        }),
        options: choices
            .iter()
            .map(|&m| RadioItem {
                label: if m == 0 { "Never".into() } else { format!("After {m} minutes") },
                ..Default::default()
            })
            .collect(),
    }
    .into()
}

fn eq_menu(state: &eq::State) -> MenuItem<QuantumTray> {
    let names = state.profile_names();
    let label = if state.enabled { format!("Equalizer: {}", state.profile) } else { "Equalizer: off".into() };
    let mut submenu = vec![
        CheckmarkItem {
            label: "Enabled".into(),
            checked: state.enabled,
            activate: Box::new(|this: &mut QuantumTray| {
                let on = !this.eq.state().enabled;
                this.eq.send(eq::Command::Enable(on, eq::no_reply()));
            }),
            ..Default::default()
        }
        .into(),
    ];
    if !state.status.is_empty() {
        submenu.push(StandardItem { label: state.status.clone(), enabled: false, ..Default::default() }.into());
    }
    submenu.push(MenuItem::Separator);
    submenu.push(
        RadioGroup {
            selected: names.iter().position(|p| *p == state.profile).unwrap_or(0),
            select: Box::new(|this: &mut QuantumTray, index| {
                if let Some(name) = this.eq.state().profile_names().get(index) {
                    this.eq.send(eq::Command::Profile(name.clone(), eq::no_reply()));
                }
            }),
            options: names.iter().map(|p| RadioItem { label: p.clone(), ..Default::default() }).collect(),
        }
        .into(),
    );
    submenu.push(MenuItem::Separator);
    submenu.push(
        SubMenu {
            label: "Headset tuning".into(),
            submenu: vec![RadioGroup {
                selected: Correction::ALL.iter().position(|&c| c == state.correction).unwrap_or(0),
                select: Box::new(|this: &mut QuantumTray, index| {
                    this.eq.send(eq::Command::Correction(Correction::ALL[index], eq::no_reply()));
                }),
                options: Correction::ALL
                    .iter()
                    .map(|c| RadioItem { label: correction_label(*c).into(), ..Default::default() })
                    .collect(),
            }
            .into()],
            ..Default::default()
        }
        .into(),
    );
    SubMenu { label, submenu, ..Default::default() }.into()
}

pub fn correction_label(c: Correction) -> &'static str {
    match c {
        Correction::Off => "Off",
        Correction::Stereo => "JBL stereo",
        Correction::Surround => "JBL surround",
    }
}

/// An "Install update" entry (or a link to the release, or what the updater
/// is busy with) at the top of the menu, only while there is something to say.
fn update_items(state: &update::State) -> Vec<MenuItem<QuantumTray>> {
    let item: MenuItem<QuantumTray> = match &state.available {
        _ if state.busy && !state.status.is_empty() => {
            StandardItem { label: state.status.clone(), enabled: false, ..Default::default() }.into()
        }
        Some(r) if state.can_install() => StandardItem {
            label: format!("Install update {}", r.version),
            icon_name: "system-software-update".into(),
            activate: Box::new(|this: &mut QuantumTray| this.updater.send(update::Command::Install(update::no_reply()))),
            ..Default::default()
        }
        .into(),
        Some(r) => {
            let url = r.url.clone();
            StandardItem {
                label: format!("Update {} available…", r.version),
                icon_name: "system-software-update".into(),
                activate: Box::new(move |_: &mut QuantumTray| update::open_url(&url)),
                ..Default::default()
            }
            .into()
        }
        None => return Vec::new(),
    };
    vec![item, MenuItem::Separator]
}

fn anc_radio_group(snap: &Snapshot) -> MenuItem<QuantumTray> {
    const MODES: [Anc; 3] = [Anc::Off, Anc::On, Anc::TalkThru];
    RadioGroup {
        selected: MODES.iter().position(|&m| Some(m) == snap.anc).unwrap_or(0),
        select: Box::new(|this: &mut QuantumTray, index| {
            this.send(device::Command::Anc(MODES[index], device::no_reply()));
        }),
        options: vec![
            RadioItem { label: "Off".into(), ..Default::default() },
            RadioItem { label: "ANC".into(), ..Default::default() },
            RadioItem { label: "TalkThru".into(), ..Default::default() },
        ],
    }
    .into()
}

fn sidetone_radio_group(snap: &Snapshot) -> MenuItem<QuantumTray> {
    use jbl_quantum::Sidetone as St;
    const LEVELS: [St; 4] = [St::Off, St::Low, St::Mid, St::High];
    RadioGroup {
        selected: LEVELS.iter().position(|&l| Some(l) == snap.sidetone).unwrap_or(0),
        select: Box::new(|this: &mut QuantumTray, index| {
            this.send(device::Command::Sidetone(LEVELS[index], device::no_reply()));
        }),
        options: vec![
            RadioItem { label: "Off".into(), ..Default::default() },
            RadioItem { label: "Low".into(), ..Default::default() },
            RadioItem { label: "Mid".into(), ..Default::default() },
            RadioItem { label: "High".into(), ..Default::default() },
        ],
    }
    .into()
}

fn is_low_battery(snap: &Snapshot) -> bool {
    snap.link == Link::Ready && snap.charging != Some(true) && matches!(snap.battery, Some(pct) if pct <= LOW_BATTERY)
}

fn tooltip_text(snap: &Snapshot) -> String {
    match &snap.link {
        Link::Ready => {}
        Link::HeadsetOff => return "Headset off or out of range".into(),
        Link::NoAccess(_) => return "Cannot access the dongle".into(),
        Link::Unverified => return "Unverified headset model".into(),
        Link::NoDongle => return "No dongle plugged in".into(),
    }
    let mut parts = Vec::new();
    if let Some(pct) = snap.battery {
        parts.push(format!("Battery {pct}%{}", if snap.charging == Some(true) { ", charging" } else { "" }));
    }
    if let Some(anc) = snap.anc {
        parts.push(format!("ANC {}", anc.as_str()));
    }
    if snap.mic_muted == Some(true) {
        parts.push("Microphone muted".into());
    }
    if parts.is_empty() { "QuantumEngine".into() } else { parts.join(" · ") }
}

/// Starts the `quantumengine` window: the one next to this executable when
/// there is one (a development build in `target/`), else whichever is on
/// `PATH`. The window only talks to this service over D-Bus, and is
/// single-instance, so a second click just raises it.
fn open_window() {
    let sibling = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("quantumengine"))
        .filter(|p| p.is_file());
    let program = sibling.unwrap_or_else(|| "quantumengine".into());
    let result = std::process::Command::new(program)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = result {
        eprintln!("quantumengined: failed to open a window: {e}");
    }
}

fn notify_low_battery(pct: u8) {
    let result = notify_rust::Notification::new()
        .summary("QuantumEngine")
        .body(&format!("Headset battery at {pct}%"))
        .icon("quantumengine")
        .urgency(notify_rust::Urgency::Critical)
        .show();
    if let Err(e) = result {
        eprintln!("quantumengined: failed to show the low-battery notification: {e}");
    }
}

/// Spawns the tray icon and returns a handle. Call `handle.update(|_| {})`
/// whenever `shared` changes, to prompt ksni to re-render.
pub fn spawn(
    shared: Shared,
    commands: Sender<device::Command>,
    eq: eq::Handle,
    surround: surround::Handle,
    chat_mix: chatmix::Handle,
    updater: update::Handle,
) -> Result<Handle<QuantumTray>, ksni::Error> {
    // Wait for a tray host instead of failing when there isn't one yet (the
    // service can start before Plasma's at login) or at all.
    QuantumTray { shared, commands, eq, surround, chat_mix, updater, battery_notified: Cell::new(false) }
        .assume_sni_available(true)
        .spawn()
}

/// A closure that makes ksni re-render the icon, tooltip and menu.
pub fn refresh(handle: Handle<QuantumTray>) -> impl Fn() + Send + Sync {
    move || {
        handle.update(|_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jbl_quantum::Anc;

    fn ready(battery: Option<u8>, anc: Option<Anc>) -> Snapshot {
        Snapshot { link: Link::Ready, battery, anc, ..Snapshot::default() }
    }

    #[test]
    fn low_battery_only_while_ready() {
        assert!(is_low_battery(&ready(Some(15), None)));
        assert!(is_low_battery(&ready(Some(0), None)));
        assert!(!is_low_battery(&ready(Some(16), None)));
        assert!(!is_low_battery(&ready(None, None)));
        assert!(!is_low_battery(&Snapshot { link: Link::HeadsetOff, battery: Some(5), ..Snapshot::default() }));
    }

    #[test]
    fn tooltip_reports_battery_and_anc_once_ready() {
        assert_eq!(tooltip_text(&ready(Some(80), Some(Anc::On))), "Battery 80% · ANC on");
        assert_eq!(tooltip_text(&Snapshot::default()), "No dongle plugged in");
        assert_eq!(tooltip_text(&Snapshot { link: Link::HeadsetOff, ..Snapshot::default() }), "Headset off or out of range");
    }

    #[test]
    fn a_650_shows_its_own_items_and_none_it_lacks() {
        let snap = Snapshot {
            link: Link::Ready,
            model_id: "0ecb:2125".into(),
            battery: Some(12),
            charging: Some(true),
            mic_muted: Some(true),
            auto_off: Some(60),
            auto_off_choices: &jbl_quantum::AUTO_OFF_CHOICES,
            ..Snapshot::default()
        };
        assert_eq!(labels(&headset_items(&snap)), ["Mute microphone", "Sidetone", "Switch off when silent"]);
        assert_eq!(tooltip_text(&snap), "Battery 12%, charging · Microphone muted");
        assert!(!is_low_battery(&snap), "it is charging");
        let MenuItem::RadioGroup(group) = auto_off_radio_group(&snap) else { panic!("expected a radio group") };
        assert_eq!(group.selected, 2);
    }

    #[test]
    fn an_810_keeps_the_menu_it_had() {
        let snap = Snapshot { model_id: "0ecb:2069".into(), ..ready(Some(80), Some(Anc::On)) };
        assert_eq!(labels(&headset_items(&snap)), ["Noise control", "Sidetone", "Lights"]);
    }

    fn labels(items: &[MenuItem<QuantumTray>]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                MenuItem::SubMenu(m) => m.label.clone(),
                MenuItem::Checkmark(c) => c.label.clone(),
                _ => panic!("unexpected item"),
            })
            .collect()
    }

    #[test]
    fn anc_radio_group_selects_the_current_mode() {
        let MenuItem::RadioGroup(group) = anc_radio_group(&ready(None, Some(Anc::TalkThru))) else {
            panic!("expected a radio group");
        };
        assert_eq!(group.selected, 2);
    }

    #[test]
    fn sidetone_radio_group_defaults_to_off_when_unknown() {
        let MenuItem::RadioGroup(group) = sidetone_radio_group(&ready(None, None)) else {
            panic!("expected a radio group");
        };
        assert_eq!(group.selected, 0);
    }
}
