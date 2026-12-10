// The mod embeds the bridge program. Put viper-discord-bridge.exe in `bridge\` before building;
// without it the mod still builds (and says so in viper.log), it just can't start the bridge.
// The copy inside the DLL is scrambled (see src/bridge_xor.rs) so VIper's patcher leaves it alone.
use std::{env, fs, path::PathBuf};

include!("src/bridge_xor.rs");

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("bridge.bin");
    let exe = PathBuf::from("bridge").join("viper-discord-bridge.exe");
    println!("cargo:rerun-if-changed=bridge");
    println!("cargo:rerun-if-changed=bridge/viper-discord-bridge.exe");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/bridge_xor.rs");
    let mut bytes = fs::read(&exe).unwrap_or_default();
    if bytes.is_empty() {
        println!("cargo:warning=bridge/viper-discord-bridge.exe not found: the mod will not start a bridge");
    }
    for (i, b) in bytes.iter_mut().enumerate() {
        *b ^= bridge_key(i);
    }
    fs::write(out, bytes).unwrap();
}
