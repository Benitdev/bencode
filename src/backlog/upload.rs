//! Files attached to an issue or a comment: screenshots, recordings, logs.
//! Backlog takes each file first (`POST /space/attachment`), then attaches
//! it where a request names its id (`attachmentId[]`). One that no request
//! names, Backlog deletes by itself.

use std::path::PathBuf;
use std::time::Duration;

use bencode_core::mcp::BACKLOG_TOOL_TIMEOUT;
use serde_json::Value;

use super::fields::Attachment;
use super::{Config, answer, api_url, http, text};

/// For all the files of one call: a recording can take minutes on a slow
/// line, but an agent that stopped waiting would make the call again. What
/// is left of its wait is for the requests around the files.
pub(super) const UPLOADS_TIMEOUT: Duration =
    BACKLOG_TOOL_TIMEOUT.saturating_sub(Duration::from_secs(120));

/// A file on this machine, found readable before anything is sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct LocalFile {
    path: PathBuf,
    pub(super) name: String,
    pub(super) size: u64,
}

impl LocalFile {
    /// The file at `raw`, an absolute path or one under `~/`: the folder an
    /// agent works in need not be this process's.
    pub(super) fn open(raw: &str) -> Result<Self, String> {
        let path = crate::db::expand_home(raw);
        if !path.is_absolute() {
            return Err(format!("\"{raw}\" is not an absolute path"));
        }
        let at = path.display();
        let unreadable = |err: std::io::Error| format!("Cannot read {at}: {err}");
        let meta = std::fs::metadata(&path).map_err(unreadable)?;
        if !meta.is_file() {
            return Err(format!("{at} is not a file"));
        }
        if meta.len() == 0 {
            return Err(format!("{at} is empty"));
        }
        // Opened here for the reason (a folder macOS guards, say): curl
        // only says it could not read the file.
        std::fs::File::open(&path).map_err(unreadable)?;
        let name = path.file_name().unwrap_or_default();
        Ok(Self {
            name: name.to_string_lossy().into_owned(),
            size: meta.len(),
            path,
        })
    }
}

/// Sends `file` to the space within `timeout`; returns it as Backlog named
/// it, with the id that attaches it.
pub(super) fn upload(
    config: &Config,
    file: &LocalFile,
    timeout: Duration,
) -> Result<Attachment, String> {
    let url = api_url(config, "/space/attachment", &[]);
    let response = http::upload(&url, &[], "file", &file.path, &file.name, timeout)
        // curl names the host at most, never the query.
        .map_err(|err| format!("Could not reach Backlog: {err}"))?;
    uploaded(&answer(response)?)
}

fn uploaded(row: &Value) -> Result<Attachment, String> {
    let id = row.get("id").and_then(Value::as_i64);
    Ok(Attachment {
        id: id.ok_or_else(|| "Backlog gave the file no id".to_string())?,
        name: text(row, "name"),
        size: row.get("size").and_then(Value::as_u64).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_readable_file_with_something_in_it_is_taken() {
        let dir = std::env::temp_dir().join(format!("bencode-upload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |name: &str| LocalFile::open(&dir.join(name).to_string_lossy());
        std::fs::write(dir.join("Bằng chứng 画面.png"), b"png").unwrap();
        std::fs::write(dir.join("empty.mp4"), b"").unwrap();

        let file = open("Bằng chứng 画面.png").unwrap();
        assert_eq!((file.name.as_str(), file.size), ("Bằng chứng 画面.png", 3));
        assert!(open("empty.mp4").unwrap_err().ends_with("is empty"));
        assert!(open("missing.png").unwrap_err().starts_with("Cannot read"));
        assert!(open("").unwrap_err().ends_with("is not a file"));
        for relative in ["shots/a.png", "-", ""] {
            let err = LocalFile::open(relative).unwrap_err();
            assert!(err.ends_with("is not an absolute path"), "{err}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_upload_is_known_by_the_id_that_attaches_it() {
        assert_eq!(
            uploaded(&json!({ "id": 1, "name": "test.txt", "size": 8857 })).unwrap(),
            Attachment {
                id: 1,
                name: "test.txt".into(),
                size: 8857,
            }
        );
        assert!(uploaded(&json!({ "name": "test.txt" })).is_err());
        assert!(uploaded(&Value::Null).is_err());
    }
}
