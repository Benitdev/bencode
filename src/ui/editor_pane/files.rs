//! Pure file IO for the editor: guarded reads and atomic, permission-preserving saves.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Largest file the native editor opens.
pub const MAX_EDITOR_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// How much of a file is scanned for NUL bytes to spot binaries.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Why a file was not opened in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    NotAFile,
    TooLarge { bytes: u64, limit: u64 },
    Binary,
    NotUtf8,
    Io(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile => write!(f, "Not a regular file."),
            Self::TooLarge { bytes, limit } => write!(
                f,
                "File is {} MB; the editor opens files up to {} MB.",
                bytes.div_ceil(1024 * 1024),
                limit / (1024 * 1024)
            ),
            Self::Binary => write!(f, "Binary files cannot be edited."),
            Self::NotUtf8 => write!(f, "File is not valid UTF-8 text."),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

/// Detects the syntax highlighter language from a file extension.
pub fn detect_language(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    match ext {
        "rs" => "Rust",
        "ts" | "tsx" => "TypeScript",
        "js" | "jsx" => "JavaScript",
        "py" => "Python",
        "json" => "JSON",
        "md" | "markdown" => "Markdown",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "html" | "htm" => "HTML",
        "css" | "scss" => "CSS",
        "sh" | "bash" | "zsh" => "Shell",
        "sql" => "SQL",
        "csv" => "CSV",
        "tsv" => "TSV",
        _ => "Plain text",
    }
}

/// Resolves a workspace-relative or absolute path.
pub fn resolve_path(cwd: &str, path: &str) -> PathBuf {
    let candidate = Path::new(path);
    if crate::remote::is_remote(path) {
        return candidate.to_path_buf();
    }
    if !crate::remote::is_remote(cwd)
        && let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if candidate.is_absolute() {
        // An absolute path in a project on a machine is a path there.
        if let Some(parsed) = bencode_core::remote::path::parse(cwd) {
            return PathBuf::from(crate::remote::remote_path(parsed.machine, path));
        }
        candidate.to_path_buf()
    } else {
        Path::new(cwd).join(candidate)
    }
}

/// A path inside `cwd` as the workspace names it (relative), so a link
/// written absolute opens the tab the Explorer would; any other path as is.
pub fn relative_to(cwd: &str, path: &str) -> String {
    let base = cwd.trim_end_matches('/');
    match path
        .strip_prefix(base)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) if !base.is_empty() && !rest.is_empty() => rest.to_string(),
        _ => path.to_string(),
    }
}

/// The last path component, for tab titles and messages.
pub fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Lines as the editor counts them: an empty buffer holds one.
pub fn count_lines(text: &str) -> usize {
    text.bytes().filter(|b| *b == b'\n').count() + 1
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    pub(super) fn encode(self, text: &str) -> io::Result<Vec<u8>> {
        match self {
            Self::Utf8 => Ok(text.as_bytes().to_vec()),
            Self::Utf16Le | Self::Utf16Be => Ok(std::iter::once(0xfeff)
                .chain(text.encode_utf16())
                .flat_map(|unit| {
                    if self == Self::Utf16Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    }
                })
                .collect()),
            Self::Windows1252 => {
                let mut bytes = Vec::with_capacity(text.len());
                for ch in text.chars() {
                    let byte = match ch as u32 {
                        0..=127 | 160..=255 => ch as u8,
                        _ => CP1252.iter().position(|&c| c == ch)
                            .map(|i| i as u8 + 128)
                            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData,
                                format!("Cannot save {ch:?} in Windows-1252. Convert the file to UTF-8 first.")))?,
                    };
                    bytes.push(byte);
                }
                if !bytes.is_ascii()
                    && (bytes.starts_with(&[255, 254])
                        || bytes.starts_with(&[254, 255])
                        || has_utf8_sequence(&bytes))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Ambiguous Windows-1252 encoding. Convert the file to UTF-8 first.",
                    ));
                }
                Ok(bytes)
            }
        }
    }
}

fn has_utf8_sequence(bytes: &[u8]) -> bool {
    bytes.utf8_chunks().any(|chunk| !chunk.valid().is_ascii())
}

pub fn read_text_file(path: &Path, limit: u64) -> Result<String, ReadError> {
    read_encoded(path, limit).map(|(text, _)| text)
}

pub(super) fn read_existing_encoded(
    path: &Path,
    limit: u64,
) -> Result<Option<(String, Encoding)>, ReadError> {
    if path.to_str().is_none_or(|p| !crate::remote::is_remote(p)) {
        match fs::metadata(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(ReadError::Io(err.to_string())),
            Ok(_) => {}
        }
    }
    read_encoded(path, limit).map(Some)
}

pub(super) fn read_encoded(path: &Path, limit: u64) -> Result<(String, Encoding), ReadError> {
    let lenient_encoding = super::csv_preview::is_csv_path(&path.to_string_lossy());
    if let Some(remote) = path.to_str().filter(|p| crate::remote::is_remote(p)) {
        let file = crate::remote::files::read(remote, limit + 1)
            .map_err(|e| ReadError::Io(e.to_string()))?;
        if file.meta.kind != bencode_core::remote::protocol::EntryKind::File {
            return Err(ReadError::NotAFile);
        }
        check_size(file.meta.size, limit)?;
        check_size(file.bytes.0.len() as u64, limit)?;
        return decode_for_path(file.bytes.0, lenient_encoding);
    }
    let meta = fs::metadata(path).map_err(|e| ReadError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    check_size(meta.len(), limit)?;
    let bytes = fs::read(path).map_err(|e| ReadError::Io(e.to_string()))?;
    check_size(bytes.len() as u64, limit)?;
    decode_for_path(bytes, lenient_encoding)
}

fn check_size(bytes: u64, limit: u64) -> Result<(), ReadError> {
    if bytes > limit {
        return Err(ReadError::TooLarge { bytes, limit });
    }
    Ok(())
}

#[cfg(test)]
fn decode_text(bytes: Vec<u8>) -> Result<String, ReadError> {
    decode_for_path(bytes, false).map(|(text, _)| text)
}

fn decode_for_path(bytes: Vec<u8>, lenient_8bit: bool) -> Result<(String, Encoding), ReadError> {
    if let Some(decoded) = decode_utf16_bom(&bytes) {
        let encoding = if bytes[0] == 255 {
            Encoding::Utf16Le
        } else {
            Encoding::Utf16Be
        };
        return decoded.map(|text| (text, encoding));
    }
    let sniff = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if sniff.contains(&0) {
        return Err(ReadError::Binary);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok((text, Encoding::Utf8)),
        // A damaged UTF-8 export must not be silently reinterpreted as Windows-1252.
        Err(err) if lenient_8bit && !has_utf8_sequence(err.as_bytes()) => {
            Ok((decode_lenient_8bit(err.as_bytes()), Encoding::Windows1252))
        }
        Err(_) => Err(ReadError::NotUtf8),
    }
}

/// Decodes UTF-16 LE (`FF FE`) or UTF-16 BE (`FE FF`) when a BOM is present.
fn decode_utf16_bom(bytes: &[u8]) -> Option<Result<String, ReadError>> {
    let (le, rest) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        _ => return None,
    };
    let (chunks, remainder) = rest.as_chunks::<2>();
    if !remainder.is_empty() {
        return Some(Err(ReadError::NotUtf8));
    }
    let units = chunks.iter().map(|&pair| {
        if le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    let mut out = String::with_capacity(rest.len() / 2);
    for ch in char::decode_utf16(units) {
        match ch {
            Ok(ch) => out.push(ch),
            Err(_) => return Some(Err(ReadError::NotUtf8)),
        }
    }
    Some(Ok(out))
}

// Windows-1252 C1 range (0x80..=0x9F).
const CP1252: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];
fn decode_lenient_8bit(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            0x00..=0x7F => out.push(b as char),
            0x80..=0x9F => out.push(CP1252[(b - 0x80) as usize]),
            0xA0..=0xFF => out.push(b as char),
        }
    }
    out
}

/// Writes through a sibling temp file and a rename, keeping the original's permissions.
pub fn atomic_write(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let contents = contents.as_ref();
    if let Some(remote) = path.to_str().filter(|p| crate::remote::is_remote(p)) {
        return crate::remote::files::write(remote, contents);
    }
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = dir.join(format!(
        ".{}.bencode-save-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let permissions = fs::metadata(&target).ok().map(|m| m.permissions());
    let result = write_temp(&temp, contents, permissions).and_then(|()| fs::rename(&temp, &target));
    if result.is_err()
        && let Err(err) = fs::remove_file(&temp)
        && err.kind() != io::ErrorKind::NotFound
    {
        log::warn!("could not remove temp file {}: {err}", temp.display());
    }
    result
}

fn write_temp(
    temp: &Path,
    contents: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    let mut file = File::create_new(temp)?;
    file.write_all(contents)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_inside_the_workspace_becomes_relative() {
        assert_eq!(relative_to("/repo", "/repo/src/a.rs"), "src/a.rs");
        assert_eq!(relative_to("/repo/", "/repo/src/a.rs"), "src/a.rs");
        assert_eq!(relative_to("/repo", "/repository/a.rs"), "/repository/a.rs");
        assert_eq!(relative_to("/repo", "src/a.rs"), "src/a.rs");
        assert_eq!(relative_to("", "/a.rs"), "/a.rs");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bencode-editor-{tag}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn decode_refuses_binaries_and_invalid_utf8() {
        assert_eq!(
            decode_text(b"fn main() {}\n".to_vec()).unwrap(),
            "fn main() {}\n"
        );
        assert_eq!(decode_text(vec![0x89, b'P', 0, 1]), Err(ReadError::Binary));
        assert_eq!(decode_text(vec![0xff, 0xfe, b'a']), Err(ReadError::NotUtf8));
    }

    #[test]
    fn read_refuses_oversized_missing_and_directories() {
        let dir = temp_dir("read");
        let file = dir.join("big.txt");
        fs::write(&file, "0123456789").unwrap();
        assert_eq!(
            read_text_file(&file, 4),
            Err(ReadError::TooLarge {
                bytes: 10,
                limit: 4
            })
        );
        assert_eq!(read_text_file(&file, 64).unwrap(), "0123456789");
        assert_eq!(read_text_file(&dir, 64), Err(ReadError::NotAFile));
        assert!(matches!(
            read_text_file(&dir.join("missing"), 64),
            Err(ReadError::Io(_))
        ));
        let bin = dir.join("x.bin");
        fs::write(&bin, [1u8, 0, 2]).unwrap();
        assert_eq!(read_text_file(&bin, 64), Err(ReadError::Binary));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn atomic_write_replaces_contents_and_leaves_no_temp() {
        let dir = temp_dir("save");
        let file = dir.join("a.rs");
        fs::write(&file, "old").unwrap();
        atomic_write(&file, "new contents").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new contents");
        let entries: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(entries.len(), 1, "temp file left behind");
        atomic_write(&dir.join("fresh.txt"), "created").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("fresh.txt")).unwrap(),
            "created"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = temp_dir("perm");
        let file = dir.join("run.sh");
        fs::write(&file, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        atomic_write(&file, "#!/bin/sh\necho hi\n").unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);

        let link = dir.join("link.sh");
        symlink(&file, &link).unwrap();
        atomic_write(&link, "via link").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "via link");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn atomic_write_fails_in_missing_directory() {
        let dir = temp_dir("missing");
        assert!(atomic_write(&dir.join("nope/a.txt"), "x").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_in_a_project_on_a_machine_stay_there() {
        assert_eq!(
            resolve_path("remote://m-1/home/me/app", "src/a.rs"),
            PathBuf::from("remote://m-1/home/me/app/src/a.rs")
        );
        assert_eq!(
            resolve_path("remote://m-1/home/me/app", "/etc/hosts"),
            PathBuf::from("remote://m-1/etc/hosts")
        );
        assert_eq!(
            resolve_path("/Users/me/app", "remote://m-1/x"),
            PathBuf::from("remote://m-1/x")
        );
    }

    #[test]
    fn decode_supports_utf16_bom_and_lenient_csv() {
        let utf16_le = vec![0xFF, 0xFE, b'a', 0, b',', 0, b'b', 0];
        assert_eq!(decode_text(utf16_le).unwrap(), "a,b");

        let utf16_be = vec![0xFE, 0xFF, 0, b'a', 0, b',', 0, b'b'];
        assert_eq!(decode_text(utf16_be).unwrap(), "a,b");

        let dir = temp_dir("csv-enc");
        let csv = dir.join("export.csv");
        // Windows-1252 euro sign (0x80) and accented e (0xE9).
        fs::write(&csv, b"item,price\ncaf\xe9,\x8010\n").unwrap();
        assert_eq!(read_text_file(&csv, 64).unwrap(), "item,price\ncafé,€10\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn helpers_resolve_paths_and_count_lines() {
        assert_eq!(
            resolve_path("/ws", "src/a.rs"),
            PathBuf::from("/ws/src/a.rs")
        );
        assert_eq!(resolve_path("/ws", "/abs/b.rs"), PathBuf::from("/abs/b.rs"));
        assert_eq!(file_name("src/ui/a.rs"), "a.rs");
        assert_eq!(count_lines(""), 1);
        assert_eq!(count_lines("a\nb\n"), 3);
        assert_eq!(detect_language("x.tsx"), "TypeScript");
        assert_eq!(detect_language("items.csv"), "CSV");
        assert_eq!(detect_language("items.tsv"), "TSV");
    }
    #[test]
    fn editor_saves_original_encoding_and_refuses_lossy_changes() {
        use super::super::{disk_sync::content_hash, save_unless_changed};
        let dir = temp_dir("roundtrip");
        let file = dir.join("prices.csv");
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Utf8] {
            let before = "name\nTiếng Việt 🎵";
            let after = "name\nTiếng Việt 🎵 mới";
            fs::write(&file, encoding.encode(before).unwrap()).unwrap();
            assert!(save_unless_changed(&file, after, content_hash(before)).is_ok());
            assert_eq!(
                read_encoded(&file, 1024).unwrap(),
                (after.to_owned(), encoding)
            );
        }
        fs::write(&file, b"caf\xe9,\x8010").unwrap();
        assert!(save_unless_changed(&file, "café,€20", content_hash("café,€10")).is_ok());
        assert_eq!(fs::read(&file).unwrap(), b"caf\xe9,\x8020");
        assert!(save_unless_changed(&file, "café,🎵", content_hash("café,€20")).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"caf\xe9,\x8020");

        let mixed = ["Tiếng Việt".as_bytes(), &[0xff]].concat();
        fs::write(&file, &mixed).unwrap();
        assert_eq!(read_text_file(&file, 1024), Err(ReadError::NotUtf8));
        assert!(save_unless_changed(&file, "overwrite", content_hash("café,€20")).is_err());
        assert_eq!(fs::read(&file).unwrap(), mixed);

        // Saving a buffer whose backing file was removed recreates it as UTF-8.
        fs::remove_file(&file).unwrap();
        assert!(save_unless_changed(&file, "recreated", content_hash("old")).is_ok());
        assert_eq!(fs::read_to_string(&file).unwrap(), "recreated");
        fs::remove_dir_all(dir).unwrap();
    }
}
