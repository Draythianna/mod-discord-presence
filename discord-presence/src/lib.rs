//! Discord presence, game side: writes what the player is doing to a small file.
//!
//! A VIper mod is a freestanding `#![no_std]` DLL with no network or pipe access, so it can't talk
//! to Discord itself. It writes `mods\viper-discord-presence\state.txt` every few seconds, and the
//! companion `viper-discord-bridge` program turns that into a Discord Rich Presence (see its
//! `discord-presence.toml`).
//!
//! The file is `key=value` lines:
//!
//! | Key       | Values                                                       |
//! |-----------|--------------------------------------------------------------|
//! | `scene`   | `menu` (loading or menus), `foot`, `vehicle`, `flying`, `cutscene` |
//! | `vehicle` | the name the game shows for the vehicle ("Make Name"), or empty |
//! | `wanted`  | the wanted level, 0 to 6                                     |
//! | `clock`   | the game clock, `HH:MM`                                      |
//! | `activity`| `stand`, `walk`, `run`, `sprint`, `swim`, `fall`, `drive`, `fly` (empty in menus) |
//! | `x` `y` `z` | the player's position in whole metres                      |
//! | `mph` `kmh` `kts` `ms` | the player's (or vehicle's) speed; `ms` has one decimal |
//!
//! The bridge program is embedded in the DLL. On start the mod writes it to
//! `mods\viper-discord-presence\` and starts it (hidden), unless one is already running.
//!
//! Settings (`[mod]` in viper.toml): `interval_ms` (default 5000, at least 1000) is how often the
//! file is written. It is written even when nothing changed, because the bridge treats a file that
//! stops changing as "the game is closed". `launch_bridge = false` stops the mod starting the
//! bridge; `bridge_window = true` gives the bridge a visible console window.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

use viper::schedule::Flow;
use viper::query::Hits;
use viper::{Game, Mod, Model, Player, Result, Vec3, Vehicle};

viper::register!(register);

const STATE_FILE: &str = "state.txt";

/// The bridge program, built into the DLL scrambled (see build.rs and bridge_xor.rs). Empty when it
/// wasn't there at build time.
static BRIDGE_ENC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bridge.bin"));

include!("bridge_xor.rs");

/// The bridge program, unscrambled.
fn bridge_exe() -> Vec<u8> {
    BRIDGE_ENC.iter().enumerate().map(|(i, b)| b ^ bridge_key(i)).collect()
}
/// Default settings for the bridge; written only when the file isn't there yet.
static BRIDGE_TOML: &[u8] = include_bytes!("../bridge/discord-presence.toml");
const BRIDGE_EXE_NAME: &str = "viper-discord-bridge.exe";
const BRIDGE_TOML_NAME: &str = "discord-presence.toml";
/// The mod's folder under `mods\` (what `write_mod_file` writes into).
const MOD_SUBDIR: &str = "mods\\viper-discord-presence";
/// Held by a running bridge (the bridge creates the same name).
const BRIDGE_MUTEX: &str = "Local\\viper-discord-presence-bridge";

fn register(m: &mut Mod) {
    m.description("Writes what you are doing to a file, for the Discord presence bridge.");
    let every = m.setting_u64("interval_ms").unwrap_or(5000).max(1000);
    let launch = m.setting_bool("launch_bridge").unwrap_or(true);
    let window = m.setting_bool("bridge_window").unwrap_or(false);
    // Seconds without any movement before the menu text shows (the game gives no pause signal).
    let idle_ms = m.setting_u64("idle_menu_secs").unwrap_or(20).saturating_mul(1000);
    m.on_start(move |g| {
        if launch {
            start_bridge_once(g, window);
        }
        // The last vehicle looked up: the game's vehicle list is long, so it is read once per model.
        let mut track = Track::default();
        // After a quick restart of the game the old bridge may still have been running (and closing,
        // because its game ended) when it was looked for. One more look, 15 s in, starts a new one.
        let mut waited: u64 = 0;
        let mut rechecked = !launch;
        g.every(every, move |g| {
            if let Err(e) = write_state(g, &mut track, every, idle_ms) {
                viper::log!("discord presence: {e}");
            }
            if !rechecked {
                waited += every;
                if waited >= 15_000 {
                    rechecked = true;
                    if bridge_running() == Some(false) {
                        viper::log!("discord presence: no bridge is running; starting one");
                        start_bridge_once(g, window);
                    }
                }
            }
            Ok(Flow::Continue)
        });
        Ok(())
    });
}

/// What is remembered between writes.
#[derive(Default)]
struct Track {
    /// The last vehicle looked up: the game's vehicle list is long, so it is read once per model.
    known: Option<(Model, String)>,
    /// Where the player was and which way they faced at the last write.
    last: Option<(Vec3, f32)>,
    /// How long they have not moved, in ms.
    still_ms: u64,
}

impl Track {
    /// Notes the player's pose; the time since it last changed, in ms.
    fn moved(&mut self, pos: Vec3, heading: f32, elapsed_ms: u64) -> u64 {
        let still = match self.last {
            Some((p, h)) => {
                (pos.x - p.x).abs() + (pos.y - p.y).abs() + (pos.z - p.z).abs() < 0.5 && (heading - h).abs() < 0.03
            }
            None => false,
        };
        self.last = Some((pos, heading));
        self.still_ms = if still { self.still_ms.saturating_add(elapsed_ms) } else { 0 };
        self.still_ms
    }
}

fn write_state(g: &Game<'_>, track: &mut Track, every_ms: u64, idle_ms: u64) -> Result<()> {
    let mut s = String::new();
    let (hour, minute) = g.clock();
    match g.player() {
        Err(_) => s.push_str("scene=menu\nvehicle=\nwanted=0\n"),
        Ok(me) => {
            let vehicle = me.vehicle().ok().flatten();
            let name = match &vehicle {
                Some(v) => v.model().map(|m| vehicle_name(g, m, &mut track.known)).unwrap_or_default(),
                None => String::new(),
            };
            // No movement for a while: treat it as the menus (or a pause), which the game doesn't announce.
            let idle = match (me.position(), me.heading()) {
                (Ok(p), Ok(h)) => track.moved(p, h, every_ms),
                _ => 0,
            };
            // A vehicle well above the ground or the water is flying (VIper can't ask a model's class).
            let flying = match (&vehicle, me.position()) {
                (Some(v), Ok(pos)) => airborne(g, v, pos),
                _ => false,
            };
            let scene = if g.cutscene_active() {
                "cutscene"
            } else if idle_ms > 0 && idle >= idle_ms && !flying {
                "menu"
            } else if flying {
                "flying"
            } else if vehicle.is_some() {
                "vehicle"
            } else {
                "foot"
            };
            let wanted = me.wanted_level().unwrap_or(0);
            s.push_str(&format!("scene={scene}\nvehicle={name}\nwanted={wanted}\n"));
            if let Ok(pos) = me.position() {
                let activity = activity(g, &me, pos, vehicle.is_some(), flying);
                s.push_str(&format!(
                    "activity={activity}\nx={}\ny={}\nz={}\n",
                    pos.x as i32, pos.y as i32, pos.z as i32
                ));
                if let Ok(v) = me.velocity() {
                    let ms = sqrt(v.x * v.x + v.y * v.y + v.z * v.z);
                    s.push_str(&format!(
                        "mph={}\nkmh={}\nkts={}\nms={:.1}\n",
                        (ms * 2.236_936 + 0.5) as i32,
                        (ms * 3.6 + 0.5) as i32,
                        (ms * 1.943_844 + 0.5) as i32,
                        ms
                    ));
                }
            }
        }
    }
    s.push_str(&format!("clock={hour:02}:{minute:02}\n"));
    g.write_mod_file(STATE_FILE, s.as_bytes())
}

/// Square root by Newton's method (a no_std DLL has no `f32::sqrt`).
fn sqrt(x: f32) -> f32 {
    if !(x > 0.0) {
        return 0.0;
    }
    let mut r = if x > 1.0 { x } else { 1.0 };
    for _ in 0..30 {
        r = 0.5 * (r + x / r);
    }
    r
}

/// Whether a vehicle at `pos` is high above whatever is below it: the map's ground (a probe straight
/// down) or the water's surface. Over open sea with neither found, only a great height counts.
fn airborne(g: &Game<'_>, vehicle: &Vehicle<'_>, pos: Vec3) -> bool {
    const HEIGHT: f32 = 8.0;
    let below = Vec3 { x: pos.x, y: pos.y, z: pos.z - 400.0 };
    let ground = g
        .raycast(pos, below, Hits::MAP, Some(vehicle))
        .ok()
        .flatten()
        .map(|hit| hit.position.z);
    let water = g.water_height(pos).ok().flatten();
    let surface = match (ground, water) {
        (Some(a), Some(b)) => Some(if a > b { a } else { b }),
        (a, b) => a.or(b),
    };
    match surface {
        Some(z) => pos.z - z > HEIGHT,
        None => pos.z > 120.0,
    }
}

/// What the player is doing, from the speed and the world around: there is no "is swimming" call, so
/// this is a guess from the speed, the fall rate and whether the player is at the water's surface.
fn activity(g: &Game<'_>, me: &Player<'_>, pos: Vec3, in_vehicle: bool, flying: bool) -> &'static str {
    if flying {
        return "fly";
    }
    if in_vehicle {
        return "drive";
    }
    if let Ok(Some(surface)) = g.water_height(pos) {
        // The ped's origin is about hip height: at or under the surface means in the water.
        if pos.z <= surface + 0.3 {
            return "swim";
        }
    }
    let Ok(v) = me.velocity() else { return "stand" };
    if v.z < -7.0 {
        return "fall";
    }
    // Speed along the ground, in m/s, squared (no square root in a no_std DLL).
    let ground2 = v.x * v.x + v.y * v.y;
    if ground2 < 0.16 {
        "stand"
    } else if ground2 < 5.76 {
        "walk"
    } else if ground2 < 27.04 {
        "run"
    } else {
        "sprint"
    }
}

/// "Make Name" for a vehicle model, from the game's own list.
fn vehicle_name(g: &Game<'_>, model: Model, known: &mut Option<(Model, String)>) -> String {
    if let Some((m, name)) = known {
        if *m == model {
            return name.clone();
        }
    }
    let name = g
        .vehicle_models()
        .into_iter()
        .find(|v| v.model == model)
        .map(|v| {
            // A line break would end the value early.
            let text = if v.make.is_empty() { v.name } else { format!("{} {}", v.make, v.name) };
            text.replace(['\n', '\r'], " ")
        })
        .unwrap_or_default();
    *known = Some((model, name.clone()));
    name
}

// ---- starting the bridge --------------------------------------------------------------------

type OpenMutexWFn = unsafe extern "system" fn(u32, i32, *const u16) -> *mut c_void;
type CloseHandleFn = unsafe extern "system" fn(*mut c_void) -> i32;
type GetCurrentProcessIdFn = unsafe extern "system" fn() -> u32;
type GetCurrentDirectoryWFn = unsafe extern "system" fn(u32, *mut u16) -> u32;
type CreateProcessWFn = unsafe extern "system" fn(
    *const u16,
    *mut u16,
    *const c_void,
    *const c_void,
    i32,
    u32,
    *const c_void,
    *const u16,
    *const StartupInfoW,
    *mut ProcessInformation,
) -> i32;

const SYNCHRONIZE: u32 = 0x0010_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Leave the game's job object, if it has one that allows it, so the bridge isn't ended with the game.
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_count_chars: u32,
    y_count_chars: u32,
    fill_attribute: u32,
    flags: u32,
    show_window: u16,
    reserved2: u16,
    reserved2_ptr: *mut u8,
    std_input: *mut c_void,
    std_output: *mut c_void,
    std_error: *mut c_void,
}

#[repr(C)]
struct ProcessInformation {
    process: *mut c_void,
    thread: *mut c_void,
    process_id: u32,
    thread_id: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// A kernel32 function by name, resolved the way VIper's own host calls are.
unsafe fn kernel32<F: Copy>(name: &str) -> Option<F> {
    let p = viper::host::resolve_proc("kernel32.dll", name)?;
    Some(core::mem::transmute_copy::<*const c_void, F>(&p))
}

/// Whether a bridge holds the named mutex (`None` when that can't be told).
fn bridge_running() -> Option<bool> {
    unsafe {
        let open: OpenMutexWFn = kernel32("OpenMutexW")?;
        let close: CloseHandleFn = kernel32("CloseHandle")?;
        let name = wide(BRIDGE_MUTEX);
        let h = open(SYNCHRONIZE, 0, name.as_ptr());
        if h.is_null() {
            Some(false)
        } else {
            close(h);
            Some(true)
        }
    }
}

/// The game's current directory (VIper's launcher makes the game folder current).
fn game_dir() -> Option<String> {
    unsafe {
        let get: GetCurrentDirectoryWFn = kernel32("GetCurrentDirectoryW")?;
        let mut buf = [0u16; 520];
        let n = get(buf.len() as u32, buf.as_mut_ptr()) as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

fn write_if_different(g: &Game<'_>, name: &str, data: &[u8]) {
    let same = g.read_mod_file(name).map(|d| d.as_slice() == data).unwrap_or(false);
    if !same {
        match g.write_mod_file(name, data) {
            Ok(()) => viper::log!("discord presence: wrote {name}"),
            Err(e) => viper::log!("discord presence: could not write {name}: {e}"),
        }
    }
}

/// Writes the bridge out and starts it unless one is already running.
fn start_bridge_once(g: &Game<'_>, window: bool) {
    if BRIDGE_ENC.is_empty() {
        viper::log!("discord presence: this build has no bridge program inside; start viper-discord-bridge.exe yourself");
        return;
    }
    // The settings are the user's: written once, never replaced.
    if g.read_mod_file(BRIDGE_TOML_NAME).is_err() {
        let _ = g.write_mod_file(BRIDGE_TOML_NAME, BRIDGE_TOML);
    }
    match bridge_running() {
        Some(true) => {
            viper::log!("discord presence: the bridge is already running");
            return;
        }
        Some(false) => {}
        None => {
            viper::log!("discord presence: could not check for a running bridge; not starting one");
            return;
        }
    }
    let exe_bytes = bridge_exe();
    if !exe_bytes.starts_with(b"MZ") {
        viper::log!("discord presence: the bridge inside this DLL is damaged; not starting it");
        return;
    }
    viper::log!("discord presence: the bridge inside this DLL is {} bytes", exe_bytes.len());
    write_if_different(g, BRIDGE_EXE_NAME, &exe_bytes);
    let Some(game) = game_dir() else {
        viper::log!("discord presence: could not read the game folder");
        return;
    };
    let dir = format!("{game}\\{MOD_SUBDIR}");
    let exe = format!("{dir}\\{BRIDGE_EXE_NAME}");
    // The bridge gets the game folder as its argument, so it finds mods\ whatever its own settings say.
    // The game's process id is the third argument: the bridge closes when that process ends.
    let pid = unsafe { kernel32::<GetCurrentProcessIdFn>("GetCurrentProcessId").map(|f| f()) }.unwrap_or(0);
    let mut cmdline = wide(&format!("\"{exe}\" \"{game}\" {pid}"));
    let cwd = wide(&dir);
    unsafe {
        let Some(create) = kernel32::<CreateProcessWFn>("CreateProcessW") else {
            viper::log!("discord presence: CreateProcessW not found");
            return;
        };
        let close: Option<CloseHandleFn> = kernel32("CloseHandle");
        let mut si: StartupInfoW = core::mem::zeroed();
        si.cb = core::mem::size_of::<StartupInfoW>() as u32;
        let mut pi: ProcessInformation = core::mem::zeroed();
        let base = if window { CREATE_NEW_CONSOLE } else { CREATE_NO_WINDOW };
        let mut try_start = |flags: u32| {
            create(
                core::ptr::null(),
                cmdline.as_mut_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                0,
                flags,
                core::ptr::null(),
                cwd.as_ptr(),
                &si,
                &mut pi,
            )
        };
        // Windows refuses the breakaway flag when the job doesn't allow it: then start without it.
        let mut ok = try_start(base | CREATE_BREAKAWAY_FROM_JOB);
        if ok == 0 {
            ok = try_start(base);
            if ok != 0 {
                viper::log!("discord presence: started the bridge inside the game's job (it may end with the game)");
            }
        }
        if ok == 0 {
            viper::log!("discord presence: could not start {exe}");
            return;
        }
        if let Some(close) = close {
            close(pi.process);
            close(pi.thread);
        }
    }
    viper::log!("discord presence: started the bridge");
}
