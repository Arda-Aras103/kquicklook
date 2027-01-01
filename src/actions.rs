use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Resolve the Obsidian inbox file path (`$LYNKEUS_INBOX` or `~/antigravity/notes/00-inbox.md`).
pub fn resolve_inbox_path() -> PathBuf {
    if let Ok(custom) = env::var("LYNKEUS_INBOX") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join("antigravity/notes/00-inbox.md")
}

/// Pure-std UTC YYYY-MM-DD formatter (Howard Hinnant's civil-from-days algorithm).
pub fn today_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

/// Append a checkbox reference to the given Obsidian inbox markdown file.
pub fn append_to_inbox(file_path: &Path, inbox_path: &Path) -> Result<String, String> {
    if let Some(parent) = inbox_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create inbox dir: {e}"))?;
    }
    let canonical = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let date = today_iso();
    let entry = format!("- [ ] {date}: [{name}](file://{})\n", canonical.display());

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(inbox_path)
        .map_err(|e| format!("open inbox: {e}"))?;
    file.write_all(entry.as_bytes())
        .map_err(|e| format!("write inbox: {e}"))?;
    Ok(format!("Added {name} to 00-inbox.md"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_today_iso_format() {
        let d = today_iso();
        assert_eq!(d.len(), 10);
        assert_eq!(&d[4..5], "-");
        assert_eq!(&d[7..8], "-");
    }

    #[test]
    fn test_append_to_inbox_writes_markdown_link() {
        let dir = env::temp_dir().join(format!("lynkeus-actions-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sample = dir.join("lecture.pdf");
        fs::write(&sample, b"pdf").unwrap();
        let inbox = dir.join("00-inbox.md");

        let msg = append_to_inbox(&sample, &inbox).unwrap();
        assert!(msg.contains("lecture.pdf"));
        let content = fs::read_to_string(&inbox).unwrap();
        assert!(content.contains("- [ ] "));
        assert!(content.contains("[lecture.pdf](file://"));

        let _ = fs::remove_dir_all(&dir);
    }
}
