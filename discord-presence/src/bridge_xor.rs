// Shared by build.rs (encodes the bridge program) and lib.rs (decodes it). Same function both ways:
// VIper's patcher rewrites byte patterns it finds anywhere in a mod DLL (it turned 22 `mov rcx, gs:[58h]`
// instructions inside the embedded exe into calls), which breaks the exe. A stored copy that is
// scrambled with this key stream contains no such patterns, and is unscrambled before it is written.
fn bridge_key(i: usize) -> u8 {
    (((i as u32).wrapping_mul(2_654_435_761)) >> 24) as u8 ^ 0x5A
}
