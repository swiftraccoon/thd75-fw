//! Pass the absolute path of the shared linker script to rustc.
//!
//! Cargo runs this before `cargo build` and lets us pass per-crate
//! linker arguments. The shared `linker.ld` lives one directory up at
//! `firmware/linker.ld`. The path must be absolute because the
//! linker's working directory is not the crate's manifest dir.

use std::path::Path;

fn main() {
    // The native test harness uses the host's startup code and linker.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let linker_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../linker.ld");
    let path_display = linker_script.display();
    println!("cargo:rustc-link-arg=-T{path_display}");
    println!("cargo:rerun-if-changed={path_display}");
}
