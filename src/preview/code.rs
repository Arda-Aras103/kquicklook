use crate::preview::PreviewContent;
use eframe::egui::Color32;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// Cap text preview at 128 KB to keep RAM usage low
const MAX_TEXT_BYTES: usize = 128 * 1024;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static THEME_SET: OnceLock<ThemeSet> = OnceLock::new();

pub fn load_code_or_text(path: &Path, ext: &str) -> PreviewContent {
    let Ok(file) = File::open(path) else {
        return PreviewContent::Unsupported {
            reason: "Failed to open file.".to_string(),
            hex_preview: String::new(),
        };
    };

    let total_len = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    let truncated = total_len > MAX_TEXT_BYTES;

    let mut buf = Vec::with_capacity(total_len.min(MAX_TEXT_BYTES));
    if file.take(MAX_TEXT_BYTES as u64).read_to_end(&mut buf).is_err() {
        return PreviewContent::Unsupported {
            reason: "Error reading file.".to_string(),
            hex_preview: String::new(),
        };
    }

    let mut raw_text = String::from_utf8_lossy(&buf).into_owned();

    // Pretty-print minified JSON files for readability
    if ext == "json" && !truncated {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_text) {
            if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                raw_text = pretty;
            }
        }
    }

    let is_markdown = matches!(ext, "md" | "markdown");

    let ss = SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines);
    let ts = THEME_SET.get_or_init(ThemeSet::load_defaults);

    let (fallback_ext, custom_label) = dev_syntax_fallback(path, ext);
    let syntax = ss
        .find_syntax_for_file(path)
        .ok()
        .flatten()
        .or_else(|| ss.find_syntax_by_extension(ext))
        .or_else(|| fallback_ext.and_then(|e| ss.find_syntax_by_extension(e)))
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let syntax_name = custom_label
        .map(str::to_string)
        .unwrap_or_else(|| syntax.name.clone());

    let theme = ts
        .themes
        .get("base16-ocean.dark")
        .or_else(|| ts.themes.values().next())
        .expect("Default theme must be available");

    let mut h = HighlightLines::new(syntax, theme);
    let mut highlighted_sections = Vec::new();

    for (line_num, line) in LinesWithEndings::from(&raw_text).enumerate() {
        // Line number column
        highlighted_sections.push((
            Color32::from_rgb(130, 139, 184),
            Color32::TRANSPARENT,
            format!("{:>4} │ ", line_num + 1),
        ));

        match h.highlight_line(line, ss) {
            Ok(ranges) => {
                for (style, piece) in ranges {
                    let fg = Color32::from_rgb(
                        style.foreground.r,
                        style.foreground.g,
                        style.foreground.b,
                    );
                    highlighted_sections.push((fg, Color32::TRANSPARENT, piece.to_string()));
                }
            }
            Err(_) => {
                highlighted_sections.push((
                    Color32::from_rgb(192, 202, 245),
                    Color32::TRANSPARENT,
                    line.to_string(),
                ));
            }
        }
    }

    PreviewContent::Code {
        highlighted_sections,
        raw_text,
        syntax_name,
        truncated,
        is_markdown,
    }
}

fn dev_syntax_fallback(path: &Path, ext: &str) -> (Option<&'static str>, Option<&'static str>) {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if fname == "justfile" || fname == ".justfile" {
        return (Some("mk"), Some("Justfile"));
    }
    if fname == ".env" || fname.starts_with(".env.") || fname == ".envrc" {
        return (Some("sh"), Some("Env / Shell"));
    }
    match ext {
        "tf" | "tfvars" | "hcl" => (Some("groovy"), Some("Terraform / HCL")),
        "dbml" => (Some("js"), Some("DBML Schema")),
        "just" => (Some("mk"), Some("Justfile")),
        _ => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_file(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("kql_code_{}_{nanos}_{name}", std::process::id()))
    }

    #[test]
    fn test_dev_syntax_fallback() {
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/Justfile"), ""),
            (Some("mk"), Some("Justfile"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/.justfile"), ""),
            (Some("mk"), Some("Justfile"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/tasks.just"), "just"),
            (Some("mk"), Some("Justfile"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/.env"), ""),
            (Some("sh"), Some("Env / Shell"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/.env.production"), "production"),
            (Some("sh"), Some("Env / Shell"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/repo/.envrc"), ""),
            (Some("sh"), Some("Env / Shell"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/infra/main.tf"), "tf"),
            (Some("groovy"), Some("Terraform / HCL"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/infra/prod.tfvars"), "tfvars"),
            (Some("groovy"), Some("Terraform / HCL"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/infra/app.hcl"), "hcl"),
            (Some("groovy"), Some("Terraform / HCL"))
        );
        assert_eq!(
            dev_syntax_fallback(Path::new("/db/schema.dbml"), "dbml"),
            (Some("js"), Some("DBML Schema"))
        );
        assert_eq!(dev_syntax_fallback(Path::new("/src/main.rs"), "rs"), (None, None));
    }

    #[test]
    fn test_json_pretty_print() {
        let path = unique_temp_file("minified.json");
        std::fs::write(&path, r#"{"b":2,"a":[1,true]}"#).unwrap();

        match load_code_or_text(&path, "json") {
            PreviewContent::Code {
                raw_text,
                truncated,
                is_markdown,
                highlighted_sections,
                ..
            } => {
                assert!(!truncated);
                assert!(!is_markdown);
                assert!(!highlighted_sections.is_empty());
                assert!(raw_text.contains('\n'), "JSON should be pretty-printed");
                assert!(raw_text.contains("  \"b\": 2"));
            }
            _ => panic!("expected Code preview for JSON"),
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_text_truncation_cap() {
        let path = unique_temp_file("large.txt");
        let oversized = "a".repeat(MAX_TEXT_BYTES + 2048);
        std::fs::write(&path, &oversized).unwrap();

        match load_code_or_text(&path, "txt") {
            PreviewContent::Code {
                raw_text,
                truncated,
                ..
            } => {
                assert!(truncated);
                assert_eq!(raw_text.len(), MAX_TEXT_BYTES);
            }
            _ => panic!("expected Code preview for oversized text"),
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_markdown_flag_detected() {
        let path = unique_temp_file("notes.md");
        std::fs::write(&path, "# Hello\n\nBody text").unwrap();

        match load_code_or_text(&path, "md") {
            PreviewContent::Code {
                is_markdown,
                raw_text,
                ..
            } => {
                assert!(is_markdown);
                assert!(raw_text.contains("# Hello"));
            }
            _ => panic!("expected Code preview for markdown"),
        }

        let _ = std::fs::remove_file(&path);
    }
}
