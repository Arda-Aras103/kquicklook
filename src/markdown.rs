use eframe::egui::{self, Color32, RichText, Stroke};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlock {
    CodeBlock(String),
    Table(Vec<Vec<String>>),
    BlankLine,
    HorizontalRule,
    Heading {
        level: usize,
        text: String,
    },
    BlockQuote(String),
    BulletItem {
        indent: usize,
        marker: &'static str,
        text: String,
    },
    NumberedItem {
        indent: usize,
        number: String,
        text: String,
    },
    Paragraph(String),
}

/// Parses Markdown source into renderable block elements (fenced code blocks,
/// tables, headings, blockquotes, bullet/task/numbered lists, rules, paragraphs).
pub(crate) fn parse_markdown_blocks(markdown: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut in_code_block = false;
    let mut code_block_buf = String::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();

    let flush_table = |blocks: &mut Vec<MarkdownBlock>, rows: &mut Vec<Vec<String>>| {
        if !rows.is_empty() {
            blocks.push(MarkdownBlock::Table(std::mem::take(rows)));
        }
    };

    for line in markdown.lines() {
        let trimmed_start = line.trim_start();

        if trimmed_start.starts_with("```") {
            flush_table(&mut blocks, &mut table_rows);
            if in_code_block {
                let text = std::mem::take(&mut code_block_buf);
                blocks.push(MarkdownBlock::CodeBlock(
                    text.trim_end_matches('\n').to_string(),
                ));
                in_code_block = false;
            } else {
                in_code_block = true;
            }
            continue;
        }

        if in_code_block {
            code_block_buf.push_str(line);
            code_block_buf.push('\n');
            continue;
        }

        // Markdown table rows (`| col1 | col2 |`)
        let trimmed = line.trim();
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() > 2 {
            let cells: Vec<String> = trimmed[1..trimmed.len() - 1]
                .split('|')
                .map(|c| c.trim().to_string())
                .collect();
            let is_sep = cells.iter().all(|c| {
                !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
            });
            if !is_sep {
                table_rows.push(cells);
            }
            continue;
        } else {
            flush_table(&mut blocks, &mut table_rows);
        }

        if trimmed.is_empty() {
            blocks.push(MarkdownBlock::BlankLine);
            continue;
        }

        // Horizontal rules (`---`, `***`, `___`)
        if matches!(trimmed, "---" | "***" | "___")
            || (trimmed.len() >= 3
                && (trimmed.chars().all(|c| c == '-') || trimmed.chars().all(|c| c == '*')))
        {
            blocks.push(MarkdownBlock::HorizontalRule);
            continue;
        }

        // Headings (`# ` .. `###### `)
        if let Some((level, heading_text)) = parse_heading(trimmed_start) {
            blocks.push(MarkdownBlock::Heading {
                level,
                text: heading_text.to_string(),
            });
            continue;
        }

        // Blockquote (`> `)
        if let Some(quote) = trimmed_start
            .strip_prefix("> ")
            .or_else(|| (trimmed_start == ">").then_some(""))
        {
            blocks.push(MarkdownBlock::BlockQuote(quote.to_string()));
            continue;
        }

        // Bullet or task list (`- `, `* `, `+ `)
        let indent = line.len() - trimmed_start.len();
        if let Some((marker, item_text)) = parse_bullet_list(trimmed_start) {
            blocks.push(MarkdownBlock::BulletItem {
                indent,
                marker,
                text: item_text.to_string(),
            });
            continue;
        }

        // Numbered list (`1. `, `2. `, ...)
        if let Some((num_prefix, rest)) = parse_numbered_list(trimmed_start) {
            blocks.push(MarkdownBlock::NumberedItem {
                indent,
                number: num_prefix.to_string(),
                text: rest.to_string(),
            });
            continue;
        }

        blocks.push(MarkdownBlock::Paragraph(line.to_string()));
    }

    flush_table(&mut blocks, &mut table_rows);
    if in_code_block && !code_block_buf.is_empty() {
        blocks.push(MarkdownBlock::CodeBlock(
            code_block_buf.trim_end_matches('\n').to_string(),
        ));
    }

    blocks
}

pub fn render_simple_markdown(ui: &mut egui::Ui, markdown: &str) {
    let blocks = parse_markdown_blocks(markdown);
    let mut table_id = 0usize;

    for block in blocks {
        match block {
            MarkdownBlock::CodeBlock(text) => {
                egui::Frame::none()
                    .fill(Color32::from_rgb(22, 22, 30))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(47, 53, 73)))
                    .rounding(5.0)
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&text)
                                    .monospace()
                                    .size(13.0)
                                    .color(Color32::from_rgb(192, 202, 245)),
                            )
                            .selectable(true),
                        );
                    });
                ui.add_space(4.0);
            }
            MarkdownBlock::Table(rows) => {
                table_id += 1;
                egui::Frame::none()
                    .fill(Color32::from_rgb(22, 22, 30))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(47, 53, 73)))
                    .rounding(4.0)
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        egui::Grid::new(format!("md_table_{table_id}"))
                            .striped(true)
                            .spacing([18.0, 6.0])
                            .show(ui, |ui| {
                                for (r_idx, row) in rows.iter().enumerate() {
                                    for cell in row {
                                        let color = if r_idx == 0 {
                                            Color32::from_rgb(125, 207, 255)
                                        } else {
                                            Color32::from_rgb(192, 202, 245)
                                        };
                                        let job = markdown_inline_job(
                                            cell.trim(),
                                            13.5,
                                            color,
                                            r_idx == 0,
                                            false,
                                        );
                                        ui.add(egui::Label::new(job).selectable(true));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(4.0);
            }
            MarkdownBlock::BlankLine => {
                ui.add_space(5.0);
            }
            MarkdownBlock::HorizontalRule => {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            MarkdownBlock::Heading { level, text } => {
                let (size, color, top_space, sep) = match level {
                    1 => (22.0, Color32::from_rgb(122, 162, 247), 8.0, true),
                    2 => (18.5, Color32::from_rgb(125, 207, 255), 6.0, false),
                    3 => (16.0, Color32::from_rgb(192, 202, 245), 4.0, false),
                    _ => (14.5, Color32::from_rgb(169, 177, 214), 3.0, false),
                };
                ui.add_space(top_space);
                let job = markdown_inline_job(&text, size, color, true, false);
                ui.add(egui::Label::new(job).selectable(true));
                if sep {
                    ui.separator();
                }
            }
            MarkdownBlock::BlockQuote(quote) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("▎ ")
                            .size(14.5)
                            .color(Color32::from_rgb(122, 162, 247)),
                    );
                    let job = markdown_inline_job(
                        &quote,
                        14.0,
                        Color32::from_rgb(169, 177, 214),
                        false,
                        true,
                    );
                    ui.add(egui::Label::new(job).selectable(true));
                });
            }
            MarkdownBlock::BulletItem {
                indent,
                marker,
                text,
            } => {
                let pad = " ".repeat(indent.min(12) + 2);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{pad}{marker}"))
                            .size(14.0)
                            .color(Color32::from_rgb(122, 162, 247)),
                    );
                    let job = markdown_inline_job(
                        &text,
                        14.0,
                        Color32::from_rgb(192, 202, 245),
                        false,
                        false,
                    );
                    ui.add(egui::Label::new(job).selectable(true));
                });
            }
            MarkdownBlock::NumberedItem {
                indent,
                number,
                text,
            } => {
                let pad = " ".repeat(indent.min(12) + 2);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{pad}{number}. "))
                            .strong()
                            .size(14.0)
                            .color(Color32::from_rgb(122, 162, 247)),
                    );
                    let job = markdown_inline_job(
                        &text,
                        14.0,
                        Color32::from_rgb(192, 202, 245),
                        false,
                        false,
                    );
                    ui.add(egui::Label::new(job).selectable(true));
                });
            }
            MarkdownBlock::Paragraph(line) => {
                let job = markdown_inline_job(
                    &line,
                    14.0,
                    Color32::from_rgb(192, 202, 245),
                    false,
                    false,
                );
                ui.add(egui::Label::new(job).selectable(true));
            }
        }
    }
}

pub(crate) fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &line[hashes..];
        if let Some(stripped) = rest.strip_prefix(' ') {
            return Some((hashes, stripped.trim()));
        }
    }
    None
}

pub(crate) fn parse_bullet_list(trimmed_start: &str) -> Option<(&'static str, &str)> {
    let bullet = trimmed_start
        .strip_prefix("- ")
        .or_else(|| trimmed_start.strip_prefix("* "))
        .or_else(|| trimmed_start.strip_prefix("+ "))?;
    if let Some(rest) = bullet.strip_prefix("[ ] ") {
        Some(("☐ ", rest))
    } else if let Some(rest) = bullet
        .strip_prefix("[x] ")
        .or_else(|| bullet.strip_prefix("[X] "))
    {
        Some(("☑ ", rest))
    } else {
        Some(("• ", bullet))
    }
}

pub(crate) fn parse_numbered_list(line: &str) -> Option<(&str, &str)> {
    let digits = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let after_digits = &line[digits..];
        if let Some(rest) = after_digits.strip_prefix(". ") {
            return Some((&line[..digits], rest));
        }
    }
    None
}

/// Parses inline Markdown (`**bold**`, `__bold__`, `*italic*`, `_italic_`, `` `code` ``,
/// `~~strikethrough~~`, and `[label](url)`) into a styled `egui::text::LayoutJob`.
pub(crate) fn markdown_inline_job(
    text: &str,
    size: f32,
    base_color: Color32,
    force_bold: bool,
    force_italic: bool,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let bold_family = egui::FontFamily::Name("bold".into());

    let append_styled = |job: &mut egui::text::LayoutJob,
                         s: &str,
                         bold: bool,
                         italic: bool,
                         code: bool,
                         strike: bool,
                         link: bool| {
        if s.is_empty() {
            return;
        }
        let is_bold = bold || force_bold;
        let is_italic = italic || force_italic;
        let font_id = if code {
            egui::FontId::monospace((size - 0.5).max(11.0))
        } else if is_bold {
            egui::FontId::new(size, bold_family.clone())
        } else {
            egui::FontId::proportional(size)
        };

        let color = if code {
            Color32::from_rgb(224, 175, 104)
        } else if link {
            Color32::from_rgb(122, 162, 247)
        } else if is_bold && !force_bold {
            Color32::from_rgb(192, 202, 245)
        } else {
            base_color
        };

        let background = if code {
            Color32::from_rgb(36, 40, 59)
        } else {
            Color32::TRANSPARENT
        };

        let underline = if link {
            Stroke::new(1.0_f32, Color32::from_rgb(122, 162, 247))
        } else {
            Stroke::NONE
        };

        let strikethrough = if strike {
            Stroke::new(1.0_f32, color)
        } else {
            Stroke::NONE
        };

        job.append(
            s,
            0.0,
            egui::TextFormat {
                font_id,
                color,
                background,
                italics: is_italic,
                underline,
                strikethrough,
                ..Default::default()
            },
        );
    };

    let mut rest = text;
    let mut plain = String::new();

    while !rest.is_empty() {
        // Inline code: `...`
        if let Some(after_tick) = rest.strip_prefix('`') {
            if let Some(end) = after_tick.find('`') {
                append_styled(&mut job, &plain, false, false, false, false, false);
                plain.clear();
                append_styled(&mut job, &after_tick[..end], false, false, true, false, false);
                rest = &after_tick[end + 1..];
                continue;
            }
        }

        // Bold + Italic: ***...***
        if let Some(after) = rest.strip_prefix("***") {
            if let Some(end) = after.find("***") {
                if end > 0 {
                    append_styled(&mut job, &plain, false, false, false, false, false);
                    plain.clear();
                    append_styled(&mut job, &after[..end], true, true, false, false, false);
                    rest = &after[end + 3..];
                    continue;
                }
            }
        }

        // Bold: **...** or __...__
        if let Some((delim, after)) = rest
            .strip_prefix("**")
            .map(|a| ("**", a))
            .or_else(|| rest.strip_prefix("__").map(|a| ("__", a)))
        {
            if let Some(end) = after.find(delim) {
                if end > 0 {
                    append_styled(&mut job, &plain, false, false, false, false, false);
                    plain.clear();
                    append_styled(&mut job, &after[..end], true, false, false, false, false);
                    rest = &after[end + 2..];
                    continue;
                }
            }
        }

        // Strikethrough: ~~...~~
        if let Some(after) = rest.strip_prefix("~~") {
            if let Some(end) = after.find("~~") {
                if end > 0 {
                    append_styled(&mut job, &plain, false, false, false, false, false);
                    plain.clear();
                    append_styled(&mut job, &after[..end], false, false, false, true, false);
                    rest = &after[end + 2..];
                    continue;
                }
            }
        }

        // Markdown link: [label](url)
        if let Some(after_bracket) = rest.strip_prefix('[') {
            if let Some(close_bracket) = after_bracket.find("](") {
                let after_paren = &after_bracket[close_bracket + 2..];
                if let Some(close_paren) = after_paren.find(')') {
                    let label = &after_bracket[..close_bracket];
                    append_styled(&mut job, &plain, false, false, false, false, false);
                    plain.clear();
                    append_styled(&mut job, label, false, false, false, false, true);
                    rest = &after_paren[close_paren + 1..];
                    continue;
                }
            }
        }

        // Italic: *...* or _..._
        if let Some((delim, after)) = rest
            .strip_prefix('*')
            .map(|a| ('*', a))
            .or_else(|| rest.strip_prefix('_').map(|a| ('_', a)))
        {
            if let Some(end) = after.find(delim) {
                if end > 0 && !after[..end].starts_with(' ') && !after[..end].ends_with(' ') {
                    append_styled(&mut job, &plain, false, false, false, false, false);
                    plain.clear();
                    append_styled(&mut job, &after[..end], false, true, false, false, false);
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }

        let ch = rest.chars().next().unwrap();
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    append_styled(&mut job, &plain, false, false, false, false, false);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_headings() {
        assert_eq!(parse_heading("# Title"), Some((1, "Title")));
        assert_eq!(parse_heading("###   Sub Heading  "), Some((3, "Sub Heading")));
        assert_eq!(parse_heading("###### H6"), Some((6, "H6")));
        assert_eq!(parse_heading("#NoSpace"), None);
        assert_eq!(parse_heading("####### TooDeep"), None);
    }

    #[test]
    fn test_parse_lists_bullet_task_and_numbered() {
        let md = "- bullet\n  * [ ] todo\n  + [x] done\n1. first\n  12. nested";
        let blocks = parse_markdown_blocks(md);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::BulletItem {
                    indent: 0,
                    marker: "• ",
                    text: "bullet".into(),
                },
                MarkdownBlock::BulletItem {
                    indent: 2,
                    marker: "☐ ",
                    text: "todo".into(),
                },
                MarkdownBlock::BulletItem {
                    indent: 2,
                    marker: "☑ ",
                    text: "done".into(),
                },
                MarkdownBlock::NumberedItem {
                    indent: 0,
                    number: "1".into(),
                    text: "first".into(),
                },
                MarkdownBlock::NumberedItem {
                    indent: 2,
                    number: "12".into(),
                    text: "nested".into(),
                },
            ]
        );
    }

    #[test]
    fn test_parse_code_blocks_closed_and_unclosed() {
        let md = "Intro\n```rust\n# not a heading\nlet x = 1;\n```\n```sh\necho hi";
        let blocks = parse_markdown_blocks(md);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Paragraph("Intro".into()),
                MarkdownBlock::CodeBlock("# not a heading\nlet x = 1;".into()),
                MarkdownBlock::CodeBlock("echo hi".into()),
            ]
        );
    }

    #[test]
    fn test_parse_table_and_blockquote_and_rule() {
        let md = "| A | B |\n| :--- | ---: |\n| 1 | 2 |\n---\n> quoted";
        let blocks = parse_markdown_blocks(md);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Table(vec![
                    vec!["A".into(), "B".into()],
                    vec!["1".into(), "2".into()],
                ]),
                MarkdownBlock::HorizontalRule,
                MarkdownBlock::BlockQuote("quoted".into()),
            ]
        );
    }

    #[test]
    fn test_markdown_inline_bold_italic_code_links_and_strike() {
        let job = markdown_inline_job(
            "Hello **bold** and *italic* with `code`, ~~strike~~, and [link](https://example.com)!",
            14.0,
            Color32::WHITE,
            false,
            false,
        );
        assert_eq!(
            job.text,
            "Hello bold and italic with code, strike, and link!"
        );

        let section_for = |needle: &str| {
            let start = job.text.find(needle).expect("needle present");
            let end = start + needle.len();
            job.sections
                .iter()
                .find(|s| s.byte_range == (start..end))
                .expect("exact section exists")
        };

        assert_eq!(
            section_for("bold").format.font_id.family,
            egui::FontFamily::Name("bold".into())
        );
        assert!(section_for("italic").format.italics);
        assert_eq!(
            section_for("code").format.font_id.family,
            egui::FontFamily::Monospace
        );
        assert_ne!(section_for("code").format.background, Color32::TRANSPARENT);
        assert_ne!(section_for("strike").format.strikethrough, Stroke::NONE);
        assert_ne!(section_for("link").format.underline, Stroke::NONE);
    }

    #[test]
    fn test_markdown_inline_unclosed_delimiters_stay_literal() {
        let job = markdown_inline_job(
            "Keep **unclosed and `tick and [broken](url",
            14.0,
            Color32::WHITE,
            false,
            false,
        );
        assert_eq!(job.text, "Keep **unclosed and `tick and [broken](url");
        assert_eq!(job.sections.len(), 1);
    }
}
