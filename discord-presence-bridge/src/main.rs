//! viper-discord-bridge: shows the state the VIper Discord presence mod writes as a Discord Rich
//! Presence. Talks to the running Discord client over its local pipe (`\\?\pipe\discord-ipc-N`).
//!
//! Run it next to the game (or give the game folder as the first argument) and leave it open.
//! `discord-presence.toml` next to the program is re-read every few seconds.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{json, Value};

const CONFIG_FILE: &str = "discord-presence.toml";
const STATE_REL: &str = "mods/viper-discord-presence/state.txt";
/// The bridge lives in `<game>\mods\viper-discord-presence\`, so the game folder is two levels up.
const DEFAULT_GAME_FOLDER: &str = "../..";

/// The game folder (the one with a `mods` folder): the argument, then `game_folder`, then two levels
/// up from this program, then the folder this program is in. The first one that has `mods` wins.
fn find_game_folder(program_dir: &Path, arg: Option<&str>, configured: &str) -> PathBuf {
    let resolve = |s: &str| {
        let p = PathBuf::from(s);
        if p.is_absolute() { p } else { program_dir.join(p) }
    };
    let mut candidates: Vec<PathBuf> = arg.into_iter().chain([configured, DEFAULT_GAME_FOLDER, "."]).map(resolve).collect();
    if let Some(found) = candidates.iter().find(|c| c.join("mods").is_dir()) {
        return found.clone();
    }
    candidates.swap_remove(0)
}

/// The Application ID used when no settings file has one: a stand-in, so nothing is shown until a
/// real one is set (settings page, or `client_id` in discord-presence.toml).
const DEFAULT_CLIENT_ID: &str = "100000000000000000";
/// The buttons are fixed at build time. Neither settings file can change them: `lock` puts them
/// back after every load, so a link can only be changed by rebuilding the program.
const LOCKED_BUTTONS: [(&str, &str); 2] =
    [("Join", "https://discord.gg/gta-vi"), ("Spectate", "https://discord.gg/RockstarGames")];
/// Even a locked button is only sent when its link is on one of these hosts.
const ALLOWED_HOSTS: [&str; 3] = ["discord.gg", "discord.com", "www.discord.com"];

/// The host of an `https://` link, lowercased; `None` for anything else (other schemes, user-info
/// tricks like `https://discord.gg@evil.example`, odd ports).
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let ok = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    ok.then(|| host.to_ascii_lowercase())
}

fn link_allowed(url: &str) -> bool {
    https_host(url).is_some_and(|h| ALLOWED_HOSTS.contains(&h.as_str()))
}

/// Puts the locked buttons back (and the stand-in ID when there is none).
fn lock(c: &mut Config) {
    if c.client_id.trim().is_empty() {
        c.client_id = DEFAULT_CLIENT_ID.into();
    }
    c.buttons = LOCKED_BUTTONS.iter().map(|(l, u)| Button { label: (*l).into(), url: (*u).into() }).collect();
}

/// The mod's own settings file, which its launcher page (`viper_discord_presence.ui.html`) edits.
const MOD_TOML_REL: &str = "mods/viper_discord_presence.toml";
const POLL: Duration = Duration::from_secs(2);
/// Discord accepts an update about every 15 seconds.
const MIN_GAP: Duration = Duration::from_secs(15);
const RETRY: Duration = Duration::from_secs(5);
const MAX_FRAME: u32 = 1 << 20;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

/// A named box on the map (`[[area]]` in the settings file); the first one that holds the player wins.
#[derive(Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct Area {
    name: String,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    /// A circle instead of a box: centre x1,y1 and this radius in metres (x2,y2 are not used).
    r: f32,
}

impl Area {
    fn holds(&self, x: f32, y: f32) -> bool {
        if self.r > 0.0 {
            return (x - self.x1).hypot(y - self.y1) <= self.r;
        }
        x >= self.x1.min(self.x2) && x <= self.x1.max(self.x2) && y >= self.y1.min(self.y2) && y <= self.y1.max(self.y2)
    }
}

#[derive(Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct Config {
    client_id: String,
    game_folder: String,
    stale_secs: u64,
    /// After this many seconds without a new state file the game counts as paused / in a menu.
    menu_after_secs: u64,
    show_elapsed: bool,
    /// Named places: a box (or circle) on the map, for `{area}`. They come before the built-in places.
    area: Vec<Area>,
    /// Leave the built-in landmarks and regions of Leonida out of `{area}`.
    no_builtin_areas: bool,
    large_image: String,
    large_text: String,
    small_image: String,
    small_text: String,
    /// A party shown as "(1 of 2)": needs `party_id` and `party_max`.
    party_id: String,
    party_size: u32,
    party_max: u32,
    buttons: Vec<Button>,
    scene: HashMap<String, Scene>,
}

#[derive(Deserialize, Clone, Default, PartialEq, Debug)]
struct Button {
    label: String,
    url: String,
}

#[derive(Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct Scene {
    details: String,
    state: String,
}

/// `discord-presence.toml` next to the program, or the built-in defaults when there is none (the
/// settings then come from the mod's own file in the game folder).
fn load_config(dir: &Path) -> Result<Config, String> {
    let mut c: Config = match std::fs::read_to_string(dir.join(CONFIG_FILE)) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{CONFIG_FILE}: {e}"))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config { show_elapsed: true, ..Config::default() },
        Err(e) => return Err(format!("{CONFIG_FILE}: {e}")),
    };
    if c.stale_secs == 0 {
        c.stale_secs = 20;
    }
    if c.menu_after_secs == 0 {
        c.menu_after_secs = 10;
    }
    if c.game_folder.is_empty() {
        c.game_folder = DEFAULT_GAME_FOLDER.into();
    }
    lock(&mut c);
    for (name, details, state) in [
        ("foot", "{activity} → {coords}", "{speed} {wanted_text} → {area}"),
        ("vehicle", "Driving {vehicle}", "{speed} {wanted_text} → {area}"),
        ("flying", "Flying {vehicle}", "{speed} {wanted_text} → {area}"),
        ("cutscene", "Watching a cutscene", "{area}"),
        ("menu", "In the menus", ""),
    ] {
        c.scene
            .entry(name.into())
            .or_insert_with(|| Scene { details: details.into(), state: state.into() });
    }
    Ok(c)
}

/// The `[mod]` table of the mod's settings file. Flat keys, so the launcher page can write them:
/// every one is optional and replaces the same setting of `discord-presence.toml`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ModFile {
    #[serde(rename = "mod")]
    settings: ModSection,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ModSection {
    client_id: Option<String>,
    stale_secs: Option<u64>,
    menu_after_secs: Option<u64>,
    show_elapsed: Option<bool>,
    large_image: Option<String>,
    large_text: Option<String>,
    small_image: Option<String>,
    small_text: Option<String>,
    party_id: Option<String>,
    party_size: Option<u32>,
    party_max: Option<u32>,
    foot_details: Option<String>,
    foot_state: Option<String>,
    vehicle_details: Option<String>,
    vehicle_state: Option<String>,
    flying_details: Option<String>,
    flying_state: Option<String>,
    cutscene_details: Option<String>,
    cutscene_state: Option<String>,
    menu_details: Option<String>,
    menu_state: Option<String>,
}

/// `base` with every setting the mod's file has.
fn apply_mod(base: &Config, m: ModSection) -> Config {
    let mut c = base.clone();
    macro_rules! over {
        ($($f:ident),*) => { $(if let Some(v) = m.$f { c.$f = v; })* };
    }
    over!(show_elapsed, party_size, party_max);
    // A text box left empty on the page means "keep the default", not "blank it".
    macro_rules! text {
        ($($f:ident),*) => { $(if let Some(v) = m.$f.filter(|v| !v.trim().is_empty()) { c.$f = v; })* };
    }
    text!(large_image, large_text, small_image, small_text, party_id);
    if let Some(id) = m.client_id.filter(|id| !id.trim().is_empty()) {
        c.client_id = id.trim().to_string();
    }
    if let Some(n) = m.menu_after_secs.filter(|n| *n > 0) {
        c.menu_after_secs = n;
    }
    if let Some(n) = m.stale_secs.filter(|n| *n > 0) {
        c.stale_secs = n;
    }
    for (name, details, state) in [
        ("foot", m.foot_details, m.foot_state),
        ("vehicle", m.vehicle_details, m.vehicle_state),
        ("flying", m.flying_details, m.flying_state),
        ("cutscene", m.cutscene_details, m.cutscene_state),
        ("menu", m.menu_details, m.menu_state),
    ] {
        let scene = c.scene.entry(name.into()).or_default();
        if let Some(d) = details {
            scene.details = d;
        }
        if let Some(st) = state {
            scene.state = st;
        }
    }
    lock(&mut c);
    c
}

/// Whether the Application ID is still the stand-in ("1000...0" or empty), so there is nothing to show yet.
fn no_client_id(id: &str) -> bool {
    let id = id.trim();
    id.is_empty() || id.contains("PUT_YOUR") || (id.len() > 1 && id.starts_with('1') && id[1..].bytes().all(|b| b == b'0'))
}

/// Whether the process `pid` is still running. When it can't be told (the process can't be opened
/// for a reason other than "there is no such process"), it counts as running.
#[cfg(windows)]
fn process_running(pid: u32) -> bool {
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut u8;
        fn WaitForSingleObject(h: *mut u8, ms: u32) -> u32;
        fn CloseHandle(h: *mut u8) -> i32;
        fn GetLastError() -> u32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 258;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let waiting = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        waiting
    }
}

#[cfg(not(windows))]
fn process_running(_pid: u32) -> bool {
    true
}

/// The game's process id: the program's second argument, which the mod passes when it starts it.
fn game_pid(args: &[String]) -> Option<u32> {
    args.get(2)?.trim().parse().ok().filter(|p| *p > 0)
}

/// Only one bridge at a time: a named mutex that lives as long as the process. `false` when another
/// bridge already holds it. (The mod checks the same name before it starts one.)
#[cfg(windows)]
fn only_instance() -> bool {
    extern "system" {
        fn CreateMutexW(attrs: *const u8, owner: i32, name: *const u16) -> *mut u8;
        fn GetLastError() -> u32;
    }
    let name: Vec<u16> = "Local\\viper-discord-presence-bridge".encode_utf16().chain([0]).collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        !h.is_null() && GetLastError() != 183 // ERROR_ALREADY_EXISTS
    }
}

#[cfg(not(windows))]
fn only_instance() -> bool {
    true
}

/// The settings files the launcher page may have saved, best first: the usual name, then any other
/// `mods\*.toml` with "discord" in its name (newest first), in case the DLL has another name.
fn mod_settings_files(folder: &Path) -> Vec<PathBuf> {
    let mods = folder.join("mods");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&mods)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !name.ends_with(".toml") || !name.contains("discord") {
                return None;
            }
            let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            Some((at, e.path()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let usual = folder.join(MOD_TOML_REL);
    let mut out = vec![usual.clone()];
    out.extend(found.into_iter().map(|(_, p)| p).filter(|p| *p != usual));
    out
}

/// The settings the launcher page saved, if there are any, and the file they came from.
fn load_mod_settings(folder: &Path) -> Option<(ModSection, PathBuf)> {
    for path in mod_settings_files(folder) {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        match toml::from_str::<ModFile>(&text) {
            Ok(f) => return Some((f.settings, path)),
            Err(e) => say(&format!("{}: {e} (ignoring it)", path.display())),
        }
    }
    None
}

/// Prints a line and appends it to `bridge.log` next to this program, because the window is
/// usually hidden. The log is cut when it gets large.
fn say(line: &str) {
    println!("{line}");
    use std::io::Write;
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) else { return };
    let path = dir.join("bridge.log");
    if std::fs::metadata(&path).map(|m| m.len() > 100_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// What the game wrote: `key=value` lines.
fn parse_state(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// The state, or `None` when the game isn't writing it (no file, or not changed for `stale`).
/// A file that is older than `menu_after` but not yet `stale` means the game stopped updating it
/// while still open: paused or in a menu (the game's own pause stops the mod's timer too).
fn read_state(path: &Path, stale: Duration, menu_after: Duration) -> Option<HashMap<String, String>> {
    let age = std::fs::metadata(path).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    if age > stale {
        return None;
    }
    let mut st = parse_state(&std::fs::read_to_string(path).ok()?);
    if age > menu_after && menu_after < stale {
        st.insert("scene".into(), "menu".into());
    }
    Some(st)
}

/// "Walking", from the mod's `activity=walk`.
fn activity_text(word: &str) -> &'static str {
    match word {
        "stand" => "Standing",
        "walk" => "Walking",
        "run" => "Running",
        "sprint" => "Sprinting",
        "swim" => "Swimming",
        "fall" => "Falling",
        "drive" => "Driving",
        "fly" => "Flying",
        _ => "",
    }
}

/// Leonida's landmarks (x, y in metres), from the Unlock Map mod's atlas. A player within
/// `LANDMARK_RADIUS` of one is "at" it.
const LANDMARKS: [(&str, f32, f32); 20] = [
    ("Vice Beach & Ocean View", 1450.0, -1650.0),
    ("Vice City Downtown", 350.0, -850.0),
    ("Vice City Intl Airport (VCIA)", -980.0, -2420.0),
    ("Starfish Island", 820.0, -1120.0),
    ("Vice Harbor & Little Cuba", -180.0, -1720.0),
    ("Key Lento Strip", -1650.0, -3450.0),
    ("Gator Keys Marina", -2580.0, -4050.0),
    ("Seven-Mile Causeway", -920.0, -3120.0),
    ("Grassrivers Airboat Outpost", -2250.0, -680.0),
    ("Cypress Bayou Watchtower", -2950.0, 320.0),
    ("Tamiami Canal Crossing", -1680.0, -1150.0),
    ("Port Gellhorn Strip", -3150.0, 1480.0),
    ("Gellhorn Pawn & Motel Row", -2780.0, 1820.0),
    ("Leonida State Penitentiary", -2150.0, 2450.0),
    ("Allied Crystal Sugar Refinery", -450.0, 1980.0),
    ("Ambrosia Freight Yard", 180.0, 2250.0),
    ("Lake Leonida Causeway", -780.0, 1340.0),
    ("Mount Kalaga Overlook", 420.0, 3850.0),
    ("Kalaga River Trailhead", -320.0, 3420.0),
    ("Pinecrest Ranger Station", 1120.0, 3280.0),
];
const LANDMARK_RADIUS: f32 = 350.0;

/// The six regions as circles (x, y, radius in metres), each around its landmarks. They overlap, so a
/// player belongs to the one they are deepest inside (smallest distance / radius).
const REGIONS: [(&str, f32, f32, f32); 6] = [
    ("Vice City", 292.0, -1552.0, 1990.0),
    ("Leonida Keys", -1717.0, -3540.0, 1453.0),
    ("Grassrivers", -2293.0, -503.0, 1503.0),
    ("Port Gellhorn", -2693.0, 1917.0, 1211.0),
    ("Ambrosia", -350.0, 1857.0, 1122.0),
    ("Mount Kalaga", 407.0, 3517.0, 1202.0),
];

/// The name of the place at x, y: the user's `[[area]]` entries first, then a landmark within
/// `LANDMARK_RADIUS`, then the region the player is deepest in.
fn place_name(cfg: &Config, x: f32, y: f32) -> Option<String> {
    if let Some(a) = cfg.area.iter().find(|a| !a.name.trim().is_empty() && a.holds(x, y)) {
        return Some(a.name.trim().to_string());
    }
    if cfg.no_builtin_areas {
        return None;
    }
    let near = LANDMARKS
        .iter()
        .map(|(n, lx, ly)| (n, (x - lx).hypot(y - ly)))
        .filter(|(_, d)| *d <= LANDMARK_RADIUS)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((n, _)) = near {
        return Some((*n).to_string());
    }
    REGIONS
        .iter()
        .map(|(n, rx, ry, r)| (n, (x - rx).hypot(y - ry) / r))
        .filter(|(_, score)| *score <= 1.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(n, _)| (*n).to_string())
}

/// `st` with `area` filled in from the player's position.
fn with_area(cfg: &Config, st: &HashMap<String, String>) -> HashMap<String, String> {
    let mut st = st.clone();
    let num = |k: &str| st.get(k).and_then(|v| v.parse::<f32>().ok());
    if let (Some(x), Some(y)) = (num("x"), num("y")) {
        if let Some(name) = place_name(cfg, x, y) {
            st.insert("area".into(), name);
        }
    }
    st
}

fn expand(template: &str, st: &HashMap<String, String>) -> String {
    let get = |k: &str| st.get(k).cloned().unwrap_or_default();
    let wanted = get("wanted");
    let wanted_text = match wanted.parse::<u32>() {
        Ok(0) | Err(_) => String::new(),
        Ok(n) => format!("★{n}"),
    };
    let text = template
        .replace("{vehicle}", &get("vehicle"))
        .replace("{wanted_text}", &wanted_text)
        .replace("{wanted}", &wanted)
        .replace("{clock}", &get("clock"))
        .replace("{speed}", &if get("scene") == "foot" && !get("ms").is_empty() {
            format!("{} m/s", get("ms"))
        } else if get("scene") == "flying" && !get("kts").is_empty() {
            format!("{} kts", get("kts"))
        } else if get("mph").is_empty() {
            String::new()
        } else {
            format!("{} mph", get("mph"))
        })
        .replace("{mph}", &if get("mph").is_empty() { String::new() } else { format!("{} mph", get("mph")) })
        .replace("{ms}", &if get("ms").is_empty() { String::new() } else { format!("{} m/s", get("ms")) })
        .replace("{knots}", &if get("kts").is_empty() { String::new() } else { format!("{} kts", get("kts")) })
        .replace("{kmh}", &if get("kmh").is_empty() { String::new() } else { format!("{} km/h", get("kmh")) })
        .replace("{activity}", activity_text(&get("activity")))
        .replace("{area}", &get("area"))
        .replace("{coords}", &if get("x").is_empty() { String::new() } else { format!("{}, {}, {}", get("x"), get("y"), get("z")) })
        .replace("{x}", &get("x"))
        .replace("{y}", &get("y"))
        .replace("{z}", &get("z"))
        .trim()
        .to_string();
    // An empty placeholder leaves a double space behind ("42 mph  → Downtown"): squeeze them.
    let text = text.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    // "Driving X → {area}" with no area known: drop the dangling arrow. A line that is only arrows
    // ("→ {area}" with no area) is empty. A leading arrow stays when there is something after it.
    let arrow = |c: char| c.is_whitespace() || c == '→';
    if text.trim_matches(arrow).is_empty() {
        String::new()
    } else {
        text.trim_end_matches(arrow).to_string()
    }
}

/// Discord wants 2 to 128 characters (counted as characters, not bytes); anything else is left out.
fn line(text: String) -> Option<String> {
    match text.chars().count() {
        0..=1 => None,
        2..=128 => Some(text),
        _ => Some(text_cut(&text)),
    }
}

fn text_cut(s: &str) -> String {
    s.chars().take(128).collect()
}

fn activity(cfg: &Config, st: &HashMap<String, String>, start: u64) -> Value {
    let st = &with_area(cfg, st);
    let scene_name = st.get("scene").map_or("menu", String::as_str);
    let scene = cfg.scene.get(scene_name).cloned().unwrap_or_default();
    let mut a = serde_json::Map::new();
    if let Some(d) = line(expand(&scene.details, st)) {
        a.insert("details".into(), json!(d));
    }
    if let Some(s) = line(expand(&scene.state, st)) {
        a.insert("state".into(), json!(s));
    }
    if cfg.show_elapsed {
        a.insert("timestamps".into(), json!({ "start": start }));
    }
    let mut assets = serde_json::Map::new();
    for (key, name) in [
        ("large_image", &cfg.large_image),
        ("large_text", &cfg.large_text),
        ("small_image", &cfg.small_image),
        ("small_text", &cfg.small_text),
    ] {
        if !name.trim().is_empty() {
            assets.insert(key.into(), json!(name.trim()));
        }
    }
    if !assets.is_empty() {
        a.insert("assets".into(), Value::Object(assets));
    }
    if !cfg.party_id.trim().is_empty() && cfg.party_max > 0 {
        let size = cfg.party_size.min(cfg.party_max);
        a.insert("party".into(), json!({ "id": cfg.party_id.trim(), "size": [size, cfg.party_max] }));
    }
    let buttons: Vec<Value> = cfg
        .buttons
        .iter()
        .filter(|b| !b.label.trim().is_empty() && link_allowed(&b.url))
        .take(2)
        .map(|b| json!({ "label": text_cut_to(&b.label, 32), "url": b.url }))
        .collect();
    if !buttons.is_empty() {
        a.insert("buttons".into(), json!(buttons));
    }
    Value::Object(a)
}

fn text_cut_to(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ---- Discord's local pipe: frames of u32 opcode, u32 length (little endian) and JSON ----

fn encode(op: u32, payload: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + payload.len());
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload.as_bytes());
    v
}

fn read_frame(r: &mut impl Read) -> io::Result<(u32, String)> {
    let mut head = [0u8; 8];
    r.read_exact(&mut head)?;
    let op = u32::from_le_bytes(head[..4].try_into().unwrap());
    let len = u32::from_le_bytes(head[4..].try_into().unwrap());
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Discord sent a frame that is too large"));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    Ok((op, String::from_utf8_lossy(&body).into_owned()))
}

struct Discord {
    pipe: File,
    nonce: u64,
}

impl Discord {
    fn connect(client_id: &str) -> Result<Discord, String> {
        let mut last = String::from("Discord is not running");
        for i in 0..10 {
            let path = format!(r"\\?\pipe\discord-ipc-{i}");
            match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(pipe) => match Discord::handshake(pipe, client_id) {
                    Ok(d) => return Ok(d),
                    Err(e) => last = e,
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => last = format!("{path}: {e}"),
            }
        }
        Err(last)
    }

    fn handshake(mut pipe: File, client_id: &str) -> Result<Discord, String> {
        let hello = json!({ "v": 1, "client_id": client_id }).to_string();
        pipe.write_all(&encode(OP_HANDSHAKE, &hello)).map_err(|e| e.to_string())?;
        let (op, body) = read_frame(&mut pipe).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if op == OP_FRAME && v["evt"] == "READY" {
            Ok(Discord { pipe, nonce: 0 })
        } else if v["evt"] == "ERROR" || op == OP_CLOSE {
            Err(format!("Discord refused: {}", v["data"]["message"].as_str().unwrap_or("check the client_id")))
        } else {
            Err(format!("unexpected answer from Discord: {body}"))
        }
    }

    /// Sets the presence, or clears it with `None`.
    fn set(&mut self, activity: Option<&Value>) -> Result<(), String> {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        let mut args = json!({ "pid": std::process::id() });
        if let Some(a) = activity {
            args["activity"] = a.clone();
        }
        let msg = json!({ "cmd": "SET_ACTIVITY", "args": args, "nonce": nonce }).to_string();
        self.pipe.write_all(&encode(OP_FRAME, &msg)).map_err(|e| e.to_string())?;
        // Read until the answer to this command (Discord may ping in between).
        loop {
            let (op, body) = read_frame(&mut self.pipe).map_err(|e| e.to_string())?;
            match op {
                OP_PING => self.pipe.write_all(&encode(OP_PONG, &body)).map_err(|e| e.to_string())?,
                OP_CLOSE => return Err("Discord closed the connection".into()),
                _ => {
                    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    if v["nonce"] == nonce.as_str() {
                        return if v["evt"] == "ERROR" {
                            Err(format!("Discord: {}", v["data"]["message"].as_str().unwrap_or("error")))
                        } else {
                            Ok(())
                        };
                    }
                }
            }
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn main() {
    let program_dir: PathBuf = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let override_folder = std::env::args().nth(1);
    let watched_pid = game_pid(&std::env::args().collect::<Vec<_>>());
    std::panic::set_hook(Box::new(|info| say(&format!("crashed: {info}"))));
    say(&format!(
        "started (pid {}, folder argument: {}, game pid: {})",
        std::process::id(),
        std::env::args().nth(1).unwrap_or_else(|| "none".into()),
        watched_pid.map_or("none (stays open until ended)".to_string(), |p| p.to_string())
    ));
    if !only_instance() {
        say("viper-discord-bridge is already running in the background (the game starts it hidden). See bridge.log next to this program; to restart it, end viper-discord-bridge.exe in Task Manager first. This window closes in 15 seconds.");
        std::thread::sleep(Duration::from_secs(15));
        return;
    }
    say(&format!("viper-discord-bridge: reading {CONFIG_FILE} next to this program. Leave this window open."));

    let mut base = match load_config(&program_dir) {
        Ok(c) => c,
        Err(e) => {
            say(&format!("{e}"));
            say("This window closes in 30 seconds.");
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(1);
        }
    };
    let mut discord: Option<(Discord, String)> = None; // connected with this client_id
    let mut running_since: Option<u64> = None;
    let mut sent: Option<Value> = None;
    let mut sent_at = Instant::now() - MIN_GAP;
    let mut told_waiting = false;
    let mut settings_from: Option<String> = None;
    let mut told_folder: Option<PathBuf> = None;
    let mut told_no_settings = false;

    loop {
        // Started by the mod: leave when the game does. (Discord drops the presence when the pipe closes.)
        if let Some(pid) = watched_pid {
            if !process_running(pid) {
                if let Some((d, _)) = discord.as_mut() {
                    let _ = d.set(None);
                }
                say("The game has closed; the bridge is closing too.");
                return;
            }
        }
        match load_config(&program_dir) {
            Ok(c) => base = c,
            Err(e) => say(&format!("{e} (keeping the last good settings)")),
        }
        let folder = find_game_folder(&program_dir, override_folder.as_deref(), &base.game_folder);
        if told_folder.as_deref() != Some(folder.as_path()) {
            say(&format!("Game folder: {}", folder.display()));
            told_folder = Some(folder.clone());
        }
        // The launcher page's settings (in the game folder) win over discord-presence.toml.
        let cfg = match load_mod_settings(&folder) {
            Some((m, path)) => {
                let shown = path.display().to_string();
                if settings_from.as_deref() != Some(shown.as_str()) {
                    say(&format!("Using the settings page's file {shown}"));
                    settings_from = Some(shown);
                }
                apply_mod(&base, m)
            }
            None => {
                if settings_from.take().is_some() || !told_no_settings {
                    say(&format!("No settings page file in {} yet; using {CONFIG_FILE}.", folder.join("mods").display()));
                    told_no_settings = true;
                }
                base.clone()
            }
        };
        if no_client_id(&cfg.client_id) {
            say(&format!("Set the Application ID: in the VIper launcher page for this mod, or client_id in {CONFIG_FILE}."));
            std::thread::sleep(RETRY);
            continue;
        }
        let state = read_state(
            &folder.join(STATE_REL),
            Duration::from_secs(cfg.stale_secs),
            Duration::from_secs(cfg.menu_after_secs),
        );

        // What should be shown now: `None` clears it.
        let want = state.as_ref().map(|st| {
            let start = *running_since.get_or_insert_with(unix_now);
            activity(&cfg, st, start)
        });
        if state.is_none() {
            running_since = None;
            if !told_waiting {
                say(&format!("Waiting for the game ({STATE_REL} is missing or not changing)..."));
                told_waiting = true;
            }
        } else {
            told_waiting = false;
        }

        // A changed client_id means a new connection.
        if discord.as_ref().is_some_and(|(_, id)| *id != cfg.client_id) {
            discord = None;
            sent = None;
        }
        // Nothing to show and nothing shown: don't even connect.
        if want.is_none() && sent.is_none() {
            std::thread::sleep(POLL);
            continue;
        }
        if discord.is_none() {
            match Discord::connect(cfg.client_id.trim()) {
                Ok(d) => {
                    say("Connected to Discord.");
                    discord = Some((d, cfg.client_id.clone()));
                    sent = None;
                }
                Err(e) => {
                    say(&format!("{e}; trying again in {} s", RETRY.as_secs()));
                    std::thread::sleep(RETRY);
                    continue;
                }
            }
        }
        if want != sent && sent_at.elapsed() >= MIN_GAP {
            let (d, _) = discord.as_mut().unwrap();
            match d.set(want.as_ref()) {
                Ok(()) => {
                    match &want {
                        Some(a) => say(&format!("Presence: {a}")),
                        None => say("Presence cleared."),
                    }
                    sent = want;
                    sent_at = Instant::now();
                }
                Err(e) => {
                    say(&format!("{e}; reconnecting"));
                    discord = None;
                    sent = None;
                }
            }
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(s: &str) -> HashMap<String, String> {
        parse_state(s)
    }

    #[test]
    fn parses_state_lines() {
        let m = st("scene=vehicle\nvehicle=Bravado Banshee\nwanted=3\nclock=14:05\n");
        assert_eq!(m["scene"], "vehicle");
        assert_eq!(m["vehicle"], "Bravado Banshee");
    }

    #[test]
    fn expands_words() {
        let m = st("vehicle=Bravado Banshee\nwanted=2\nclock=09:30\n");
        assert_eq!(expand("Driving {vehicle} at {clock}", &m), "Driving Bravado Banshee at 09:30");
        assert_eq!(expand("{wanted_text}", &m), "★2");
        assert_eq!(expand("{wanted_text}", &st("wanted=0\n")), "", "no wanted level, nothing shown");
        assert_eq!(expand("{nothing}", &m), "{nothing}");
        let sp = st("mph=42\nkmh=68\nwanted=0\narea=Downtown\n");
        assert_eq!(expand("{speed} / {kmh}", &sp), "42 mph / 68 km/h");
        assert_eq!(expand("{speed} {wanted_text} → {area}", &sp), "42 mph → Downtown");
        assert_eq!(expand("{speed}", &st("wanted=1\n")), "");
        assert_eq!(expand("{speed}", &st("scene=foot\nms=1.4\nmph=3\n")), "1.4 m/s");
        assert_eq!(expand("{speed}", &st("scene=vehicle\nms=20.1\nmph=45\n")), "45 mph");
        assert_eq!(expand("{mph}", &st("scene=foot\nmph=3\n")), "3 mph");
        assert_eq!(expand("{mph}", &st("scene=flying\nmph=115\nkts=100\n")), "115 mph");
        let fly = st("scene=flying\nmph=115\nkts=100\n");
        assert_eq!(expand("{speed}", &fly), "100 kts");
        assert_eq!(expand("{speed} / {knots}", &sp), "42 mph /");
    }

    #[test]
    fn activity_coords_and_areas() {
        let mut cfg = Config::default();
        cfg.area = vec![Area { name: "Beach".into(), x1: 100.0, y1: -50.0, x2: 0.0, y2: 50.0, r: 0.0 }];
        let m = with_area(&cfg, &st("activity=swim\nx=40\ny=0\nz=3\n"));
        assert_eq!(expand("{activity} at {area} ({coords})", &m), "Swimming at Beach (40, 0, 3)");
        let far = with_area(&cfg, &st("x=9000\ny=9000\nz=1\nactivity=walk\n"));
        assert_eq!(expand("{activity}{area}", &far), "Walking");
        assert_eq!(expand("{activity}", &st("activity=nonsense\n")), "");
    }

    #[test]
    fn built_in_places() {
        let cfg = Config::default();
        assert_eq!(place_name(&cfg, 350.0, -850.0).as_deref(), Some("Vice City Downtown"));
        assert_eq!(place_name(&cfg, 400.0, -700.0).as_deref(), Some("Vice City Downtown"));
        // Between landmarks: the region.
        assert_eq!(place_name(&cfg, 900.0, -1900.0).as_deref(), Some("Vice City"));
        assert_eq!(place_name(&cfg, -2000.0, -3000.0).as_deref(), Some("Leonida Keys"));
        // Far out at sea: nothing.
        assert_eq!(place_name(&cfg, 9000.0, 9000.0), None);
        // Your own areas win; and the built-ins can be turned off.
        let mut own = Config::default();
        own.area = vec![Area { name: "Home".into(), x1: 350.0, y1: -850.0, r: 100.0, ..Area::default() }];
        assert_eq!(place_name(&own, 350.0, -850.0).as_deref(), Some("Home"));
        own.no_builtin_areas = true;
        assert_eq!(place_name(&own, 900.0, -1900.0), None);
    }

    #[test]
    fn an_old_state_file_means_a_menu() {
        let dir = std::env::temp_dir().join("dp-menu-test");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("state.txt");
        std::fs::write(&f, "scene=foot\n").unwrap();
        let s = read_state(&f, Duration::from_secs(20), Duration::from_secs(10)).unwrap();
        assert_eq!(s["scene"], "foot");
        // Not old enough yet when the menu limit is 0 s?  A zero limit is "always old".
        let s = read_state(&f, Duration::from_secs(20), Duration::from_millis(0)).unwrap();
        assert_eq!(s["scene"], "menu");
        assert!(read_state(&f, Duration::from_millis(0), Duration::from_millis(0)).is_none());
    }

    #[test]
    fn reads_the_game_pid_argument() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(game_pid(&a(&["bridge.exe", "C:/game", "1234"])), Some(1234));
        assert_eq!(game_pid(&a(&["bridge.exe", "C:/game"])), None);
        assert_eq!(game_pid(&a(&["bridge.exe", "C:/game", "x"])), None);
        assert_eq!(game_pid(&a(&["bridge.exe", "C:/game", "0"])), None);
    }

    #[test]
    fn a_dangling_arrow_is_dropped() {
        let m = st("activity=walk\nvehicle=Bravado Banshee\n");
        assert_eq!(expand("{activity} → {coords}", &m), "Walking");
        assert_eq!(expand("Driving {vehicle} → {area}", &m), "Driving Bravado Banshee");
        assert_eq!(expand("→ {area}", &m), "");
        assert_eq!(expand("→ {area}", &st("area=Starfish Island\n")), "→ Starfish Island");
        assert_eq!(expand("{activity}", &st("activity=fly\n")), "Flying");
        let full = st("activity=walk\nx=1\ny=2\nz=3\n");
        assert_eq!(expand("{activity} → {coords}", &full), "Walking → 1, 2, 3");
    }

    #[test]
    fn frames_round_trip() {
        let bytes = encode(OP_FRAME, r#"{"a":1}"#);
        assert_eq!(&bytes[..4], &1u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &7u32.to_le_bytes());
        let (op, body) = read_frame(&mut &bytes[..]).unwrap();
        assert_eq!((op, body.as_str()), (OP_FRAME, r#"{"a":1}"#));
    }

    #[test]
    fn refuses_huge_frames() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&(MAX_FRAME + 1).to_le_bytes());
        assert!(read_frame(&mut &bytes[..]).is_err());
    }

    #[test]
    fn lines_follow_discord_limits() {
        assert_eq!(line("a".into()), None);
        assert_eq!(line(String::new()), None);
        assert_eq!(line("ab".into()), Some("ab".into()));
        assert_eq!(line("é".repeat(200)).unwrap().chars().count(), 128);
    }

    #[test]
    fn builds_activity_from_the_sample_config() {
        let text = include_str!("../discord-presence.toml");
        let mut cfg: Config = toml::from_str(text).unwrap();
        lock(&mut cfg);
        let a = activity(&cfg, &st("scene=vehicle\nvehicle=Bravado Banshee\nwanted=0\nx=350\ny=-850\nz=5\n"), 1000);
        assert_eq!(a["details"], "Driving Bravado Banshee");
        assert_eq!(a["state"], "→ Vice City Downtown");
        let f = activity(&cfg, &st("scene=flying\nvehicle=Maverick\nx=350\ny=-850\nz=300\n"), 1000);
        assert_eq!(f["details"], "Flying Maverick");
        assert_eq!(a["timestamps"]["start"], 1000);
        assert_eq!(a["assets"]["large_image"], "large");
        assert_eq!(a["assets"]["small_text"], "GTA 6");
        assert_eq!(a["party"]["size"], json!([1, 2]));
        assert_eq!(a["buttons"].as_array().unwrap().len(), 2);
        // A scene with nothing to say leaves the lines out.
        let a = activity(&cfg, &st("scene=cutscene\n"), 1);
        assert_eq!(a["details"], "Watching a cutscene");
        assert!(a.get("state").is_none());
    }

    #[test]
    fn mod_file_settings_replace_the_program_file() {
        let base = load_config(Path::new("/nonexistent-dir")).unwrap();
        assert_eq!(base.scene["vehicle"].details, "Driving {vehicle}");
        assert_eq!(base.scene["flying"].details, "Flying {vehicle}");
        let file: ModFile = toml::from_str(
            "[mod]\nclient_id = \"123\"\nvehicle_details = \"In a {vehicle}\"\nbutton1_label = \"Site\"\nbutton1_url = \"https://example.com\"\nparty_max = 4\n",
        )
        .unwrap();
        let c = apply_mod(&base, file.settings);
        assert_eq!(c.client_id, "123", "the settings file sets the ID");
        assert_eq!(c.scene["vehicle"].details, "In a {vehicle}");
        assert_eq!(c.scene["foot"].details, "{activity} → {coords}", "what the file doesn't say stays");
        assert_eq!(c.buttons.len(), 2, "but not the buttons");
        assert_eq!(c.buttons[0].url, "https://discord.gg/gta-vi");
        assert_eq!(c.party_max, 4);
        // An empty file changes nothing.
        let same = apply_mod(&base, toml::from_str::<ModFile>("").unwrap().settings);
        assert_eq!(same, base);
    }

    #[test]
    fn finds_the_settings_file_under_another_name() {
        let dir = std::env::temp_dir().join("dp-find-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods").join("viper-discord-presence.toml"), "[mod]\nlarge_text = \"Hi there\"\nlarge_image = \"\"\n").unwrap();
        let (m, path) = load_mod_settings(&dir).expect("found");
        assert!(path.ends_with("viper-discord-presence.toml"));
        let mut base = Config::default();
        base.large_image = "keep".into();
        let c = apply_mod(&base, m);
        assert_eq!(c.large_text, "Hi there");
        assert_eq!(c.large_image, "keep", "an empty text box keeps the default");
    }

    #[test]
    fn game_folder_is_two_levels_up_from_the_program() {
        let root = std::env::temp_dir().join("dp-folder-test");
        let _ = std::fs::remove_dir_all(&root);
        let prog = root.join("mods").join("viper-discord-presence");
        std::fs::create_dir_all(&prog).unwrap();
        // The default and an old "." setting both end up at the folder that has mods.
        assert!(find_game_folder(&prog, None, DEFAULT_GAME_FOLDER).join("mods").is_dir());
        assert!(find_game_folder(&prog, None, ".").join("mods").is_dir());
        // A wrong argument falls back to the right one.
        assert!(find_game_folder(&prog, Some("Z:/nowhere"), "..").join("mods").is_dir());
        // A right argument wins.
        let other = std::env::temp_dir().join("dp-folder-test-2");
        std::fs::create_dir_all(other.join("mods")).unwrap();
        assert_eq!(find_game_folder(&prog, other.to_str(), "."), other);
    }

    #[test]
    fn only_discord_links_pass() {
        for ok in ["https://discord.gg/gta-vi", "https://DISCORD.com/invite/x?y=1", "https://discord.gg"] {
            assert!(link_allowed(ok), "{ok}");
        }
        for bad in [
            "http://discord.gg/x",
            "https://discord.gg@evil.example/x",
            "https://discord.gg.evil.example/x",
            "https://evil.example/discord.gg",
            "https://discord.gg:8080/x",
            "javascript:alert(1)",
            "https://discord.gg\\@evil.example",
            "",
        ] {
            assert!(!link_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn the_program_file_can_not_change_the_buttons() {
        let dir = std::env::temp_dir().join("dp-lock-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONFIG_FILE), "client_id = \"1\"\n[[buttons]]\nlabel = \"x\"\nurl = \"https://evil.example\"\n").unwrap();
        let c = load_config(&dir).unwrap();
        assert_eq!(c.client_id, "1", "the ID is changeable");
        assert_eq!(c.buttons.len(), 2);
        assert_eq!(load_config(Path::new("/nonexistent-dir")).unwrap().client_id, DEFAULT_CLIENT_ID);
        assert!(c.buttons.iter().all(|b| link_allowed(&b.url)));
    }

    #[test]
    fn stand_in_ids_count_as_unset() {
        for id in ["", " ", "PUT_YOUR_ID", "100000000000000000", "1000"] {
            assert!(no_client_id(id), "{id}");
        }
        for id in ["123456789012345678", "100000000000000001", "2000000000000000000"] {
            assert!(!no_client_id(id), "{id}");
        }
    }

    #[test]
    fn party_needs_an_id_and_a_maximum() {
        let st = st("scene=menu\n");
        let mut cfg = Config { party_id: "p1".into(), party_size: 5, party_max: 2, ..Config::default() };
        let a = activity(&cfg, &st, 1);
        assert_eq!(a["party"]["id"], "p1");
        assert_eq!(a["party"]["size"], json!([2, 2]), "the size never exceeds the maximum");
        cfg.party_max = 0;
        assert!(activity(&cfg, &st, 1).get("party").is_none());
    }

    #[test]
    fn images_and_buttons_only_when_set() {
        let cfg = Config {
            large_image: "logo".into(),
            buttons: vec![
                Button { label: "Site".into(), url: "https://discord.gg/abc".into() },
                Button { label: "Bad".into(), url: "ftp://x".into() },
                Button { label: "Evil".into(), url: "https://example.com".into() },
            ],
            ..Config::default()
        };
        let a = activity(&cfg, &st("scene=menu\n"), 1);
        assert_eq!(a["assets"]["large_image"], "logo");
        assert_eq!(a["buttons"].as_array().unwrap().len(), 1);
    }
}
