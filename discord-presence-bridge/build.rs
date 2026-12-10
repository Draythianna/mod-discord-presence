// A VIper mod's .cargo\config.toml builds a DLL with no entry point and no default libraries. Cargo
// joins the settings of every parent folder, so a bridge built under such a folder links "fine" but
// crashes the moment it starts (access violation, module "unknown"). Refuse to build it that way.
fn main() {
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default().to_uppercase();
    if flags.contains("NOENTRY") || flags.contains("NODEFAULTLIB") {
        panic!(
            "\n\nThis folder is being built with a VIper mod's DLL settings (/NOENTRY /NODEFAULTLIB), which makes \
             a program that crashes at start.\nFix: copy this folder somewhere outside any mod folder (for \
             example the Desktop) and build there,\nor run these two lines first:\n    \
             set RUSTFLAGS=-Cdebuginfo=0\n    cargo build --release\n\n"
        );
    }
}
