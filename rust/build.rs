//! Optionally compile a local PNX registry into the server. No network access.
use std::{fs, io, path::Path};

fn main() -> io::Result<()> {
    // Watch the directory so adding or removing the optional file also
    // invalidates an incremental build, without watching a missing path.
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rustc-check-cfg=cfg(embedded_structures)");
    let path = Path::new("assets/structures.nbt");
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() || !(1..=32 << 20).contains(&metadata.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "assets/structures.nbt must be a nonempty regular file up to 32 MiB",
        ));
    }
    println!("cargo:rustc-cfg=embedded_structures");
    println!("cargo:warning=Embedding assets/structures.nbt in the Axolotl-Rs binary");
    Ok(())
}
