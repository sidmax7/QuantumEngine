//! The lighting the user last set up, and saved lighting presets. The headset
//! can't report its lighting, so the window remembers what it last applied in
//! `$XDG_CONFIG_HOME/quantumengine/lighting.json`, and user presets in
//! `$XDG_CONFIG_HOME/quantumengine/lighting_presets.json`.

use crate::dto::{LightingDto, LightingPresetDto, ZoneDto};
use jbl_quantum::{Effect, MAX_SLOTS};
use std::path::{Path, PathBuf};

const MAX_PRESET_NAME_LEN: usize = 40;

impl Default for LightingDto {
    fn default() -> Self {
        let zone = ZoneDto::default_zone();
        Self { logo: zone.clone(), ring: zone.clone(), notch: zone }
    }
}

fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("quantumengine"))
}

fn path() -> Option<PathBuf> {
    Some(config_dir()?.join("lighting.json"))
}

fn presets_path() -> Option<PathBuf> {
    Some(config_dir()?.join("lighting_presets.json"))
}

/// Starter presets shipped with the app. Read-only in the UI; users can save
/// their own copy under a new name.
pub fn builtin_presets() -> Vec<LightingPresetDto> {
    let zone = |effect: Effect, speed: u8, brightness: u8, colours: &[&str]| ZoneDto {
        brightness,
        speed,
        colours: colours.iter().map(|c| (*c).to_string()).collect(),
        effect: effect.0,
    };
    vec![
        LightingPresetDto {
            name: "Violet pulse".into(),
            builtin: true,
            lighting: LightingDto {
                ring: zone(Effect::BREATHING, 50, 100, &["#8a3cff", "#5a20c8"]),
                logo: zone(Effect::BREATHING, 50, 100, &["#a46bff"]),
                notch: zone(Effect::BREATHING, 50, 100, &["#8a3cff"]),
            },
        },
        LightingPresetDto {
            name: "Ice wave".into(),
            builtin: true,
            lighting: LightingDto {
                ring: zone(Effect::SPIN_CLOCKWISE, 50, 100, &["#2fb7ff", "#8a3cff"]),
                logo: zone(Effect::SOLID, 50, 90, &["#d8f3ff"]),
                notch: zone(Effect::WAVE, 50, 100, &["#2fb7ff"]),
            },
        },
        LightingPresetDto {
            name: "Warm amber".into(),
            builtin: true,
            lighting: LightingDto {
                ring: zone(Effect::BREATHING, 25, 100, &["#ff8c32", "#ff5226"]),
                logo: zone(Effect::SOLID, 50, 80, &["#ffd2a1"]),
                notch: zone(Effect::SOLID, 50, 80, &["#ff8c32"]),
            },
        },
        LightingPresetDto {
            name: "Soft white".into(),
            builtin: true,
            lighting: LightingDto {
                ring: zone(Effect::SOLID, 50, 60, &["#ece8e1"]),
                logo: zone(Effect::SOLID, 50, 45, &["#ece8e1"]),
                notch: zone(Effect::SOLID, 50, 45, &["#ece8e1"]),
            },
        },
        LightingPresetDto {
            name: "Neon drift".into(),
            builtin: true,
            lighting: LightingDto {
                ring: zone(Effect::WAVE, 75, 100, &["#ff4d6d", "#a46bff", "#2fb7ff"]),
                logo: zone(Effect::BREATHING, 50, 100, &["#ff4d6d", "#2fb7ff"]),
                notch: zone(Effect::BREATHING, 50, 100, &["#a46bff"]),
            },
        },
    ]
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredPreset {
    name: String,
    lighting: LightingDto,
}

fn load_user_presets_from(path: &Path) -> Vec<StoredPreset> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    let Ok(items) = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes) else {
        return Vec::new();
    };
    let builtins = builtin_presets();
    let mut out: Vec<StoredPreset> = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(|n| n.as_str()).map(str::trim) else {
            continue;
        };
        if name.is_empty() || name.chars().count() > MAX_PRESET_NAME_LEN {
            continue;
        }
        if builtins.iter().any(|b| b.name.eq_ignore_ascii_case(name))
            || out.iter().any(|p| p.name.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let Some(raw_lighting) = item.get("lighting").cloned() else { continue };
        let Ok(lighting) = serde_json::from_value::<LightingDto>(migrate(raw_lighting)) else {
            continue;
        };
        let Ok(lighting) = validate(lighting) else { continue };
        out.push(StoredPreset { name: name.to_string(), lighting });
    }
    out
}

fn save_user_presets_to(path: &Path, presets: &[StoredPreset]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Cannot save lighting presets: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(presets).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("Cannot save lighting presets: {e}"))
}

fn combine_presets(user: Vec<StoredPreset>) -> Vec<LightingPresetDto> {
    let mut all = builtin_presets();
    all.extend(user.into_iter().map(|p| LightingPresetDto {
        name: p.name,
        builtin: false,
        lighting: p.lighting,
    }));
    all
}

fn validate_preset_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Enter a name for the preset.".into());
    }
    if trimmed.chars().count() > MAX_PRESET_NAME_LEN {
        return Err(format!("Preset names can be up to {MAX_PRESET_NAME_LEN} characters."));
    }
    Ok(trimmed.to_string())
}

fn normalize_zone(mut zone: ZoneDto) -> Result<ZoneDto, String> {
    for c in &mut zone.colours {
        let (r, g, b) = parse_hex(c)?;
        *c = format!("#{r:02x}{g:02x}{b:02x}");
    }
    Ok(zone)
}

fn normalize_lighting(mut lighting: LightingDto) -> Result<LightingDto, String> {
    lighting = validate(lighting)?;
    lighting.logo = normalize_zone(lighting.logo)?;
    lighting.ring = normalize_zone(lighting.ring)?;
    lighting.notch = normalize_zone(lighting.notch)?;
    Ok(lighting)
}

fn save_preset_at(
    path: &Path,
    original: &str,
    name: &str,
    lighting: LightingDto,
) -> Result<Vec<LightingPresetDto>, String> {
    let name = validate_preset_name(name)?;
    let original = original.trim();
    let lighting = normalize_lighting(lighting)?;
    let builtins = builtin_presets();
    if !original.is_empty() && builtins.iter().any(|b| b.name.eq_ignore_ascii_case(original)) {
        return Err("Built-in presets can't be changed. Save a copy instead.".into());
    }
    if builtins.iter().any(|b| b.name.eq_ignore_ascii_case(&name)) {
        return Err(format!("“{name}” is a built-in preset name. Pick another name."));
    }

    let mut user = load_user_presets_from(path);
    if !original.is_empty() {
        let Some(pos) = user.iter().position(|p| p.name.eq_ignore_ascii_case(original)) else {
            return Err(format!("Preset “{original}” wasn't found."));
        };
        if user
            .iter()
            .enumerate()
            .any(|(i, p)| i != pos && p.name.eq_ignore_ascii_case(&name))
        {
            return Err(format!("A preset named “{name}” already exists."));
        }
        user[pos] = StoredPreset { name, lighting };
    } else {
        if user.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
            return Err(format!("A preset named “{name}” already exists."));
        }
        user.push(StoredPreset { name, lighting });
    }
    save_user_presets_to(path, &user)?;
    Ok(combine_presets(user))
}

fn delete_preset_at(path: &Path, name: &str) -> Result<Vec<LightingPresetDto>, String> {
    let name = name.trim();
    if builtin_presets().iter().any(|b| b.name.eq_ignore_ascii_case(name)) {
        return Err("Built-in presets can't be deleted.".into());
    }
    let mut user = load_user_presets_from(path);
    let before = user.len();
    user.retain(|p| !p.name.eq_ignore_ascii_case(name));
    if user.len() == before {
        return Err(format!("Preset “{name}” wasn't found."));
    }
    save_user_presets_to(path, &user)?;
    Ok(combine_presets(user))
}

pub fn load_presets() -> Vec<LightingPresetDto> {
    let user = presets_path().map(|p| load_user_presets_from(&p)).unwrap_or_default();
    combine_presets(user)
}

pub fn save_preset(original: &str, name: &str, lighting: LightingDto) -> Result<Vec<LightingPresetDto>, String> {
    let path = presets_path().ok_or("No home directory to save lighting presets in.")?;
    save_preset_at(&path, original, name, lighting)
}

pub fn delete_preset(name: &str) -> Result<Vec<LightingPresetDto>, String> {
    let path = presets_path().ok_or("No home directory to save lighting presets in.")?;
    delete_preset_at(&path, name)
}

pub fn load() -> LightingDto {
    path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .map(migrate)
        .and_then(|v| serde_json::from_value::<LightingDto>(v).ok())
        .and_then(|l| validate(l).ok())
        .unwrap_or_default()
}

/// Lighting saved before 0.4.5 has no `speed`: the byte it called
/// brightness was the animation's period all along (higher is slower), so it
/// becomes the matching speed and the colours stay at full brightness, which
/// looks as before. Effects
/// 7-10 were never real effects and logos can't spin or rise; those become
/// Wave, the closest JBL effect.
fn migrate(mut v: serde_json::Value) -> serde_json::Value {
    for name in ["logo", "ring", "notch"] {
        let Some(zone) = v.get_mut(name).and_then(|z| z.as_object_mut()) else { continue };
        if !zone.contains_key("speed") {
            let old = zone.get("brightness").and_then(|b| b.as_u64()).unwrap_or(100).clamp(25, 100);
            zone.insert("speed".into(), serde_json::json!(125 - old));
            zone.insert("brightness".into(), serde_json::json!(100));
        }
        let effect = zone.get("effect").and_then(|e| e.as_u64()).unwrap_or(0);
        let zone_kind = match name {
            "logo" => jbl_quantum::Zone::Logo,
            "ring" => jbl_quantum::Zone::Ring,
            _ => jbl_quantum::Zone::Notch,
        };
        if effect > 255 || !Effect(effect as u8).suits(zone_kind) {
            zone.insert("effect".into(), serde_json::json!(Effect::WAVE.0));
        }
    }
    v
}

pub fn save(lighting: &LightingDto) -> Result<(), String> {
    let path = path().ok_or("No home directory to save lighting in.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Cannot save lighting: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(lighting).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("Cannot save lighting: {e}"))
}

/// Checks what the UI sent before it reaches the headset or the disk.
pub fn validate(lighting: LightingDto) -> Result<LightingDto, String> {
    for zone in [&lighting.logo, &lighting.ring, &lighting.notch] {
        if zone.brightness > 100 {
            return Err("Brightness goes up to 100%.".into());
        }
        if zone.speed > 100 {
            return Err("Speed goes up to 100.".into());
        }
        if zone.colours.is_empty() || zone.colours.len() > MAX_SLOTS {
            return Err(format!("Each zone takes 1 to {MAX_SLOTS} colours."));
        }
        for c in &zone.colours {
            parse_hex(c)?;
        }
    }
    Ok(lighting)
}

pub fn parse_hex(colour: &str) -> Result<(u8, u8, u8), String> {
    let hex = colour.strip_prefix('#').unwrap_or(colour);
    let bad = || format!("'{colour}' isn't a #rrggbb colour.");
    if hex.len() != 6 || !hex.is_ascii() {
        return Err(bad());
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
    Ok((byte(0)?, byte(2)?, byte(4)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours_parse() {
        assert_eq!(parse_hex("#ff5a00"), Ok((0xff, 0x5a, 0x00)));
        assert_eq!(parse_hex("8A3CFF"), Ok((0x8a, 0x3c, 0xff)));
        assert!(parse_hex("#fff").is_err());
        assert!(parse_hex("#gg0000").is_err());
    }

    #[test]
    fn lighting_from_before_0_4_5_keeps_its_look() {
        let old = serde_json::json!({
            "logo": { "brightness": 80, "colours": ["#ffffff"], "effect": 4 },
            "ring": { "brightness": 100, "colours": ["#ff0000", "#00ff00"], "effect": 10 }
        });
        let l: LightingDto = serde_json::from_value(migrate(old)).unwrap();
        assert_eq!((l.logo.speed, l.logo.brightness), (45, 100), "the old byte 80 is speed 45");
        assert_eq!(l.logo.effect, Effect::WAVE.0, "logos can't spin");
        assert_eq!(l.ring.effect, Effect::WAVE.0, "10 was never an effect");
        // Already-migrated lighting is left alone.
        let new = serde_json::json!({
            "logo": { "brightness": 40, "speed": 75, "colours": ["#ffffff"], "effect": 0 },
            "ring": { "brightness": 40, "speed": 75, "colours": ["#ffffff"], "effect": 6 }
        });
        let l: LightingDto = serde_json::from_value(migrate(new)).unwrap();
        assert_eq!((l.logo.speed, l.logo.brightness, l.ring.effect), (75, 40, 6));
    }

    #[test]
    fn zones_are_checked() {
        let mut l = LightingDto::default();
        assert!(validate(l.clone()).is_ok());
        l.ring.colours = vec!["#000000".into(); MAX_SLOTS + 1];
        assert!(validate(l.clone()).is_err());
        l.ring.colours.clear();
        assert!(validate(l).is_err());
    }

    #[test]
    fn builtin_presets_are_valid_and_suit_their_zones() {
        let builtins = builtin_presets();
        assert!(builtins.len() >= 4);
        for p in builtins {
            assert!(p.builtin);
            assert!(validate(p.lighting.clone()).is_ok(), "{}", p.name);
            assert!(Effect(p.lighting.logo.effect).suits(jbl_quantum::Zone::Logo), "{}", p.name);
            assert!(Effect(p.lighting.ring.effect).suits(jbl_quantum::Zone::Ring), "{}", p.name);
            assert!(Effect(p.lighting.notch.effect).suits(jbl_quantum::Zone::Notch), "{}", p.name);
        }
    }

    #[test]
    fn presets_save_rename_update_and_delete() {
        let dir = std::env::temp_dir().join(format!("quantumengine-presets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("lighting_presets.json");

        let mut l = LightingDto::default();
        l.ring.colours = vec!["#FF5A00".into()];

        // Empty and built-in names are rejected.
        assert!(save_preset_at(&file, "", "   ", l.clone()).is_err());
        assert!(save_preset_at(&file, "", "Violet pulse", l.clone()).is_err());
        assert!(save_preset_at(&file, "Violet pulse", "My copy", l.clone()).is_err());

        // Create normalizes hex colours to lowercase.
        let all = save_preset_at(&file, "", "  Desk lamp  ", l.clone()).unwrap();
        let mine = all.iter().find(|p| !p.builtin).unwrap();
        assert_eq!(mine.name, "Desk lamp");
        assert_eq!(mine.lighting.ring.colours, vec!["#ff5a00"]);

        // Case-insensitive duplicate rejected.
        assert!(save_preset_at(&file, "", "desk lamp", l.clone()).is_err());

        // Overlong name rejected.
        let long = "a".repeat(MAX_PRESET_NAME_LEN + 1);
        assert!(save_preset_at(&file, "", &long, l.clone()).is_err());

        // Rename & update in place (and allow casing change on self).
        l.logo.colours = vec!["#00aaff".into()];
        let all = save_preset_at(&file, "Desk lamp", "Desk Lamp", l.clone()).unwrap();
        let mine = all.iter().find(|p| !p.builtin).unwrap();
        assert_eq!(mine.name, "Desk Lamp");
        assert_eq!(mine.lighting.logo.colours, vec!["#00aaff"]);

        // Delete built-in rejected, delete user succeeds.
        assert!(delete_preset_at(&file, "Violet pulse").is_err());
        let all = delete_preset_at(&file, "desk lamp").unwrap();
        assert!(all.iter().all(|p| p.builtin));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_presets_migrate_and_bad_entries_are_skipped() {
        let dir = std::env::temp_dir().join(format!("quantumengine-presets-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lighting_presets.json");
        let raw = serde_json::json!([
            {
                "name": "Legacy",
                "lighting": {
                    "logo": { "brightness": 80, "colours": ["#ffffff"], "effect": 4 },
                    "ring": { "brightness": 100, "colours": ["#ff0000"], "effect": 10 }
                }
            },
            { "name": "Violet pulse", "lighting": { "logo": {}, "ring": {} } },
            { "name": "Bad hex", "lighting": { "logo": { "brightness": 100, "speed": 50, "colours": ["nope"], "effect": 0 }, "ring": { "brightness": 100, "speed": 50, "colours": ["#fff000"], "effect": 0 } } }
        ]);
        std::fs::write(&file, serde_json::to_vec(&raw).unwrap()).unwrap();
        let user = load_user_presets_from(&file);
        assert_eq!(user.len(), 1);
        assert_eq!(user[0].name, "Legacy");
        assert_eq!(user[0].lighting.logo.speed, 45);
        assert_eq!(user[0].lighting.logo.effect, Effect::WAVE.0);
        assert_eq!(user[0].lighting.ring.effect, Effect::WAVE.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
