use crate::preview::PreviewContent;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_TABLE_BYTES: usize = 256 * 1024;
const MAX_TABLE_ROWS: usize = 250;
const MAX_TABLE_COLS: usize = 40;

pub fn load_delimited_table(path: &Path, is_tsv: bool) -> PreviewContent {
    let Ok(file) = File::open(path) else {
        return PreviewContent::Unsupported {
            reason: "Failed to open table file.".to_string(),
            hex_preview: String::new(),
        };
    };

    let total_len = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    let bytes_truncated = total_len > MAX_TABLE_BYTES;

    let mut buf = Vec::with_capacity(total_len.min(MAX_TABLE_BYTES));
    if file.take(MAX_TABLE_BYTES as u64).read_to_end(&mut buf).is_err() {
        return PreviewContent::Unsupported {
            reason: "Error reading table file.".to_string(),
            hex_preview: String::new(),
        };
    }

    let text = String::from_utf8_lossy(&buf);
    let delimiter = if is_tsv {
        '\t'
    } else {
        detect_csv_delimiter(&text)
    };

    let (mut rows, rows_truncated) = parse_delimited(&text, delimiter, MAX_TABLE_ROWS + 1);
    let truncated = bytes_truncated || rows_truncated;

    if rows.is_empty() {
        return PreviewContent::Table {
            summary: format!("{} · Empty file", if is_tsv { "TSV Table" } else { "CSV Table" }),
            headers: Vec::new(),
            rows: Vec::new(),
            truncated: false,
        };
    }

    let mut headers = rows.remove(0);
    let col_count = headers
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0))
        .min(MAX_TABLE_COLS);

    headers.truncate(col_count);
    while headers.len() < col_count {
        headers.push(format!("Col {}", headers.len() + 1));
    }

    for row in &mut rows {
        row.truncate(col_count);
        while row.len() < col_count {
            row.push(String::new());
        }
    }

    let kind = if is_tsv { "TSV" } else { "CSV" };
    let delim_label = match delimiter {
        '\t' => "tab",
        ';' => "semicolon",
        _ => "comma",
    };
    let summary = if truncated {
        format!(
            "{kind} Table ({delim_label}) · Showing first {} rows × {} cols (truncated)",
            rows.len(),
            col_count
        )
    } else {
        format!(
            "{kind} Table ({delim_label}) · {} rows × {} cols",
            rows.len(),
            col_count
        )
    };

    PreviewContent::Table {
        summary,
        headers,
        rows,
        truncated,
    }
}

fn detect_csv_delimiter(text: &str) -> char {
    let first_line = text.lines().next().unwrap_or("");
    let commas = first_line.matches(',').count();
    let semis = first_line.matches(';').count();
    if semis > commas {
        ';'
    } else {
        ','
    }
}

fn parse_delimited(text: &str, delimiter: char, max_rows: usize) -> (Vec<Vec<String>>, bool) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut truncated = false;

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            in_quotes = true;
        } else if c == delimiter {
            row.push(std::mem::take(&mut field));
        } else if c == '\r' || c == '\n' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if !(row.len() == 1 && row[0].is_empty()) {
                rows.push(std::mem::take(&mut row));
                if rows.len() >= max_rows {
                    truncated = chars.peek().is_some();
                    break;
                }
            } else {
                row.clear();
            }
        } else {
            field.push(c);
        }
    }

    if !truncated && (!field.is_empty() || !row.is_empty()) {
        row.push(field);
        if !(row.len() == 1 && row[0].is_empty()) {
            rows.push(row);
        }
    }

    (rows, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_quoted_csv() {
        let input = "id,name,note\n1,\"Alice, Jr.\",\"says \"\"hi\"\"\"\n2,Bob,plain\n";
        let (rows, trunc) = parse_delimited(input, ',', 10);
        assert!(!trunc);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], vec!["1", "Alice, Jr.", "says \"hi\""]);
        assert_eq!(rows[2], vec!["2", "Bob", "plain"]);
    }

    #[test]
    fn test_detect_semicolon_csv() {
        assert_eq!(detect_csv_delimiter("a;b;c\n1;2;3\n"), ';');
        assert_eq!(detect_csv_delimiter("a,b,c\n1,2,3\n"), ',');
    }
}
