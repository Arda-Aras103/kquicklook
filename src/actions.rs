use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_INLINE_BYTES: u64 = 14 * 1024 * 1024;
const DEFAULT_GEMINI_MODEL: &str = "gemini-helium";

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

/// Block private/PII directories (`notes/30-reports/`, `context/`, `~/Documents/`) from external API calls.
pub fn is_private_path(path: &Path) -> bool {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(home) = env::var("HOME") {
        let docs = PathBuf::from(&home).join("Documents");
        if canonical == docs || canonical.starts_with(&docs) {
            return true;
        }
    }
    let parts: Vec<&str> = canonical
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    if parts.windows(2).any(|w| w == ["notes", "30-reports"]) {
        return true;
    }
    parts.iter().any(|&p| p == "context")
}

fn resolve_gemini_bin() -> PathBuf {
    if let Ok(custom) = env::var("GEMINI_API_BIN") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = env::var("HOME") {
        let local_bin = PathBuf::from(home).join(".local/bin/gemini-api");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    PathBuf::from("gemini-api")
}

/// Summarize a local file using `gemini-api analyze -m gemini-helium`.
pub fn summarize_with_gemini(path: &Path) -> Result<String, String> {
    if path.is_dir() {
        return Err("AI summary supports files only (not directories).".to_string());
    }
    if is_private_path(path) {
        return Err("Blocked: private/PII path (notes/30-reports, context, or ~/Documents).".to_string());
    }
    let meta = fs::metadata(path).map_err(|e| format!("read file metadata: {e}"))?;
    if meta.len() > MAX_INLINE_BYTES {
        return Err(format!(
            "File too large for inline summary ({:.1} MB > 14 MB limit).",
            meta.len() as f64 / (1024.0 * 1024.0)
        ));
    }

    let bin = resolve_gemini_bin();
    let output = Command::new(&bin)
        .arg("analyze")
        .arg("-m")
        .arg(DEFAULT_GEMINI_MODEL)
        .arg("-i")
        .arg(path)
        .arg("Summarize this file concisely in 4-6 bullet points using only what is in the file.")
        .output()
        .map_err(|e| format!("failed to run {}: {e}", bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if detail.is_empty() {
            format!("gemini-api exited with {}", output.status)
        } else {
            detail
        });
    }

    let summary = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if summary.is_empty() {
        return Err("gemini-api returned an empty summary.".to_string());
    }
    Ok(summary)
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

    #[test]
    fn test_is_private_path_blocks_reports_and_context() {
        assert!(is_private_path(Path::new("/tmp/ws/notes/30-reports/career.md")));
        assert!(is_private_path(Path::new("/tmp/ws/context/prefs.md")));
        assert!(!is_private_path(Path::new("/tmp/ws/notes/10-courses/os.md")));
    }

    #[test]
    fn test_summarize_blocks_dir_and_private() {
        let err = summarize_with_gemini(&env::temp_dir()).unwrap_err();
        assert!(err.contains("directories"));
        let err_priv = summarize_with_gemini(Path::new("/tmp/ws/notes/30-reports/career.md")).unwrap_err();
        assert!(err_priv.contains("Blocked"));
    }
}
