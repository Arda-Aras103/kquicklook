use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Scans sibling entries in the parent directory of `path`, ordered like Dolphin:
/// directories first, then natural sort (`file2` < `file10`, case-insensitive).
/// Hidden entries (starting with `.`) are skipped unless `path` itself is hidden.
pub fn scan_siblings(path: &Path) -> (Vec<PathBuf>, usize) {
    let Some(parent) = path.parent() else {
        return (vec![path.to_path_buf()], 0);
    };

    let mut list: Vec<(PathBuf, bool)> = std::fs::read_dir(parent)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let hidden = e.file_name().to_string_lossy().starts_with('.');
            // Skip hidden files unless the opened file itself is hidden
            if hidden && p != path {
                return None;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            Some((p, is_dir))
        })
        .collect();

    // Same order as Dolphin: directories first, then natural sort (file2 < file10)
    list.sort_by(|(a, a_dir), (b, b_dir)| {
        b_dir.cmp(a_dir).then_with(|| {
            natural_cmp(
                &a.file_name().unwrap_or_default().to_string_lossy(),
                &b.file_name().unwrap_or_default().to_string_lossy(),
            )
        })
    });

    let mut list: Vec<PathBuf> = list.into_iter().map(|(p, _)| p).collect();
    if list.is_empty() {
        list.push(path.to_path_buf());
    }
    let idx = list.iter().position(|p| p == path).unwrap_or(0);
    (list, idx)
}

/// Computes the next wrapped index when stepping through a sibling list.
/// Returns `None` if navigation is not possible (0 or 1 items).
pub fn step_index(current: usize, len: usize, delta: isize) -> Option<usize> {
    if len <= 1 {
        return None;
    }
    Some((current as isize + delta).rem_euclid(len as isize) as usize)
}

/// Human-friendly natural sort: `"file2" < "file10"`, case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn test_natural_cmp() {
        let mut v = vec!["file10.txt", "File2.txt", "file1.txt", "b.txt", "A.txt"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["A.txt", "b.txt", "file1.txt", "File2.txt", "file10.txt"]);
    }

    #[test]
    fn test_natural_cmp_leading_zeros_and_prefix() {
        assert_eq!(natural_cmp("img002.png", "img10.png"), Ordering::Less);
        assert_eq!(natural_cmp("note", "note1"), Ordering::Less);
        assert_eq!(natural_cmp("file01", "file1"), Ordering::Less);
    }

    #[test]
    fn test_step_index_wrapping() {
        assert_eq!(step_index(0, 0, 1), None);
        assert_eq!(step_index(0, 1, 1), None);
        assert_eq!(step_index(0, 3, -1), Some(2));
        assert_eq!(step_index(2, 3, 1), Some(0));
        assert_eq!(step_index(1, 3, 1), Some(2));
    }

    #[test]
    fn test_scan_siblings_orders_dirs_first_and_skips_hidden() {
        let dir = unique_temp_dir("kql_nav");
        let sub_b = dir.join("zeta_dir");
        let sub_a = dir.join("alpha_dir");
        fs::create_dir(&sub_b).unwrap();
        fs::create_dir(&sub_a).unwrap();

        let f10 = dir.join("item10.txt");
        let f2 = dir.join("item2.txt");
        let hidden = dir.join(".secret");
        fs::write(&f10, "10").unwrap();
        fs::write(&f2, "2").unwrap();
        fs::write(&hidden, "shh").unwrap();

        // Opening a regular file skips hidden entries and sorts dirs first + natural sort
        let (siblings, idx) = scan_siblings(&f10);
        let names: Vec<String> = siblings
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["alpha_dir", "zeta_dir", "item2.txt", "item10.txt"]);
        assert_eq!(idx, 3);

        // Opening the hidden file itself includes it in the sibling list
        let (siblings_hidden, hidden_idx) = scan_siblings(&hidden);
        assert_eq!(siblings_hidden[hidden_idx], hidden);
        assert!(siblings_hidden.contains(&f2));

        let _ = fs::remove_dir_all(&dir);
    }
}
