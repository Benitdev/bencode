//! Compresses the long texts the binary carries (`src/packed.rs` reads
//! them): over 1 MB of repeating SVG and Markdown packs to a quarter.

use std::io::Write as _;
use std::path::Path;
use std::{env, fs};

const TEXTS: &[&str] = &["assets/file-icons/material-icons.txt", "CHANGELOG.md"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR")?;
    for text in TEXTS {
        println!("cargo::rerun-if-changed={text}");
        let name = Path::new(text).file_name().ok_or("a text without a name")?;
        let mut packed = flate2::write::DeflateEncoder::new(
            fs::File::create(Path::new(&out).join(name).with_extension("deflate"))?,
            flate2::Compression::best(),
        );
        packed.write_all(&fs::read(text)?)?;
        packed.finish()?;
    }
    Ok(())
}
