//! Command-line control for JBL Quantum 810 and 650 Wireless headsets.
//!
//! Every command except `devices` (a plain hidraw enumeration, with no
//! device access) goes through the `quantumengined` service over
//! D-Bus, starting it if it is not already running — this CLI never opens
//! the headset itself. See `quantumengine-dbus` for the shared contract.

mod dbus;

use jbl_quantum::models::Feature;
use jbl_quantum::{Colour, Effect, Headset, Zone, MAX_SLOTS};
use quantumengine_dbus::{HeadsetProxyBlocking, ZoneLightingArg};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
quantumenginectl — control a JBL Quantum 810 or 650 Wireless headset

USAGE:
    quantumenginectl [--json] <COMMAND>

COMMANDS:
    status                      everything at once (default)
    battery                     battery percentage
    anc [off|on|talkthru]       show or set noise cancelling
    sidetone [off|low|mid|high] show or set microphone monitoring
    mic                         whether the microphone is live
    mute [on|off]               show or set the headset's own microphone mute
                                (Quantum 650)
    auto-off [never|30|60|120]  show or set the minutes without sound before
                                the headset switches off (Quantum 650)
    dial                        game/chat dial position, 0-16
    chatmix [on|off]            show or set a separate output for voice chat
                                that the dial turns up and down against
                                everything else (Quantum 650)
    lights [on|off]             show or set the lights
    rgb <zone> <effect> <colour>...
                                configure lighting and switch it on
    watch                       stream state changes until interrupted
    devices                     list detected dongles
    models                      every model QuantumEngine knows, and what
                                works on each
    eq [on|off|<profile>]       show or set the equalizer
    eq list                     list the EQ profiles
    eq tuning [off|stereo|surround]
                                JBL's headset tuning under the profile
    eq import <file> [name]     add a profile from an AutoEQ / Equalizer APO
                                ParametricEQ.txt or an EasyEffects preset
    eq bands [profile]          list a profile's bands (default: current)
    eq delete <profile>         delete one of your own profiles
    surround [on|off]           show or set virtual 7.1 surround
    volume [0-150]              show or set the headset's output volume in
                                percent; above 100 is a boost that can distort
    unverified                  show a headset model this isn't verified on
    unverified probe [--envelope]
                                read-only report of what it answers to, to
                                paste into an issue (--envelope sends 0x88 GET
                                queries only, changing no settings)
    unverified access           allow access to it (asks for your password)
    unverified use [on|off]     use it read-only, or stop
    unverified allow <feature>...
                                allow writes: anc, sidetone, lights, or none
    update                      check GitHub for a newer release
    update install              install it (asks for your password)
    update checks [on|off]      show or set the daily update check

    rgb zones:    logo, ring, both
    rgb effects:  solid, breathing, wave, glitch (logo and ring);
                  spin-clockwise, spin-counter-clockwise, rise (ring only)
    rgb colours:  1-5 hex colours, e.g. '#ff0000'
    rgb options:  --brightness N   (0-100, default 100; dims solid colours only)
                  --speed N        (25-100, higher is faster; default 50)

OPTIONS:
    --json      machine-readable output
    -h, --help  this help
";

/// How often `watch` re-reads state looking for a change.
const WATCH_POLL_EVERY: Duration = Duration::from_millis(150);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut rest: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => rest.push(arg),
        }
    }

    match run(&rest, json) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("quantumenginectl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String], json: bool) -> Result<(), String> {
    let (command, params) = args
        .split_first()
        .map_or(("status", &[] as &[String]), |(c, p)| (c.as_str(), p));

    if command == "models" {
        cmd_models(json);
        return Ok(());
    }

    if command == "devices" {
        let nodes = Headset::discover().map_err(|e| e.to_string())?;
        if json {
            let entries: Vec<String> = nodes
                .iter()
                .map(|n| {
                    format!(
                        "{{\"path\":\"{}\",\"name\":\"{}\"}}",
                        n.path.display(),
                        escape(&n.name)
                    )
                })
                .collect();
            println!("[{}]", entries.join(","));
        } else if nodes.is_empty() {
            println!("{}", jbl_quantum::Error::NotFound);
        } else {
            for n in &nodes {
                println!("{}  {}", n.path.display(), n.name);
            }
        }
        return Ok(());
    }

    let proxy = dbus::connect()?;

    match command {
        "status" => cmd_status(&proxy, json)?,
        "battery" => {
            require_ready(&proxy)?;
            let pct = proxy.battery().map_err(dbus_err)?;
            if json {
                println!("{{\"battery_percent\":{pct}}}");
            } else {
                println!("{pct}%");
            }
        }
        "anc" => match params.first() {
            None => {
                let mode = proxy.anc().map_err(dbus_err)?;
                emit(json, "anc", &mode);
            }
            Some(value) => {
                parse_anc(value)?;
                let mode = proxy.set_anc(value).map_err(dbus_err)?;
                emit(json, "anc", &mode);
            }
        },
        "sidetone" => match params.first() {
            None => {
                let level = proxy.sidetone().map_err(dbus_err)?;
                emit(json, "sidetone", &level);
            }
            Some(value) => {
                parse_sidetone(value)?;
                let level = proxy.set_sidetone(value).map_err(dbus_err)?;
                emit(json, "sidetone", &level);
            }
        },
        "mic" => {
            let active = proxy.mic_active().map_err(dbus_err)?;
            if json {
                println!("{{\"mic_active\":{active}}}");
            } else {
                println!("{}", if active { "active" } else { "inactive" });
            }
        }
        "mute" => {
            require_ready(&proxy)?;
            if !proxy.can_mute_mic().map_err(dbus_err)? {
                return Err("this headset can't be muted from here; use its own button".into());
            }
            let muted = match params.first() {
                None => proxy.mic_muted().map_err(dbus_err)?,
                Some(value) => proxy.set_mic_muted(parse_on_off(value)?).map_err(dbus_err)?,
            };
            emit(json, "mic_muted", if muted { "on" } else { "off" });
        }
        "auto-off" => {
            require_ready(&proxy)?;
            let choices = proxy.auto_off_choices().map_err(dbus_err)?;
            if choices.is_empty() {
                return Err("this headset has no automatic power-off setting".into());
            }
            let minutes = match params.first() {
                None => proxy.auto_off().map_err(dbus_err)?,
                Some(value) => proxy.set_auto_off(parse_auto_off(value, &choices)?).map_err(dbus_err)?,
            };
            if json {
                println!("{{\"auto_off_minutes\":{minutes}}}");
            } else {
                println!("{}", auto_off_label(minutes));
            }
        }
        "dial" => {
            let pos = proxy.dial().map_err(dbus_err)?;
            if json {
                println!("{{\"dial\":{pos},\"label\":\"{}\"}}", dial_label(pos));
            } else {
                println!("{pos} ({})", dial_label(pos));
            }
        }
        "lights" => match params.first() {
            None => {
                let on = proxy.lights_on().map_err(dbus_err)?;
                emit(json, "lights", if on { "on" } else { "off" });
            }
            Some(value) => {
                let on = parse_on_off(value)?;
                let on = proxy.set_lights(on).map_err(dbus_err)?;
                emit(json, "lights", if on { "on" } else { "off" });
            }
        },
        "rgb" => {
            require_ready(&proxy)?;
            cmd_rgb(&proxy, params)?;
            emit(json, "lighting", "applied");
        }
        "watch" => cmd_watch(&proxy, json)?,
        "eq" => cmd_eq(&proxy, params, json)?,
        "surround" => cmd_surround(&proxy, params, json)?,
        "chatmix" => cmd_chat_mix(&proxy, params, json)?,
        "volume" => cmd_volume(&proxy, params, json)?,
        "unverified" => cmd_unverified(&proxy, params, json)?,
        "update" => cmd_update(&proxy, params, json)?,
        other => return Err(format!("unknown command '{other}' (try --help)")),
    }
    Ok(())
}

/// Fails with the same wording `Headset::open_first` used to give when
/// there was no live link, instead of silently showing default values.
fn require_ready(proxy: &HeadsetProxyBlocking) -> Result<(), String> {
    match proxy.link().map_err(dbus_err)?.as_str() {
        "ready" => Ok(()),
        "no_dongle" => Err(jbl_quantum::Error::NotFound.to_string()),
        "no_access" => Err(proxy.link_detail().unwrap_or_default()),
        "unverified" => Err("this headset model isn't verified; see `quantumenginectl unverified`".into()),
        _ => Err(jbl_quantum::Error::NotConnected.to_string()),
    }
}

fn cmd_status(proxy: &HeadsetProxyBlocking, json: bool) -> Result<(), String> {
    let link = proxy.link().map_err(dbus_err)?;
    let battery = proxy.battery().map_err(dbus_err)?;
    let anc = proxy.anc().map_err(dbus_err)?;
    let sidetone = proxy.sidetone().map_err(dbus_err)?;
    let mic_active = proxy.mic_active().map_err(dbus_err)?;
    // An older service has none of these four.
    let charging = proxy.charging().unwrap_or(false);
    let can_mute = proxy.can_mute_mic().unwrap_or(false);
    let mic_muted = proxy.mic_muted().unwrap_or(false);
    let auto_off_choices = proxy.auto_off_choices().unwrap_or_default();
    let auto_off = proxy.auto_off().unwrap_or(0);
    let dial = proxy.dial().map_err(dbus_err)?;
    let lights_on = proxy.lights_on().map_err(dbus_err)?;
    let device_name = proxy.device_name().map_err(dbus_err)?;
    let serial = proxy.serial().map_err(dbus_err)?;
    let firmware = proxy.firmware().map_err(dbus_err)?;
    let eq = Eq::read(proxy)?;
    let surround = Surround::read(proxy)?;
    let chat_mix = ChatMix::read(proxy);
    let update = UpdateInfo::read(proxy)?;
    // The headset being served, or else an unverified one that is plugged in.
    // An older service has neither property.
    let model_id = match proxy.model_id().unwrap_or_default() {
        id if id.is_empty() => proxy.unverified_device().unwrap_or_default(),
        id => id,
    };
    let model = jbl_quantum::models::lookup_id(&model_id);

    if json {
        let fw: Vec<String> = firmware.iter().map(|f| format!("\"{f}\"")).collect();
        println!(
            "{{\"link\":\"{link}\",\"battery_percent\":{battery},\"charging\":{charging},\"can_mute_mic\":{can_mute},\"mic_muted\":{mic_muted},\
             \"auto_off_minutes\":{},\"auto_off_choices\":[{}],\"anc\":\"{anc}\",\"sidetone\":\"{sidetone}\",\
             \"mic_active\":{mic_active},\"dial\":{dial},\"lights_on\":{lights_on},\"device_name\":\"{}\",\"serial\":\"{}\",\"firmware\":[{}],\
             \"eq\":{},\"surround\":{},\"chat_mix\":{},\"volume\":{},\"update\":{},\"model\":{}}}",
            if auto_off_choices.is_empty() { "null".into() } else { auto_off.to_string() },
            auto_off_choices.iter().map(u16::to_string).collect::<Vec<_>>().join(","),
            escape(&device_name),
            escape(&serial),
            fw.join(","),
            eq.json(),
            surround.json(),
            chat_mix.as_ref().map_or("null".into(), ChatMix::json),
            volume_json(proxy),
            update.json(),
            model_json(&model_id, model)
        );
    } else {
        if link != "ready" {
            println!("headset:   {}", link_note(&link));
            println!("           values below are defaults until it reconnects");
        }
        let lacks = |f: Feature| model.is_some_and(|m| !has(m, f));
        if model.is_some_and(|m| m.family == jbl_quantum::models::Family::Wired) {
            println!("power:     wired (no battery or noise control)");
        } else {
            println!("battery:   {battery}%{}", if charging { " (charging)" } else { "" });
            if !lacks(Feature::NoiseControl) {
                println!("anc:       {anc}");
            }
        }
        if !lacks(Feature::Sidetone) {
            println!("sidetone:  {sidetone}");
        }
        println!(
            "mic:       {}{}",
            if mic_active { "active" } else { "inactive" },
            if can_mute && mic_muted { " (muted on the headset)" } else { "" }
        );
        if !auto_off_choices.is_empty() {
            println!("auto-off:  {}", auto_off_label(auto_off));
        }
        println!("dial:      {dial} ({})", dial_label(dial));
        if !lacks(Feature::Lights) {
            println!("lights:    {}", if lights_on { "on" } else { "off" });
        }
        if !device_name.is_empty() {
            println!("paired to: {device_name}");
        }
        println!("serial:    {serial}");
        println!("firmware:  {}", firmware.join(", "));
        if let Some(m) = model {
            println!("model:     JBL {} ({})", m.name, if m.verified() { "verified" } else { "unverified" });
        }
        println!("eq:        {}", eq.summary());
        println!("surround:  {}", surround.summary());
        if let Some(chat_mix) = &chat_mix {
            println!("chat mix:  {}", chat_mix.summary());
        }
        if let (Ok(true), Ok(percent)) = (proxy.volume_available(), proxy.volume()) {
            println!("volume:    {percent}%");
        }
        if !update.available.is_empty() {
            println!("update:    {} available (you have {})", update.available, update.version);
        }
    }
    Ok(())
}

struct Eq {
    enabled: bool,
    profile: String,
    profiles: Vec<String>,
    tuning: String,
    status: String,
}

impl Eq {
    fn read(proxy: &HeadsetProxyBlocking) -> Result<Self, String> {
        Ok(Self {
            enabled: proxy.eq_enabled().map_err(dbus_err)?,
            profile: proxy.eq_profile().map_err(dbus_err)?,
            profiles: proxy.eq_profiles().map_err(dbus_err)?,
            tuning: proxy.eq_correction().map_err(dbus_err)?,
            status: proxy.eq_status().map_err(dbus_err)?,
        })
    }

    fn summary(&self) -> String {
        let state = if self.enabled { "on" } else { "off" };
        let mut text = format!("{state}, {} (headset tuning: {})", self.profile, self.tuning);
        if !self.status.is_empty() {
            text.push_str(&format!(" — {}", self.status));
        }
        text
    }

    fn json(&self) -> String {
        let profiles: Vec<String> = self.profiles.iter().map(|p| format!("\"{}\"", escape(p))).collect();
        format!(
            "{{\"enabled\":{},\"profile\":\"{}\",\"tuning\":\"{}\",\"status\":\"{}\",\"profiles\":[{}]}}",
            self.enabled,
            escape(&self.profile),
            escape(&self.tuning),
            escape(&self.status),
            profiles.join(",")
        )
    }
}

struct Surround {
    enabled: bool,
    status: String,
}

impl Surround {
    fn read(proxy: &HeadsetProxyBlocking) -> Result<Self, String> {
        Ok(Self {
            enabled: proxy.surround_enabled().map_err(dbus_err)?,
            status: proxy.surround_status().map_err(dbus_err)?,
        })
    }

    fn summary(&self) -> String {
        let mut text = if self.enabled { "on (virtual 7.1)" } else { "off" }.to_string();
        if !self.status.is_empty() {
            text.push_str(&format!(" — {}", self.status));
        }
        text
    }

    fn json(&self) -> String {
        format!("{{\"enabled\":{},\"status\":\"{}\"}}", self.enabled, escape(&self.status))
    }
}

fn cmd_surround(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    match params.first().map(String::as_str) {
        None => {}
        Some("on") => drop(proxy.set_surround_enabled(true).map_err(dbus_err)?),
        Some("off") => drop(proxy.set_surround_enabled(false).map_err(dbus_err)?),
        Some(other) => return Err(format!("surround takes on or off, not '{other}'")),
    }
    let surround = Surround::read(proxy)?;
    if json {
        println!("{}", surround.json());
    } else {
        println!("{}", surround.summary());
    }
    Ok(())
}

struct ChatMix {
    enabled: bool,
    status: String,
}

impl ChatMix {
    /// Nothing for a headset that mixes game and chat by itself, or from a
    /// service too old to do it.
    fn read(proxy: &HeadsetProxyBlocking) -> Option<Self> {
        proxy.can_mix_chat().unwrap_or(false).then(|| Self {
            enabled: proxy.chat_mix_enabled().unwrap_or(false),
            status: proxy.chat_mix_status().unwrap_or_default(),
        })
    }

    fn summary(&self) -> String {
        let mut text = if self.enabled { "on (QuantumEngine Chat)" } else { "off" }.to_string();
        if !self.status.is_empty() {
            text.push_str(&format!(" — {}", self.status));
        }
        text
    }

    fn json(&self) -> String {
        format!("{{\"enabled\":{},\"status\":\"{}\"}}", self.enabled, escape(&self.status))
    }
}

fn cmd_chat_mix(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    match params.first().map(String::as_str) {
        None => {}
        Some("on") => drop(proxy.set_chat_mix_enabled(true).map_err(dbus_err)?),
        Some("off") => drop(proxy.set_chat_mix_enabled(false).map_err(dbus_err)?),
        Some(other) => return Err(format!("chatmix takes on or off, not '{other}'")),
    }
    let chat_mix = ChatMix::read(proxy).ok_or("this headset mixes game and chat by itself, or it is off")?;
    println!("{}", if json { chat_mix.json() } else { chat_mix.summary() });
    Ok(())
}

/// The headset output's volume. An older service has no volume to show.
fn cmd_volume(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    if let Some(value) = params.first() {
        let percent: u32 = value
            .trim_end_matches('%')
            .parse()
            .ok()
            .filter(|p| *p <= 150)
            .ok_or_else(|| format!("volume takes a percentage from 0 to 150, not '{value}'"))?;
        proxy.set_volume(percent).map_err(dbus_err)?;
    }
    if !proxy.volume_available().map_err(dbus_err)? {
        return Err("there is no headset output to show the volume of".into());
    }
    let percent = proxy.volume().map_err(dbus_err)?;
    if json {
        println!("{{\"percent\":{percent}}}");
    } else {
        println!("volume:    {percent}%{}", if percent > 100 { " (boosted)" } else { "" });
    }
    Ok(())
}

/// An unverified model: show it, check it with reads only, and opt in.
fn cmd_unverified(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    let id = proxy.unverified_device().map_err(dbus_err)?;
    if id.is_empty() {
        return if json {
            println!("{{\"device\":\"\"}}");
            Ok(())
        } else {
            Err("no unverified headset is plugged in".into())
        };
    }
    match params.first().map(String::as_str) {
        None => {}
        Some("probe") => {
            let text = match params.get(1).map(String::as_str) {
                None => proxy.probe_unverified().map_err(dbus_err)?,
                Some("--envelope") => proxy.probe_unverified_envelope().map_err(dbus_err)?,
                Some(other) => return Err(format!("unknown probe option '{other}' (try: unverified probe [--envelope])")),
            };
            print!("{text}");
            return Ok(());
        }
        Some("access") => {
            let (vid, pid) = jbl_quantum::access::parse_id(&id).ok_or("unreadable device id")?;
            println!("Adding a udev rule for {id} only. Your password is asked for.");
            jbl_quantum::access::grant(vid, pid)?;
            println!("Done. Run `quantumenginectl unverified probe` to see what it answers.");
            return Ok(());
        }
        Some("use") => {
            let on = match params.get(1).map(String::as_str) {
                Some("on") => true,
                Some("off") => false,
                _ => return Err("usage: quantumenginectl unverified use on|off".into()),
            };
            let allowed = proxy.unverified_allowed().map_err(dbus_err)?;
            proxy.set_unverified(on, allowed).map_err(dbus_err)?;
        }
        Some("allow") => {
            let features: Vec<String> = params[1..].iter().filter(|f| *f != "none").cloned().collect();
            if params.len() < 2 {
                return Err("usage: quantumenginectl unverified allow <anc|sidetone|lights>... | none".into());
            }
            let in_use = proxy.unverified_in_use().map_err(dbus_err)?;
            proxy.set_unverified(in_use, features).map_err(dbus_err)?;
        }
        Some(other) => return Err(format!("unknown unverified command '{other}' (probe, access, use, allow)")),
    }
    // Let the service apply the change before showing it.
    std::thread::sleep(Duration::from_millis(300));
    let name = proxy.unverified_name().map_err(dbus_err)?;
    let access = proxy.unverified_access().map_err(dbus_err)?;
    let in_use = proxy.unverified_in_use().map_err(dbus_err)?;
    let allowed = proxy.unverified_allowed().map_err(dbus_err)?;
    if json {
        let list: Vec<String> = allowed.iter().map(|a| format!("\"{a}\"")).collect();
        println!(
            "{{\"device\":\"{id}\",\"name\":\"{}\",\"access\":\"{}\",\"in_use\":{in_use},\"allowed\":[{}]}}",
            escape(&name),
            escape(&access),
            list.join(",")
        );
    } else {
        println!("device:    {id} {name} (not verified)");
        if let Some(m) = jbl_quantum::models::lookup_id(&id) {
            println!("family:    {}, {}", m.family.label(), m.kind().as_str());
            if let Some(f) = m.features {
                for x in Feature::ALL {
                    let s = f.get(x);
                    let note = if s.note.is_empty() { String::new() } else { format!(": {}", s.note) };
                    println!("  {:<20} {}{note}", x.label(), s.status.label());
                }
            }
        }
        println!("in use:    {}", if in_use { "yes, read-only except what's allowed" } else { "no" });
        println!("allowed:   {}", if allowed.is_empty() { "nothing (read-only)".to_string() } else { allowed.join(", ") });
        if !access.is_empty() {
            println!("access:    {access}");
        }
    }
    Ok(())
}

/// A model as JSON for `status`: `null`, or its name, family and whether it's verified.
/// `null` while there is no headset output (or an older service has none).
fn volume_json(proxy: &HeadsetProxyBlocking) -> String {
    match (proxy.volume_available(), proxy.volume()) {
        (Ok(true), Ok(percent)) => format!("{{\"percent\":{percent}}}"),
        _ => "null".into(),
    }
}

fn model_json(id: &str, model: Option<&jbl_quantum::models::Model>) -> String {
    match model {
        None => "null".into(),
        Some(m) => format!(
            "{{\"id\":\"{}\",\"name\":\"JBL {}\",\"family\":\"{}\",\"kind\":\"{}\",\"verified\":{},\
             \"has_noise_control\":{},\"has_lights\":{}}}",
            escape(id),
            escape(m.name),
            m.family.as_str(),
            m.kind().as_str(),
            m.verified(),
            has(m, Feature::NoiseControl),
            has(m, Feature::Lights)
        ),
    }
}

/// Whether the model has a feature at all, whatever is known about how well
/// it works.
fn has(model: &jbl_quantum::models::Model, feature: Feature) -> bool {
    model.features.is_some_and(|f| f.get(feature).status != jbl_quantum::models::Status::Absent)
}

/// Every model in the catalogue, and what's known about each.
fn cmd_models(json: bool) {
    use jbl_quantum::models::{MODELS, VENDOR};
    if json {
        let rows: Vec<String> = MODELS
            .iter()
            .map(|m| {
                let ids: Vec<String> = m.ids.iter().map(|p| format!("\"{VENDOR:04x}:{p:04x}\"")).collect();
                let features = match m.features {
                    None => "null".to_string(),
                    Some(f) => {
                        let items: Vec<String> = Feature::ALL
                            .iter()
                            .map(|&x| {
                                let s = f.get(x);
                                format!(
                                    "\"{}\":{{\"status\":\"{}\",\"note\":\"{}\",\"source\":\"{}\"}}",
                                    x.as_str(),
                                    s.status.as_str(),
                                    escape(s.note),
                                    escape(s.source)
                                )
                            })
                            .collect();
                        format!("{{{}}}", items.join(","))
                    }
                };
                format!(
                    "{{\"name\":\"JBL {}\",\"ids\":[{}],\"family\":\"{}\",\"kind\":\"{}\",\"verified\":{},\"features\":{features}}}",
                    escape(m.name),
                    ids.join(","),
                    m.family.as_str(),
                    m.kind().as_str(),
                    m.verified()
                )
            })
            .collect();
        println!("[{}]", rows.join(","));
        return;
    }
    for m in MODELS {
        let ids: Vec<String> = m.ids.iter().map(|p| format!("{VENDOR:04x}:{p:04x}")).collect();
        let state = match m.features {
            None => format!("not a headset ({})", m.kind().as_str()),
            Some(_) if m.verified() => "verified".into(),
            Some(f) => {
                let known: Vec<String> = Feature::ALL
                    .iter()
                    .filter(|&&x| f.get(x).status != jbl_quantum::models::Status::Untested)
                    .map(|&x| format!("{} {}", x.as_str(), f.get(x).status.as_str()))
                    .collect();
                if known.is_empty() { "untested".into() } else { format!("unverified: {}", known.join(", ")) }
            }
        };
        println!("{:<36} {:<18} {:<40} {state}", format!("JBL {}", m.name), m.family.label(), ids.join(" "));
    }
}

struct UpdateInfo {
    version: String,
    available: String,
    url: String,
    can_install: bool,
    busy: bool,
    status: String,
}

impl UpdateInfo {
    fn read(proxy: &HeadsetProxyBlocking) -> Result<Self, String> {
        Ok(Self {
            version: proxy.version().map_err(dbus_err)?,
            available: proxy.update_version().map_err(dbus_err)?,
            url: proxy.update_url().map_err(dbus_err)?,
            can_install: proxy.update_can_install().map_err(dbus_err)?,
            busy: proxy.update_busy().map_err(dbus_err)?,
            status: proxy.update_status().map_err(dbus_err)?,
        })
    }

    fn json(&self) -> String {
        format!(
            "{{\"version\":\"{}\",\"available\":\"{}\",\"url\":\"{}\",\"can_install\":{},\"busy\":{},\"status\":\"{}\"}}",
            escape(&self.version),
            escape(&self.available),
            escape(&self.url),
            self.can_install,
            self.busy,
            escape(&self.status)
        )
    }
}

fn cmd_eq(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    match params.first().map(String::as_str) {
        None => {}
        Some("on") => drop(proxy.set_eq_enabled(true).map_err(dbus_err)?),
        Some("off") => drop(proxy.set_eq_enabled(false).map_err(dbus_err)?),
        Some("list") => {
            let eq = Eq::read(proxy)?;
            if json {
                let names: Vec<String> = eq.profiles.iter().map(|p| format!("\"{}\"", escape(p))).collect();
                println!("[{}]", names.join(","));
            } else {
                let custom = proxy.eq_custom_profiles().map_err(dbus_err)?;
                for p in &eq.profiles {
                    let mine = if custom.contains(p) { "  (yours)" } else { "" };
                    println!("{} {p}{mine}", if *p == eq.profile { "*" } else { " " });
                }
            }
            return Ok(());
        }
        Some("import") => {
            let file = params.get(1).ok_or("eq import needs a file")?;
            let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
            let name = match params.get(2..).filter(|rest| !rest.is_empty()) {
                Some(rest) => rest.join(" "),
                None => std::path::Path::new(file)
                    .file_stem()
                    .map_or_else(|| "Imported".into(), |s| s.to_string_lossy().replace(['_', '-'], " ")),
            };
            let saved = proxy.import_eq_profile(&name, &text).map_err(dbus_err)?;
            if !json {
                println!("imported as \"{saved}\"");
            }
        }
        Some("delete") => {
            let name = params[1..].join(" ");
            if name.is_empty() {
                return Err("eq delete needs a profile name".into());
            }
            proxy.delete_eq_profile(&name).map_err(dbus_err)?;
        }
        Some("bands") => {
            let name = if params.len() > 1 { params[1..].join(" ") } else { proxy.eq_profile().map_err(dbus_err)? };
            let bands = proxy.eq_profile_bands(&name).map_err(dbus_err)?;
            if json {
                let items: Vec<String> = bands
                    .iter()
                    .map(|(t, f, g, q)| format!("{{\"type\":\"{t}\",\"freq\":{f},\"gain\":{g},\"q\":{q}}}"))
                    .collect();
                println!("[{}]", items.join(","));
            } else {
                for (i, (t, f, g, q)) in bands.iter().enumerate() {
                    println!("{:>2}  {t:<9} {f:>8.1} Hz  {g:>+6.1} dB  Q {q:.2}", i + 1);
                }
            }
            return Ok(());
        }
        Some("tuning") => match params.get(1) {
            None => {}
            Some(v) => drop(proxy.set_eq_correction(v).map_err(dbus_err)?),
        },
        // Profile names have spaces, so take everything after `eq`.
        Some(_) => drop(proxy.set_eq_profile(&params.join(" ")).map_err(dbus_err)?),
    }
    let eq = Eq::read(proxy)?;
    if json {
        println!("{}", eq.json());
    } else {
        println!("{}", eq.summary());
        if !eq.enabled && !params.is_empty() && !matches!(params[0].as_str(), "off") {
            println!("(the EQ is off; `quantumenginectl eq on` applies it)");
        }
    }
    Ok(())
}

fn cmd_update(proxy: &HeadsetProxyBlocking, params: &[String], json: bool) -> Result<(), String> {
    match params.first().map(String::as_str) {
        None | Some("check") => {
            proxy.check_for_updates().map_err(dbus_err)?;
            let u = UpdateInfo::read(proxy)?;
            if json {
                println!("{}", u.json());
            } else if u.available.is_empty() {
                println!("QuantumEngine {} is up to date", u.version);
            } else {
                println!("QuantumEngine {} is available (you have {})", u.available, u.version);
                println!("{}", u.url);
                if u.can_install {
                    println!("Install it with: quantumenginectl update install");
                } else {
                    println!("This copy wasn't installed by pacman; update it the way you installed it.");
                }
            }
            Ok(())
        }
        Some("install") => cmd_update_install(proxy),
        Some("checks") => {
            match params.get(1).map(String::as_str) {
                None => {}
                Some(v) => drop(proxy.set_update_checks(parse_on_off(v)?).map_err(dbus_err)?),
            }
            let on = proxy.update_checks().map_err(dbus_err)?;
            emit(json, "update_checks", if on { "on" } else { "off" });
            Ok(())
        }
        Some(other) => Err(format!("unknown update command '{other}' (check, install, checks)")),
    }
}

/// Starts the install and follows it until the service restarts with the new
/// version or reports a failure.
fn cmd_update_install(proxy: &HeadsetProxyBlocking) -> Result<(), String> {
    let available = proxy.check_for_updates().map_err(dbus_err)?;
    if available.is_empty() {
        println!("QuantumEngine {} is up to date", proxy.version().map_err(dbus_err)?);
        return Ok(());
    }
    proxy.install_update().map_err(dbus_err)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(15 * 60);
    let mut last = String::new();
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        let (status, busy, version) = match (proxy.update_status(), proxy.update_busy(), proxy.version()) {
            (Ok(s), Ok(b), Ok(v)) => (s, b, v),
            // The old service has exited and the new one isn't up yet.
            _ => continue,
        };
        if version == available {
            println!("QuantumEngine {available} is installed and running.");
            return Ok(());
        }
        if status != last && !status.is_empty() {
            println!("{status}");
            last = status.clone();
        }
        if !busy && status.starts_with("Update failed") {
            return Err(status);
        }
    }
    Err("the update is taking too long; check `quantumenginectl update`".into())
}

/// The message of a D-Bus error, without the error name zbus puts in front.
fn dbus_err(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(msg), _) => msg,
        other => other.to_string(),
    }
}

fn link_note(link: &str) -> &'static str {
    match link {
        "no_dongle" => "no dongle plugged in",
        "no_access" => "cannot access the dongle",
        "unverified" => "an unverified model (see `quantumenginectl unverified`)",
        _ => "not connected (dongle present, headset off or out of range)",
    }
}

fn cmd_rgb(proxy: &HeadsetProxyBlocking, params: &[String]) -> Result<(), String> {
    let mut brightness: u8 = 100;
    let mut speed: u8 = 50;
    let mut positional: Vec<&str> = Vec::new();
    let mut it = params.iter();
    while let Some(arg) = it.next() {
        if arg == "--brightness" {
            let value = it.next().ok_or("--brightness needs a value 0-100")?;
            brightness = value.parse().map_err(|_| format!("invalid brightness '{value}'"))?;
        } else if arg == "--speed" {
            let value = it.next().ok_or("--speed needs a value 0-100")?;
            speed = value.parse().ok().filter(|s: &u8| *s <= 100).ok_or_else(|| format!("invalid speed '{value}' (0-100)"))?;
        } else {
            positional.push(arg);
        }
    }

    let [zone_name, effect_name, colours @ ..] = positional.as_slice() else {
        return Err("usage: quantumenginectl rgb <zone> <effect> <colour>... (try --help)".into());
    };

    let zones: &[Zone] = match *zone_name {
        "logo" => &[Zone::Logo],
        "ring" => &[Zone::Ring],
        "notch" => &[Zone::Notch],
        "both" => &[Zone::Logo, Zone::Ring],
        "all" => &Zone::ALL,
        other => return Err(format!("unknown zone '{other}' (logo, ring, notch, both, all)")),
    };

    let effect = Effect::from_name(effect_name).ok_or_else(|| {
        let names: Vec<&str> = Effect::KNOWN.iter().map(|(_, n)| *n).collect();
        format!("unknown effect '{effect_name}' (one of: {})", names.join(", "))
    })?;

    if colours.is_empty() {
        return Err("give at least one colour, e.g. '#ff0000'".into());
    }
    if colours.len() > MAX_SLOTS {
        return Err(format!("at most {MAX_SLOTS} colours, got {}", colours.len()));
    }

    let palette: Vec<Colour> = colours
        .iter()
        .map(|c| Colour::parse_hex(c).ok_or_else(|| format!("invalid colour '{c}' (expected #rrggbb)")))
        .collect::<Result<_, _>>()?;

    let args: Vec<ZoneLightingArg> = zones
        .iter()
        .map(|&zone| ZoneLightingArg {
            zone: match zone {
                Zone::Logo => "logo".to_string(),
                Zone::Ring => "ring".to_string(),
                Zone::Notch => "notch".to_string(),
            },
            brightness,
            speed,
            colours: palette.iter().map(|c| (c.r, c.g, c.b)).collect(),
            effect: effect.0,
        })
        .collect();

    proxy.set_lighting(args).map_err(dbus_err)
}

/// State `watch` compares between polls, since the service exposes changes
/// as properties rather than raw device events — see `quantumengine-dbus`.
/// A physical Bluetooth reconnect or an unrecognised report, which the old
/// direct-hardware `watch` could show, has no property here and so is not
/// visible over D-Bus.
#[derive(Clone, PartialEq)]
struct WatchState {
    link: String,
    battery: u8,
    charging: bool,
    mic_muted: bool,
    auto_off: u16,
    anc: String,
    sidetone: String,
    mic_active: bool,
    dial: u8,
    lights_on: bool,
}

impl WatchState {
    fn read(proxy: &HeadsetProxyBlocking) -> Result<Self, String> {
        Ok(Self {
            link: proxy.link().map_err(dbus_err)?,
            battery: proxy.battery().map_err(dbus_err)?,
            charging: proxy.charging().unwrap_or(false),
            mic_muted: proxy.mic_muted().unwrap_or(false),
            auto_off: proxy.auto_off().unwrap_or(0),
            anc: proxy.anc().map_err(dbus_err)?,
            sidetone: proxy.sidetone().map_err(dbus_err)?,
            mic_active: proxy.mic_active().map_err(dbus_err)?,
            dial: proxy.dial().map_err(dbus_err)?,
            lights_on: proxy.lights_on().map_err(dbus_err)?,
        })
    }
}

fn cmd_watch(proxy: &HeadsetProxyBlocking, json: bool) -> Result<(), String> {
    let mut prev = WatchState::read(proxy)?;
    loop {
        std::thread::sleep(WATCH_POLL_EVERY);
        let cur = WatchState::read(proxy)?;
        if cur.link != prev.link {
            print_watch_event(json, "link", &format!("\"{}\"", cur.link), &format!("link: {}", cur.link));
        }
        if cur.battery != prev.battery {
            print_watch_event(json, "battery", &cur.battery.to_string(), &format!("battery: {}%", cur.battery));
        }
        if cur.charging != prev.charging {
            let text = if cur.charging { "charging" } else { "not charging" };
            print_watch_event(json, "charging", &cur.charging.to_string(), &format!("battery: {text}"));
        }
        if cur.mic_muted != prev.mic_muted {
            let text = if cur.mic_muted { "on" } else { "off" };
            print_watch_event(json, "mic_muted", &cur.mic_muted.to_string(), &format!("mute: {text}"));
        }
        if cur.auto_off != prev.auto_off {
            let text = format!("auto-off: {}", auto_off_label(cur.auto_off));
            print_watch_event(json, "auto_off_minutes", &cur.auto_off.to_string(), &text);
        }
        if cur.anc != prev.anc {
            print_watch_event(json, "anc", &format!("\"{}\"", cur.anc), &format!("anc: {}", cur.anc));
        }
        if cur.sidetone != prev.sidetone {
            print_watch_event(json, "sidetone", &format!("\"{}\"", cur.sidetone), &format!("sidetone: {}", cur.sidetone));
        }
        if cur.mic_active != prev.mic_active {
            let text = if cur.mic_active { "active" } else { "inactive" };
            print_watch_event(json, "mic_active", &cur.mic_active.to_string(), &format!("mic: {text}"));
        }
        if cur.dial != prev.dial {
            print_watch_event(json, "dial", &cur.dial.to_string(), &format!("dial: {} ({})", cur.dial, dial_label(cur.dial)));
        }
        if cur.lights_on != prev.lights_on {
            let text = if cur.lights_on { "on" } else { "off" };
            print_watch_event(json, "lights", &cur.lights_on.to_string(), &format!("lights: {text}"));
        }
        prev = cur;
    }
}

fn print_watch_event(json: bool, key: &str, json_value: &str, text: &str) {
    if json {
        println!("{{\"event\":\"{key}\",\"value\":{json_value}}}");
    } else {
        println!("{}  {text}", clock());
    }
}

fn emit(json: bool, key: &str, value: &str) {
    if json {
        println!("{{\"{key}\":\"{value}\"}}");
    } else {
        println!("{value}");
    }
}

fn dial_label(pos: u8) -> &'static str {
    match pos {
        0 => "full chat",
        1..=7 => "chat",
        8 => "centre",
        9..=15 => "game",
        _ => "full game",
    }
}

/// Local wall-clock time as HH:MM:SS, without pulling in a date crate.
fn clock() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Validates an ANC value locally, so a typo fails fast without waiting on
/// the service. The service parses it again regardless (see
/// `dbus_service::parse_anc`), since it must trust no other caller either.
fn parse_anc(value: &str) -> Result<(), String> {
    match value {
        "off" | "on" => Ok(()),
        "talkthru" => Ok(()),
        other => Err(format!("unknown anc mode '{other}' (off, on, talkthru)")),
    }
}

fn parse_sidetone(value: &str) -> Result<(), String> {
    match value {
        "off" | "low" | "mid" | "high" => Ok(()),
        other => Err(format!("unknown sidetone level '{other}' (off, low, mid, high)")),
    }
}

/// Minutes for `auto-off`, one of the headset's own choices.
fn parse_auto_off(value: &str, choices: &[u16]) -> Result<u16, String> {
    let minutes = if value == "never" { Some(0) } else { value.parse().ok() };
    minutes.filter(|m| choices.contains(m)).ok_or_else(|| {
        let known: Vec<String> =
            choices.iter().map(|&m| if m == 0 { "never".into() } else { m.to_string() }).collect();
        format!("unknown auto-off time '{value}' ({})", known.join(", "))
    })
}

fn auto_off_label(minutes: u16) -> String {
    match minutes {
        0 => "never".into(),
        m => format!("after {m} minutes without sound"),
    }
}

fn parse_on_off(value: &str) -> Result<bool, String> {
    match value {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        other => Err(format!("expected on or off, got '{other}'")),
    }
}
