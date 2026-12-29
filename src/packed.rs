//! Texts `build.rs` compressed into the binary.

use std::io::Read as _;

pub const MATERIAL_ICONS: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/material-icons.deflate"));
pub const CHANGELOG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/CHANGELOG.deflate"));

/// The text as it was in the repository.
pub fn unpack(packed: &[u8]) -> String {
    let mut text = String::new();
    if let Err(err) = flate2::read::DeflateDecoder::new(packed).read_to_string(&mut text) {
        log::error!("a text built into BenCode does not unpack: {err}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_unpack_to_their_files() {
        assert_eq!(unpack(CHANGELOG), include_str!("../CHANGELOG.md"));
        assert_eq!(
            unpack(MATERIAL_ICONS),
            include_str!("../assets/file-icons/material-icons.txt")
        );
    }
}
