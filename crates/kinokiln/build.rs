//! Stamps each build with a unique id so the MCP server can tell when the running daemon
//! is from an older build and restart it. Cargo reruns this whenever a package file changes.
fn main() {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("cargo:rustc-env=KINOKILN_BUILD_ID={ts}");
}
