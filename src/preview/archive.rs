use crate::preview::{format_bytes, PreviewContent};
use flate2::read::GzDecoder;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAX_LIST_ENTRIES: usize = 500;
/// Cap total scanned entries so huge directories or compressed archives do not stall previews.
const MAX_SCAN_ENTRIES: usize = 10_000;

pub fn load_directory(path: &Path) -> PreviewContent {
    let Ok(read_dir) = std::fs::read_dir(path) else {
        return PreviewContent::Unsupported {
            reason: "Failed to read folder contents.".to_string(),
            hex_preview: String::new(),
        };
    };

    let mut entries = Vec::new();
    let mut dir_count = 0usize;
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut truncated = false;

    for entry in read_dir.flatten() {
        if dir_count + file_count >= MAX_SCAN_ENTRIES {
            truncated = true;
            break;
        }
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        if is_dir {
            dir_count += 1;
        } else {
            file_count += 1;
            total_bytes += size;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        let suffix = if is_dir { "/" } else { "" };
        let size_label = if is_dir {
            "Folder".to_string()
        } else {
            format_bytes(size)
        };
        entries.push((format!("{name}{suffix}"), size_label));
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.truncate(MAX_LIST_ENTRIES);

    let plus = if truncated { "+" } else { "" };
    let summary = format!(
        "Folder Summary: {dir_count}{plus} Subfolders, {file_count}{plus} Files (Total: {})",
        format_bytes(total_bytes)
    );

    PreviewContent::DirectoryOrArchive { summary, entries }
}

pub fn load_zip_archive(path: &Path) -> PreviewContent {
    load_zip_archive_with_limit(path, MAX_SCAN_ENTRIES)
}

fn load_zip_archive_with_limit(path: &Path, max_scan: usize) -> PreviewContent {
    let Ok(file) = File::open(path) else {
        return PreviewContent::Unsupported {
            reason: "Failed to open ZIP archive.".to_string(),
            hex_preview: String::new(),
        };
    };

    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return PreviewContent::Unsupported {
            reason: "Invalid or corrupted ZIP archive.".to_string(),
            hex_preview: String::new(),
        };
    };

    let total_count = archive.len();
    let scan_count = total_count.min(max_scan);
    let truncated = total_count > max_scan;
    let mut total_uncompressed = 0u64;
    let mut entries = Vec::new();

    for i in 0..scan_count {
        if let Ok(entry) = archive.by_index(i) {
            let size = entry.size();
            total_uncompressed = total_uncompressed.saturating_add(size);
            if entries.len() < MAX_LIST_ENTRIES {
                entries.push((entry.name().to_string(), format_bytes(size)));
            }
        }
    }

    let plus = if truncated { "+" } else { "" };
    let summary = format!(
        "ZIP Archive: {total_count} items (Uncompressed Size: {}{plus})",
        format_bytes(total_uncompressed)
    );

    PreviewContent::DirectoryOrArchive { summary, entries }
}

type TarEntriesResult = (Vec<(String, String)>, usize, u64, bool);

fn read_tar_entries<R: std::io::Read>(
    archive: &mut tar::Archive<R>,
    max_scan: usize,
) -> Result<TarEntriesResult, String> {
    let mut entries = Vec::new();
    let mut total_count = 0usize;
    let mut total_size = 0u64;
    let mut truncated = false;

    let iter = archive
        .entries()
        .map_err(|_| "Invalid or corrupted TAR archive.".to_string())?;
    for entry_res in iter {
        let entry = entry_res.map_err(|_| "Invalid or corrupted TAR archive.".to_string())?;
        if total_count >= max_scan {
            truncated = true;
            break;
        }
        total_count += 1;
        let size = entry.size();
        total_size = total_size.saturating_add(size);
        if entries.len() < MAX_LIST_ENTRIES {
            if let Ok(p) = entry.path() {
                entries.push((p.display().to_string(), format_bytes(size)));
            }
        }
    }

    Ok((entries, total_count, total_size, truncated))
}

pub fn load_tar_archive(path: &Path) -> PreviewContent {
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_other_compressed = file_name.ends_with(".tar.xz")
        || file_name.ends_with(".txz")
        || file_name.ends_with(".tar.zst")
        || file_name.ends_with(".tzst")
        || file_name.ends_with(".tar.bz2")
        || file_name.ends_with(".tbz2");

    if is_other_compressed {
        return load_system_tar_archive(path);
    }

    let Ok(file) = File::open(path) else {
        return PreviewContent::Unsupported {
            reason: "Failed to open TAR archive.".to_string(),
            hex_preview: String::new(),
        };
    };

    let is_gzip = file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz");

    let parsed = if is_gzip {
        let mut archive = tar::Archive::new(GzDecoder::new(file));
        read_tar_entries(&mut archive, MAX_SCAN_ENTRIES)
    } else {
        let mut archive = tar::Archive::new(file);
        read_tar_entries(&mut archive, MAX_SCAN_ENTRIES)
    };

    let (entries, total_count, total_size, truncated) = match parsed {
        Ok(res) => res,
        Err(reason) => {
            return PreviewContent::Unsupported {
                reason,
                hex_preview: String::new(),
            };
        }
    };

    let plus = if truncated { "+" } else { "" };
    let summary = format!(
        "TAR Archive: {total_count}{plus} items (Total Size: {})",
        format_bytes(total_size)
    );

    PreviewContent::DirectoryOrArchive { summary, entries }
}

/// Parses a single `tar -tvf` line while preserving verbatim entry names
/// (including single, consecutive, leading, or trailing spaces).
/// Standard GNU tar format:
/// `drwxr-xr-x owner/group        0 2026-01-01 00:00 path/with  spaces/file.txt`
fn parse_system_tar_line(line: &str) -> Option<(String, u64)> {
    let mut rest = line.trim_start();
    let mut size = 0u64;
    for field_idx in 0..5 {
        let end = rest.find(char::is_whitespace)?;
        let token = &rest[..end];
        if field_idx == 2 {
            size = token.parse::<u64>().unwrap_or(0);
        }
        rest = &rest[end..];
        if field_idx < 4 {
            rest = rest.trim_start();
        } else {
            // Exactly one space separates the timestamp column from the verbatim filename
            rest = rest.strip_prefix(' ').unwrap_or(rest.trim_start());
        }
    }
    if rest.is_empty() {
        return None;
    }
    Some((rest.to_string(), size))
}

fn parse_system_tar_reader<R: BufRead>(mut reader: R, max_scan: usize) -> TarEntriesResult {
    let mut entries = Vec::new();
    let mut total_count = 0usize;
    let mut total_size = 0u64;
    let mut truncated = false;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        let Ok(n) = reader.read_until(b'\n', &mut buf) else {
            break;
        };
        if n == 0 {
            break;
        }
        let raw_line = String::from_utf8_lossy(&buf);
        let line = raw_line.trim_end_matches(&['\r', '\n'][..]);
        let Some((name, size)) = parse_system_tar_line(line) else {
            continue;
        };
        if total_count >= max_scan {
            truncated = true;
            break;
        }
        total_count += 1;
        total_size = total_size.saturating_add(size);
        if entries.len() < MAX_LIST_ENTRIES {
            let label = if name.ends_with('/') {
                "Folder".to_string()
            } else {
                format_bytes(size)
            };
            entries.push((name, label));
        }
    }

    (entries, total_count, total_size, truncated)
}

/// Returns a path safe to pass as an argument to `tar -f`, preventing
/// leading `-` option/stdin injection and `host:file` remote-archive parsing.
fn safe_tar_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if path.is_relative() {
        let s = path.to_string_lossy();
        if (s.starts_with('-') || s.contains(':')) && !s.starts_with("./") {
            return Path::new(".").join(path);
        }
    }
    path.to_path_buf()
}

fn load_system_tar_archive(path: &Path) -> PreviewContent {
    let safe_path = safe_tar_path(path);
    let Ok(mut child) = Command::new("tar")
        .args(["--force-local", "-tvf"])
        .arg(&safe_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return PreviewContent::Unsupported {
            reason: "Failed to run 'tar' to inspect compressed archive.".to_string(),
            hex_preview: String::new(),
        };
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return PreviewContent::Unsupported {
            reason: "Failed to capture 'tar' output.".to_string(),
            hex_preview: String::new(),
        };
    };

    let (entries, total_count, total_size, truncated) =
        parse_system_tar_reader(BufReader::new(stdout), MAX_SCAN_ENTRIES);

    if truncated {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        match child.wait() {
            Ok(status) if status.success() => {}
            _ => {
                return PreviewContent::Unsupported {
                    reason: "Invalid or unsupported compressed TAR archive.".to_string(),
                    hex_preview: String::new(),
                };
            }
        }
    }

    let plus = if truncated { "+" } else { "" };
    let summary = format!(
        "Compressed TAR Archive: {total_count}{plus} items (Total Size: {})",
        format_bytes(total_size)
    );
    PreviewContent::DirectoryOrArchive { summary, entries }
}

/// Inspects a Fedora / Red Hat `.rpm` package via `rpm -qip` and `rpm -qlvp`.
pub fn load_rpm_package(path: &Path) -> PreviewContent {
    let Ok(info_out) = Command::new("rpm").args(["-qip", "--"]).arg(path).output() else {
        return PreviewContent::Unsupported {
            reason: "'rpm' utility not found to inspect RPM package.".to_string(),
            hex_preview: String::new(),
        };
    };
    if !info_out.status.success() {
        return PreviewContent::Unsupported {
            reason: "Invalid or corrupted RPM package.".to_string(),
            hex_preview: String::new(),
        };
    }

    let mut entries = Vec::new();
    let info_text = String::from_utf8_lossy(&info_out.stdout);
    let mut pkg_title = String::from("RPM Package");

    for line in info_text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            let is_meta_key = matches!(
                key,
                "Name" | "Version" | "Release" | "Architecture" | "Summary" | "License" | "Size"
            );
            if is_meta_key && !val.is_empty() {
                if key == "Name" {
                    pkg_title = format!("RPM Package: {val}");
                }
                entries.push((format!("[Meta] {key}"), val.to_string()));
            }
        }
    }

    let mut file_count = 0usize;
    if let Ok(list_out) = Command::new("rpm")
        .args(["-q", "--qf", "[%{FILENAMES}\t%{FILESIZES}\n]", "-p", "--"])
        .arg(path)
        .output()
    {
        if list_out.status.success() {
            for line in String::from_utf8_lossy(&list_out.stdout).lines() {
                if line.trim().is_empty() || line.contains("(contains no files)") {
                    continue;
                }
                file_count += 1;
                if entries.len() < MAX_LIST_ENTRIES {
                    if let Some((fname, fsize)) = line.split_once('\t') {
                        let sz = fsize.trim().parse::<u64>().unwrap_or(0);
                        entries.push((fname.to_string(), format_bytes(sz)));
                    } else {
                        entries.push((line.to_string(), String::new()));
                    }
                }
            }
        }
    }

    let summary = format!("{pkg_title} ({file_count} packaged files)");
    PreviewContent::DirectoryOrArchive { summary, entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::{Cursor, Write};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("kql_arch_{}_{nanos}_{name}", std::process::id()))
    }

    #[test]
    fn test_parse_system_tar_line_preserves_spaces() {
        let line1 = "-rw-r--r-- arda/arda        42 2026-01-01 12:34 folder with  spaces/my  file.txt";
        assert_eq!(
            parse_system_tar_line(line1),
            Some(("folder with  spaces/my  file.txt".to_string(), 42))
        );

        let line2 = "-rw-r--r-- 0/0               7 2026-01-01 00:00  leading and trailing ";
        assert_eq!(
            parse_system_tar_line(line2),
            Some((" leading and trailing ".to_string(), 7))
        );

        let dir_line = "drwxr-xr-x root/root         0 2026-01-01 00:00 my folder/";
        assert_eq!(
            parse_system_tar_line(dir_line),
            Some(("my folder/".to_string(), 0))
        );

        assert_eq!(parse_system_tar_line("short line"), None);
        assert_eq!(parse_system_tar_line(""), None);
    }

    #[test]
    fn test_parse_system_tar_reader_enforces_scan_cap_and_labels_dirs() {
        let sample = concat!(
            "drwxr-xr-x 0/0         0 2026-01-01 00:00 dir with space/\n",
            "-rw-r--r-- 0/0      1024 2026-01-01 00:00 dir with space/a  b.txt\n",
            "-rw-r--r-- 0/0       512 2026-01-01 00:00 file3.txt\n",
            "-rw-r--r-- 0/0       256 2026-01-01 00:00 file4.txt\n",
        );

        let (entries, count, size, truncated) =
            parse_system_tar_reader(Cursor::new(sample.as_bytes()), 2);
        assert!(truncated);
        assert_eq!(count, 2);
        assert_eq!(size, 1024);
        assert_eq!(
            entries,
            vec![
                ("dir with space/".to_string(), "Folder".to_string()),
                ("dir with space/a  b.txt".to_string(), "1.0 KB".to_string()),
            ]
        );
    }

    #[test]
    fn test_load_zip_archive_and_scan_cap() {
        let zip_path = unique_temp_path("sample.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            for i in 0..5 {
                writer
                    .start_file(format!("folder/file {i}.txt"), options)
                    .unwrap();
                writer.write_all(b"0123456789").unwrap();
            }
            writer.finish().unwrap();
        }

        match load_zip_archive(&zip_path) {
            PreviewContent::DirectoryOrArchive { summary, entries } => {
                assert!(summary.contains("5 items"));
                assert!(summary.contains("50 B"));
                assert!(!summary.contains('+'));
                assert_eq!(entries.len(), 5);
                assert_eq!(entries[0].0, "folder/file 0.txt");
            }
            _ => panic!("expected DirectoryOrArchive for valid zip"),
        }

        // Verify scan cap stops early and marks uncompressed size with '+'
        match load_zip_archive_with_limit(&zip_path, 2) {
            PreviewContent::DirectoryOrArchive { summary, entries } => {
                assert!(summary.contains("5 items"));
                assert!(summary.contains("20 B+"));
                assert_eq!(entries.len(), 2);
            }
            _ => panic!("expected DirectoryOrArchive for capped zip"),
        }

        let _ = std::fs::remove_file(&zip_path);
    }

    #[test]
    fn test_load_tar_gz_archive_and_scan_cap() {
        let tar_path = unique_temp_path("sample.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let enc = GzEncoder::new(file, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            for (name, body) in [
                ("alpha/hello world.txt", b"hello".as_slice()),
                ("alpha/second.txt", b"1234567890".as_slice()),
                ("alpha/third.txt", b"xyz".as_slice()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_cksum();
                builder.append_data(&mut header, name, body).unwrap();
            }
            builder.finish().unwrap();
        }

        match load_tar_archive(&tar_path) {
            PreviewContent::DirectoryOrArchive { summary, entries } => {
                assert!(summary.contains("3 items"));
                assert!(summary.contains("18 B"));
                assert_eq!(entries.len(), 3);
                assert_eq!(entries[0].0, "alpha/hello world.txt");
            }
            _ => panic!("expected DirectoryOrArchive for valid tar.gz"),
        }

        // Verify read_tar_entries respects scan cap
        let file = File::open(&tar_path).unwrap();
        let mut archive = tar::Archive::new(GzDecoder::new(file));
        let (entries, count, size, truncated) = read_tar_entries(&mut archive, 2).unwrap();
        assert!(truncated);
        assert_eq!(count, 2);
        assert_eq!(size, 15);
        assert_eq!(entries.len(), 2);

        let _ = std::fs::remove_file(&tar_path);
    }

    #[test]
    fn test_corrupted_archives_return_unsupported() {
        let bad_zip = unique_temp_path("corrupt.zip");
        std::fs::write(&bad_zip, b"not a zip archive").unwrap();
        assert!(matches!(
            load_zip_archive(&bad_zip),
            PreviewContent::Unsupported { .. }
        ));
        let _ = std::fs::remove_file(&bad_zip);
    }

    #[test]
    fn test_safe_tar_path_guards_dash_and_colon() {
        assert_eq!(
            safe_tar_path(Path::new("-evil.tar.xz")),
            PathBuf::from("./-evil.tar.xz")
        );
        assert_eq!(safe_tar_path(Path::new("-")), PathBuf::from("./-"));
        assert_eq!(
            safe_tar_path(Path::new("user@host:archive.tar.xz")),
            PathBuf::from("./user@host:archive.tar.xz")
        );
        assert_eq!(
            safe_tar_path(Path::new("./-already-safe.tar.xz")),
            PathBuf::from("./-already-safe.tar.xz")
        );
        assert_eq!(
            safe_tar_path(Path::new("./host:already-safe.tar.xz")),
            PathBuf::from("./host:already-safe.tar.xz")
        );
        assert_eq!(
            safe_tar_path(Path::new("normal_archive.tar.xz")),
            PathBuf::from("normal_archive.tar.xz")
        );
    }

    #[test]
    fn test_load_system_tar_archive_handles_colon_and_dash_filename() {
        let tar_path = unique_temp_path("-host:special.tar.gz");
        {
            let file = File::create(&tar_path).unwrap();
            let enc = GzEncoder::new(file, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let body = b"safe content";
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "dir/inside.txt", body.as_slice())
                .unwrap();
            builder.finish().unwrap();
        }

        match load_system_tar_archive(&tar_path) {
            PreviewContent::DirectoryOrArchive { summary, entries } => {
                assert!(summary.contains("1 items"), "unexpected summary: {summary}");
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].0, "dir/inside.txt");
            }
            PreviewContent::Unsupported { reason, .. } => {
                panic!("expected DirectoryOrArchive, got Unsupported: {reason}");
            }
            _ => panic!("expected DirectoryOrArchive"),
        }

        let _ = std::fs::remove_file(&tar_path);
    }
}
