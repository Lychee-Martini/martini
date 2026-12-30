use crate::converter::typst_engine::compile_typst_to_pdf;
use crate::converter::{
    ConversionResult, ConvertOptions, Format, OutputFileMetadata, PageOrientation,
    parse_orientation,
};
use crate::error::MartiniError;
use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Deserialize)]
struct FrontmatterPdfOptions {
    orientation: Option<String>,
    #[serde(alias = "paper-size")]
    paper_size: Option<String>,
    theme: Option<String>,
    margin: Option<String>,
    #[serde(alias = "font-family")]
    font_family: Option<String>,
    header: Option<String>,
    footer: Option<String>,
    toc: Option<bool>,
    #[serde(alias = "no-page-numbers")]
    no_page_numbers: Option<bool>,
}

struct ResolvedPdfOptions<'a> {
    orientation: PageOrientation,
    paper_size: Option<&'a str>,
    theme: Option<&'a str>,
    margin: Option<&'a str>,
    font_family: Option<&'a str>,
    header: Option<&'a str>,
    footer: Option<&'a str>,
    no_page_numbers: bool,
    toc: bool,
}

fn strip_frontmatter_line_end(line: &str) -> &str {
    line.strip_suffix('\r')
        .unwrap_or(line)
        .trim_end_matches([' ', '\t'])
}

/// Extracts and strips an optional leading YAML frontmatter block (`---\n...\n---`)
/// from a Markdown document. Leading horizontal rules (`---`) that do not form a valid
/// YAML mapping block are preserved as normal Markdown content.
fn extract_yaml_frontmatter(markdown: &str) -> Result<(FrontmatterPdfOptions, &str), MartiniError> {
    let trimmed_bom = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let Some(first_nl) = trimmed_bom.find('\n') else {
        return Ok((FrontmatterPdfOptions::default(), markdown));
    };
    let first_line = strip_frontmatter_line_end(&trimmed_bom[..first_nl]);
    if first_line != "---" {
        return Ok((FrontmatterPdfOptions::default(), markdown));
    }

    let rest = &trimmed_bom[first_nl + 1..];
    let mut offset = 0usize;
    let mut close_range: Option<(usize, usize)> = None;

    for segment in rest.split_inclusive('\n') {
        let line_no_nl = segment.strip_suffix('\n').unwrap_or(segment);
        let cleaned = strip_frontmatter_line_end(line_no_nl);
        if cleaned == "---" || cleaned == "..." {
            close_range = Some((offset, offset + segment.len()));
            break;
        }
        offset += segment.len();
    }

    let Some((yaml_end, body_start)) = close_range else {
        return Ok((FrontmatterPdfOptions::default(), markdown));
    };

    let yaml_block = &rest[..yaml_end];
    let body = &rest[body_start..];

    if yaml_block.trim().is_empty() {
        return Ok((FrontmatterPdfOptions::default(), body));
    }

    let parsed_value: serde_yaml::Value = match serde_yaml::from_str(yaml_block) {
        Ok(val) => val,
        Err(_) => return Ok((FrontmatterPdfOptions::default(), markdown)),
    };

    if !matches!(parsed_value, serde_yaml::Value::Mapping(_)) {
        return Ok((FrontmatterPdfOptions::default(), markdown));
    }

    let fm_opts: FrontmatterPdfOptions =
        serde_yaml::from_value(parsed_value).map_err(|e| MartiniError::InvalidInputData {
            reason: format!("Invalid YAML frontmatter PDF option: {}", e),
        })?;

    Ok((fm_opts, body))
}

fn resolve_pdf_options<'a>(
    options: &'a ConvertOptions,
    fm: &'a FrontmatterPdfOptions,
) -> Result<ResolvedPdfOptions<'a>, MartiniError> {
    if let Some(ref ori) = options.orientation {
        parse_orientation(ori)?;
    }
    if let Some(ref ori) = fm.orientation {
        parse_orientation(ori)?;
    }
    if let Some(ref ori) = options.preset_pdf_defaults.orientation {
        parse_orientation(ori)?;
    }

    let orientation_str = options
        .orientation
        .as_deref()
        .or(fm.orientation.as_deref())
        .or(options.preset_pdf_defaults.orientation.as_deref());

    let orientation = match orientation_str {
        Some(val) => parse_orientation(val)?,
        None => PageOrientation::Portrait,
    };

    Ok(ResolvedPdfOptions {
        orientation,
        paper_size: options
            .paper_size
            .as_deref()
            .or(fm.paper_size.as_deref())
            .or(options.preset_pdf_defaults.paper_size.as_deref()),
        theme: options
            .theme
            .as_deref()
            .or(fm.theme.as_deref())
            .or(options.preset_pdf_defaults.theme.as_deref()),
        margin: options.margin.as_deref().or(fm.margin.as_deref()),
        font_family: options.font_family.as_deref().or(fm.font_family.as_deref()),
        header: options.header.as_deref().or(fm.header.as_deref()),
        footer: options.footer.as_deref().or(fm.footer.as_deref()),
        no_page_numbers: options.no_page_numbers || fm.no_page_numbers.unwrap_or(false),
        toc: options.toc || fm.toc.unwrap_or(false),
    })
}

pub fn convert_markdown_to_pdf(
    input_data: &[u8],
    options: &ConvertOptions,
) -> Result<ConversionResult, MartiniError> {
    let markdown_str =
        std::str::from_utf8(input_data).map_err(|e| MartiniError::InvalidInputData {
            reason: format!("Input is not valid UTF-8: {}", e),
        })?;

    let base_dir = options
        .input_path
        .parent()
        .unwrap_or_else(|| Path::new("."));

    let typst_markup = translate_md_to_typst_checked(markdown_str, options)?;
    let pdf_bytes = compile_typst_to_pdf(&typst_markup, base_dir)?;

    if let Some(parent) = options
        .output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    fs::write(&options.output_path, &pdf_bytes)?;

    let size = options
        .output_path
        .metadata()
        .map(|m| m.len())
        .unwrap_or(pdf_bytes.len() as u64);

    Ok(ConversionResult {
        from: Format::Md,
        to: Format::Pdf,
        output_files: vec![OutputFileMetadata {
            path: options.output_path.to_string_lossy().to_string(),
            size_bytes: size,
            description: "Converted from Markdown to PDF".to_string(),
        }],
    })
}

pub fn translate_md_to_typst(markdown: &str, options: &ConvertOptions) -> String {
    translate_md_to_typst_checked(markdown, options).expect("Invalid Markdown PDF options")
}

pub fn translate_md_to_typst_checked(
    markdown: &str,
    options: &ConvertOptions,
) -> Result<String, MartiniError> {
    let (frontmatter, body) = extract_yaml_frontmatter(markdown)?;
    let resolved = resolve_pdf_options(options, &frontmatter)?;

    let mut typst = String::new();

    // 1. Setup Document Header & Styling
    typst.push_str(&generate_document_preamble(&resolved));

    // 2. Insert TOC if requested
    if resolved.toc {
        typst.push_str("#outline(indent: auto)\n#v(1.5em)\n");
    }

    // 3. Parse Markdown Events
    let mut parser_options = Options::empty();
    parser_options.insert(Options::ENABLE_TABLES);
    parser_options.insert(Options::ENABLE_STRIKETHROUGH);
    parser_options.insert(Options::ENABLE_TASKLISTS);
    parser_options.insert(Options::ENABLE_MATH);
    parser_options.insert(Options::ENABLE_FOOTNOTES);

    let preprocessed = preprocess_currency_dollars(body);
    let parser = Parser::new_ext(&preprocessed, parser_options);

    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_content = String::new();

    let mut list_depth: usize = 0;
    let mut ordered_list_stack = Vec::new();

    let mut table_alignments = Vec::new();
    let mut table_cells = Vec::new();
    let mut in_table_head = false;
    let mut table_header_cells = Vec::new();
    let mut current_cell_content = String::new();
    let mut in_table = false;

    let mut link_url = None;
    let mut link_text = String::new();

    let mut image_url = None;
    let mut image_alt = String::new();

    macro_rules! target_buf {
        () => {
            if in_table {
                &mut current_cell_content
            } else if link_url.is_some() {
                &mut link_text
            } else {
                &mut typst
            }
        };
    }

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    let level_num = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    typst.push('\n');
                    for _ in 0..level_num {
                        typst.push('=');
                    }
                    typst.push(' ');
                }
                Tag::Paragraph => {
                    if !in_table && list_depth == 0 {
                        typst.push('\n');
                    }
                }
                Tag::BlockQuote(_kind) => {
                    typst.push_str("\n#quote(block: true)[\n");
                }
                Tag::CodeBlock(kind) => {
                    in_code_block = true;
                    code_lang = match kind {
                        pulldown_cmark::CodeBlockKind::Fenced(lang) => lang.to_string(),
                        pulldown_cmark::CodeBlockKind::Indented => String::new(),
                    };
                    code_content.clear();
                }
                Tag::List(start) => {
                    list_depth += 1;
                    ordered_list_stack.push(start.is_some());
                }
                Tag::Item => {
                    typst.push('\n');
                    for _ in 1..list_depth {
                        typst.push_str("  ");
                    }
                    if ordered_list_stack.last().copied().unwrap_or(false) {
                        typst.push_str("+ ");
                    } else {
                        typst.push_str("- ");
                    }
                }
                Tag::Table(alignments) => {
                    in_table = true;
                    table_alignments = alignments;
                    table_cells.clear();
                    table_header_cells.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                }
                Tag::TableRow => {}
                Tag::TableCell => {
                    current_cell_content.clear();
                }
                Tag::Strong => target_buf!().push('*'),
                Tag::Emphasis => target_buf!().push('_'),
                Tag::Strikethrough => target_buf!().push_str("#strike["),
                Tag::Link { dest_url, .. } => {
                    link_url = Some(dest_url.to_string());
                    link_text.clear();
                }
                Tag::Image { dest_url, .. } => {
                    image_url = Some(dest_url.to_string());
                    image_alt.clear();
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    typst.push('\n');
                }
                TagEnd::Paragraph => {
                    if !in_table && list_depth == 0 {
                        typst.push('\n');
                    }
                }
                TagEnd::BlockQuote(_) => {
                    typst.push_str("\n]\n");
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    typst.push_str("\n```");
                    if !code_lang.is_empty() {
                        typst.push_str(&code_lang);
                    }
                    typst.push('\n');
                    typst.push_str(&code_content);
                    if !code_content.ends_with('\n') {
                        typst.push('\n');
                    }
                    typst.push_str("```\n");
                }
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                    ordered_list_stack.pop();
                    if list_depth == 0 {
                        typst.push('\n');
                    }
                }
                TagEnd::Item => {}
                TagEnd::TableHead => {
                    in_table_head = false;
                }
                TagEnd::TableRow => {}
                TagEnd::TableCell => {
                    let cell_str = current_cell_content.trim().to_string();
                    if in_table_head {
                        table_header_cells.push(cell_str);
                    } else {
                        table_cells.push(cell_str);
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    typst.push_str(&format_typst_table(
                        &table_alignments,
                        &table_header_cells,
                        &table_cells,
                    ));
                }
                TagEnd::Strong => target_buf!().push('*'),
                TagEnd::Emphasis => target_buf!().push('_'),
                TagEnd::Strikethrough => target_buf!().push(']'),
                TagEnd::Link => {
                    if let Some(url) = link_url.take() {
                        let link_code =
                            format!("#link(\"{}\")[{}]", escape_typst_string(&url), link_text);
                        if in_table {
                            current_cell_content.push_str(&link_code);
                        } else {
                            typst.push_str(&link_code);
                        }
                    }
                }
                TagEnd::Image => {
                    if let Some(url) = image_url.take() {
                        let url_normalized = url.replace('\\', "/");
                        let img_code = if image_alt.is_empty() {
                            format!(
                                "\n#align(center)[#image(\"{}\")]\n",
                                escape_typst_string(&url_normalized)
                            )
                        } else {
                            format!(
                                "\n#figure(image(\"{}\"), caption: [{}])\n",
                                escape_typst_string(&url_normalized),
                                image_alt
                            )
                        };
                        if in_table {
                            current_cell_content.push_str(&format!(
                                "#image(\"{}\")",
                                escape_typst_string(&url_normalized)
                            ));
                        } else {
                            typst.push_str(&img_code);
                        }
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block {
                    code_content.push_str(&text);
                } else if image_url.is_some() && !in_table && link_url.is_none() {
                    image_alt.push_str(&escape_typst_content(&text));
                } else {
                    target_buf!().push_str(&escape_typst_content(&text));
                }
            }
            Event::Code(code) => {
                target_buf!().push_str(&format!("`{}`", code.replace('`', "\\`")));
            }
            Event::InlineMath(math) => {
                target_buf!().push_str(&format!("${}$", latex_to_typst_math(&math)));
            }
            Event::DisplayMath(math) => {
                let translated_math = latex_to_typst_math(&math);
                typst.push_str(&format!("\n$ {} $\n", translated_math.trim()));
            }
            Event::SoftBreak => {
                target_buf!().push(if in_table || link_url.is_some() {
                    ' '
                } else {
                    '\n'
                });
            }
            Event::HardBreak => {
                target_buf!().push_str(if in_table || link_url.is_some() {
                    " \\ "
                } else {
                    " \\\n"
                });
            }
            Event::Rule => {
                typst.push_str("\n#line(length: 100%, stroke: 0.5pt + luma(180))\n");
            }
            Event::TaskListMarker(checked) => {
                typst.push_str(if checked { "[x] " } else { "[ ] " });
            }
            _ => {}
        }
    }

    Ok(typst)
}

fn generate_document_preamble(options: &ResolvedPdfOptions<'_>) -> String {
    let mut preamble = String::new();

    // Paper size
    let paper = match options.paper_size.unwrap_or("a4").to_lowercase().as_str() {
        "letter" | "us-letter" => "us-letter",
        "a3" => "a3",
        "a5" => "a5",
        _ => "a4",
    };

    let margin = options.margin.unwrap_or("20mm");

    // Fonts setup
    let font_list = if let Some(custom_font) = options.font_family {
        format!(
            "(\"{}\", \"Microsoft YaHei\", \"PingFang SC\", \"Noto Sans CJK SC\", \"SimSun\", \"Arial\")",
            custom_font
        )
    } else {
        "(\"Segoe UI\", \"Microsoft YaHei\", \"PingFang SC\", \"Noto Sans CJK SC\", \"SimSun\", \"Helvetica Neue\", \"Arial\")".to_string()
    };

    // Header and Footer setup
    let header_expr = if let Some(h) = options.header {
        format!(
            "align(right)[#text(size: 8.5pt, fill: luma(120))[{}]]",
            escape_typst_content(h)
        )
    } else {
        "none".to_string()
    };

    let footer_expr = if options.no_page_numbers {
        if let Some(f) = options.footer {
            format!(
                "align(center)[#text(size: 8.5pt, fill: luma(120))[{}]]",
                escape_typst_content(f)
            )
        } else {
            "none".to_string()
        }
    } else if let Some(f) = options.footer {
        format!(
            "grid(columns: (1fr, 1fr), align: (left, right), text(size: 8.5pt, fill: luma(120))[{}], text(size: 8.5pt, fill: luma(120))[#context counter(page).display(\"1 / 1\", both: true)])",
            escape_typst_content(f)
        )
    } else {
        "align(center)[#text(size: 8.5pt, fill: luma(120))[#context counter(page).display(\"1 / 1\", both: true)]]".to_string()
    };

    let flipped_part = match options.orientation {
        PageOrientation::Landscape => "flipped: true, ",
        PageOrientation::Portrait => "",
    };

    preamble.push_str(&format!(
        "#set page(paper: \"{}\", {}margin: {}, header: {}, footer: {})\n",
        paper, flipped_part, margin, header_expr, footer_expr
    ));

    preamble.push_str(&format!(
        "#set text(font: {}, size: 10.5pt, lang: \"zh\")\n",
        font_list
    ));
    preamble.push_str("#set par(justify: true, leading: 0.75em)\n");

    // Theme specific styles
    let theme = options.theme.unwrap_or("github").to_lowercase();
    match theme.as_str() {
        "academic" => {
            preamble.push_str("#set heading(numbering: \"1.1 \")\n");
            preamble.push_str("#show heading: it => block(spacing: 1.2em, text(weight: \"bold\", it.body))\n");
            preamble.push_str("#show raw.where(block: true): block.with(fill: rgb(\"#f9fafb\"), inset: 8pt, radius: 2pt, stroke: 0.5pt + luma(200), width: 100%)\n");
            preamble.push_str("#show raw.where(block: false): box.with(fill: rgb(\"#f3f4f6\"), inset: (x: 2pt, y: 0pt), outset: (y: 2pt), radius: 2pt)\n");
        }
        "modern" => {
            preamble.push_str("#show heading.where(level: 1): it => block(spacing: 1.2em, text(fill: rgb(\"#1d4ed8\"), size: 1.5em, weight: \"bold\", it.body))\n");
            preamble.push_str("#show heading.where(level: 2): it => block(spacing: 1em, text(fill: rgb(\"#2563eb\"), size: 1.25em, weight: \"bold\", it.body))\n");
            preamble.push_str("#show raw.where(block: true): block.with(fill: rgb(\"#eff6ff\"), inset: 10pt, radius: 6pt, stroke: 0.5pt + rgb(\"#bfdbfe\"), width: 100%)\n");
            preamble.push_str("#show raw.where(block: false): box.with(fill: rgb(\"#eff6ff\"), inset: (x: 3pt, y: 0pt), outset: (y: 3pt), radius: 3pt)\n");
            preamble.push_str("#show quote: it => block(fill: rgb(\"#f8fafc\"), inset: 10pt, stroke: (left: 3pt + rgb(\"#3b82f6\")), radius: (right: 4pt), it.body)\n");
        }
        "minimal" => {
            preamble.push_str("#show heading: it => block(spacing: 1em, text(weight: \"bold\", it.body))\n");
            preamble.push_str("#show raw.where(block: true): block.with(inset: 8pt, stroke: 0.5pt + luma(220), width: 100%)\n");
            preamble.push_str("#show quote: it => block(stroke: (left: 2pt + luma(180)), inset: (left: 8pt), it.body)\n");
        }
        _ /* github */ => {
            preamble.push_str("#show heading.where(level: 1): it => block(spacing: 1.2em, [ #text(size: 1.5em, weight: \"bold\", it.body) #v(0.3em) #line(length: 100%, stroke: 0.5pt + luma(210)) ])\n");
            preamble.push_str("#show heading.where(level: 2): it => block(spacing: 1em, [ #text(size: 1.3em, weight: \"bold\", it.body) #v(0.2em) #line(length: 100%, stroke: 0.5pt + luma(220)) ])\n");
            preamble.push_str("#show raw.where(block: true): block.with(fill: rgb(\"#f6f8fa\"), inset: 10pt, radius: 4pt, stroke: 0.5pt + rgb(\"#d0d7de\"), width: 100%)\n");
            preamble.push_str("#show raw.where(block: false): box.with(fill: rgb(\"#f6f8fa\"), inset: (x: 3pt, y: 0pt), outset: (y: 3pt), radius: 3pt)\n");
            preamble.push_str("#show quote: it => block(stroke: (left: 3pt + rgb(\"#d0d7de\")), inset: (left: 10pt), text(fill: luma(80), it.body))\n");
        }
    }

    preamble.push('\n');
    preamble
}

fn format_typst_table(alignments: &[Alignment], headers: &[String], cells: &[String]) -> String {
    let col_count = if !headers.is_empty() {
        headers.len()
    } else if !alignments.is_empty() {
        alignments.len()
    } else {
        1
    };

    let mut align_strs = Vec::new();
    for a in alignments {
        match a {
            Alignment::Left => align_strs.push("left"),
            Alignment::Center => align_strs.push("center"),
            Alignment::Right => align_strs.push("right"),
            Alignment::None => align_strs.push("left"),
        }
    }
    while align_strs.len() < col_count {
        align_strs.push("left");
    }

    let mut out = String::new();
    out.push_str("\n#align(center)[\n");
    out.push_str(&format!(
        "#table(\n  columns: {},\n  align: ({}),\n  stroke: 0.5pt + luma(200),\n  fill: (col, row) => if row == 0 {{ rgb(\"#f6f8fa\") }} else {{ none }},\n",
        col_count,
        align_strs.join(", ")
    ));

    if !headers.is_empty() {
        out.push_str("  table.header(\n");
        for h in headers {
            out.push_str(&format!("    [*{}*],\n", h));
        }
        out.push_str("  ),\n");
    }

    for chunk in cells.chunks(col_count) {
        for cell in chunk {
            out.push_str(&format!("  [{}],\n", cell));
        }
    }

    out.push_str(")\n]\n");
    out
}

fn escape_typst_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '#' => out.push_str("\\#"),
            '$' => out.push_str("\\$"),
            '@' => out.push_str("\\@"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_typst_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn latex_to_typst_math(latex: &str) -> String {
    let mut s = latex.trim().to_string();

    // 1. Remove \left and \right
    s = s.replace("\\left", "").replace("\\right", "");

    // 2. Translate \frac{a}{b} -> ((a) / (b))
    while let Some(frac_pos) = s.find("\\frac") {
        if let Some((num, den, end_pos)) = extract_two_braced_args(&s[frac_pos + 5..]) {
            let replacement = format!("(({}) / ({}))", num, den);
            s = format!(
                "{}{}{}",
                &s[..frac_pos],
                replacement,
                &s[frac_pos + 5 + end_pos..]
            );
        } else {
            break;
        }
    }

    // 3. Translate \sqrt[n]{x} and \sqrt{x}
    while let Some(sqrt_pos) = s.find("\\sqrt") {
        let rest = s[sqrt_pos + 5..].trim_start();
        if rest.starts_with('[')
            && let Some(bracket_end) = rest.find(']')
        {
            let root_deg = &rest[1..bracket_end];
            let after_deg = rest[bracket_end + 1..].trim_start();
            if let Some((body, end_pos)) = extract_braced_arg(after_deg) {
                let replacement = format!("root({}, {})", root_deg, body);
                let total_consumed = (s.len() - sqrt_pos) - (after_deg[end_pos..].len());
                s = format!(
                    "{}{}{}",
                    &s[..sqrt_pos],
                    replacement,
                    &s[sqrt_pos + total_consumed..]
                );
                continue;
            }
        }
        if let Some((body, end_pos)) = extract_braced_arg(&s[sqrt_pos + 5..]) {
            let replacement = format!("sqrt({})", body);
            s = format!(
                "{}{}{}",
                &s[..sqrt_pos],
                replacement,
                &s[sqrt_pos + 5 + end_pos..]
            );
        } else {
            break;
        }
    }

    // 3b. Translate \text{...} -> "..."
    while let Some(text_pos) = s.find("\\text") {
        let rest = &s[text_pos + 5..];
        if let Some((body, end_pos)) = extract_braced_arg(rest) {
            let escaped = body.replace('"', "\\\"");
            let replacement = format!("\"{}\"", escaped);
            s = format!(
                "{}{}{}",
                &s[..text_pos],
                replacement,
                &s[text_pos + 5 + end_pos..]
            );
        } else {
            break;
        }
    }

    // 4. Translate \sum, \prod, \int
    s = s
        .replace("\\sum", "sum")
        .replace("\\prod", "product")
        .replace("\\int", "integral")
        .replace("\\iint", "integral.double")
        .replace("\\iiint", "integral.triple")
        .replace("\\oint", "integral.cont");

    // 5. Translate common operators & symbols
    let replacements = [
        ("\\times", " times "),
        ("\\cdot", " dot "),
        ("\\div", " div "),
        ("\\pm", " plus.minus "),
        ("\\mp", " minus.plus "),
        ("\\approx", " approx "),
        ("\\equiv", " equiv "),
        ("\\sim", " tilde "),
        ("\\ne", " != "),
        ("\\neq", " != "),
        ("\\le", " <= "),
        ("\\leq", " <= "),
        ("\\ge", " >= "),
        ("\\geq", " >= "),
        ("\\ll", " << "),
        ("\\gg", " >> "),
        ("\\infty", " oo "),
        ("\\partial", " diff "),
        ("\\nabla", " nabla "),
        ("\\forall", " forall "),
        ("\\exists", " exists "),
        ("\\in", " in "),
        ("\\notin", " in.not "),
        ("\\subset", " subset "),
        ("\\subseteq", " subset.eq "),
        ("\\supset", " supset "),
        ("\\supseteq", " supset.eq "),
        ("\\cup", " union "),
        ("\\cap", " sect "),
        ("\\to", " -> "),
        ("\\rightarrow", " -> "),
        ("\\leftarrow", " <- "),
        ("\\Rightarrow", " => "),
        ("\\Leftarrow", " <= "),
        ("\\leftrightarrow", " <-> "),
        ("\\Leftrightarrow", " <=> "),
        ("\\alpha", " alpha "),
        ("\\beta", " beta "),
        ("\\gamma", " gamma "),
        ("\\delta", " delta "),
        ("\\epsilon", " epsilon "),
        ("\\varepsilon", " epsilon.alt "),
        ("\\zeta", " zeta "),
        ("\\eta", " eta "),
        ("\\theta", " theta "),
        ("\\vartheta", " theta.alt "),
        ("\\iota", " iota "),
        ("\\kappa", " kappa "),
        ("\\lambda", " lambda "),
        ("\\mu", " mu "),
        ("\\nu", " nu "),
        ("\\xi", " xi "),
        ("\\pi", " pi "),
        ("\\rho", " rho "),
        ("\\sigma", " sigma "),
        ("\\tau", " tau "),
        ("\\upsilon", " upsilon "),
        ("\\phi", " phi "),
        ("\\varphi", " phi.alt "),
        ("\\chi", " chi "),
        ("\\psi", " psi "),
        ("\\omega", " omega "),
        ("\\Delta", " Delta "),
        ("\\Gamma", " Gamma "),
        ("\\Theta", " Theta "),
        ("\\Lambda", " Lambda "),
        ("\\Xi", " Xi "),
        ("\\Pi", " Pi "),
        ("\\Sigma", " Sigma "),
        ("\\Upsilon", " Upsilon "),
        ("\\Phi", " Phi "),
        ("\\Psi", " Psi "),
        ("\\Omega", " Omega "),
        ("\\{", "{"),
        ("\\}", "}"),
        ("\\,", " "),
        ("\\;", " "),
        ("\\!", ""),
        ("\\quad", "  "),
        ("\\qquad", "    "),
    ];

    for (from, to) in replacements {
        s = s.replace(from, to);
    }

    // 6. Translate subscript and superscript braces: _{...} -> _(...) and ^{...} -> ^(...)
    s = replace_sub_super_braces(&s);

    // 7. Translate multi-letter identifiers
    s = quote_multichar_identifiers(&s);

    s
}

fn extract_braced_arg(s: &str) -> Option<(String, usize)> {
    let start_trimmed = s.trim_start();
    let trim_offset = s.len() - start_trimmed.len();
    if !start_trimmed.starts_with('{') {
        return None;
    }
    let mut depth = 0;
    let mut start_idx = None;
    for (i, c) in start_trimmed.char_indices() {
        if c == '{' {
            if depth == 0 {
                start_idx = Some(i + 1);
            }
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth == 0
                && let Some(start) = start_idx
            {
                let content = &start_trimmed[start..i];
                return Some((content.to_string(), trim_offset + i + 1));
            }
        }
    }
    None
}

fn extract_two_braced_args(s: &str) -> Option<(String, String, usize)> {
    let (arg1, end1) = extract_braced_arg(s)?;
    let (arg2, end2) = extract_braced_arg(&s[end1..])?;
    Some((arg1, arg2, end1 + end2))
}

fn replace_sub_super_braces(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if (c == '_' || c == '^')
            && chars
                .peek()
                .map(|&(_, next_c)| next_c == '{')
                .unwrap_or(false)
        {
            out.push(c);
            let rest = &s[i + 1..];
            if let Some((body, end_pos)) = extract_braced_arg(rest) {
                let converted_body = replace_sub_super_braces(&body);
                out.push('(');
                out.push_str(&converted_body);
                out.push(')');
                for _ in 0..end_pos {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Escapes currency `$` signs so `pulldown_cmark` (`ENABLE_MATH`) does not pair them as inline math.
/// Follows Pandoc `tex_math_dollars`: an opening `$` cannot be followed by whitespace, and a closing `$`
/// cannot be preceded by whitespace or followed by an ASCII digit.
fn preprocess_currency_dollars(markdown: &str) -> String {
    let bytes = markdown.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut at_line_start = true;
    let mut fence: Option<(u8, usize)> = None;

    while i < len {
        if at_line_start {
            let mut k = i;
            while k < len && (bytes[k] == b' ' || bytes[k] == b'\t') {
                k += 1;
            }
            if let Some((f_char, f_len)) = fence {
                let mut run = 0;
                while k + run < len && bytes[k + run] == f_char {
                    run += 1;
                }
                if run >= f_len {
                    let mut m = k + run;
                    while m < len && (bytes[m] == b' ' || bytes[m] == b'\t') {
                        m += 1;
                    }
                    if m == len || bytes[m] == b'\n' || bytes[m] == b'\r' {
                        fence = None;
                    }
                }
            } else if k < len && (bytes[k] == b'`' || bytes[k] == b'~') {
                let f_char = bytes[k];
                let mut run = 0;
                while k + run < len && bytes[k + run] == f_char {
                    run += 1;
                }
                if run >= 3 {
                    fence = Some((f_char, run));
                }
            }
        }

        if fence.is_some() {
            let ch = markdown[i..].chars().next().unwrap();
            out.push(ch);
            at_line_start = ch == '\n';
            i += ch.len_utf8();
            continue;
        }

        // Inline code span: `...`
        if bytes[i] == b'`' {
            let mut tick_count = 0;
            while i + tick_count < len && bytes[i + tick_count] == b'`' {
                tick_count += 1;
            }
            let mut j = i + tick_count;
            let mut found_end = None;
            while j < len {
                if bytes[j] == b'`' {
                    let mut run = 0;
                    while j + run < len && bytes[j + run] == b'`' {
                        run += 1;
                    }
                    if run == tick_count {
                        found_end = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    let ch = markdown[j..].chars().next().unwrap();
                    j += ch.len_utf8();
                }
            }
            let end = found_end.unwrap_or(i + tick_count);
            out.push_str(&markdown[i..end]);
            at_line_start = markdown[i..end].ends_with('\n');
            i = end;
            continue;
        }

        // Escaped character: keep verbatim (avoids double-escaping \$)
        if bytes[i] == b'\\' {
            out.push('\\');
            i += 1;
            if i < len {
                let ch = markdown[i..].chars().next().unwrap();
                out.push(ch);
                at_line_start = ch == '\n';
                i += ch.len_utf8();
            } else {
                at_line_start = false;
            }
            continue;
        }

        if bytes[i] == b'$' {
            // Display math: $$...$$
            if i + 1 < len && bytes[i + 1] == b'$' {
                let mut j = i + 2;
                let mut found_end = None;
                while j < len {
                    if bytes[j] == b'\\' {
                        j += 1;
                        if j < len {
                            j += markdown[j..].chars().next().unwrap().len_utf8();
                        }
                    } else if j + 1 < len && bytes[j] == b'$' && bytes[j + 1] == b'$' {
                        found_end = Some(j + 2);
                        break;
                    } else {
                        j += markdown[j..].chars().next().unwrap().len_utf8();
                    }
                }
                let end = found_end.unwrap_or(i + 2);
                out.push_str(&markdown[i..end]);
                at_line_start = markdown[i..end].ends_with('\n');
                i = end;
                continue;
            }

            // Single '$': check if it can open valid inline math
            let followed_by_ws =
                i + 1 >= len || matches!(bytes[i + 1], b' ' | b'\t' | b'\n' | b'\r');
            if followed_by_ws {
                out.push_str("\\$");
                i += 1;
                at_line_start = false;
                continue;
            }

            let mut j = i + 1;
            let mut valid_close = None;
            while j < len {
                if bytes[j] == b'\\' {
                    j += 1;
                    if j < len {
                        j += markdown[j..].chars().next().unwrap().len_utf8();
                    }
                    continue;
                }
                if bytes[j] == b'`' {
                    let mut tick_count = 0;
                    while j + tick_count < len && bytes[j + tick_count] == b'`' {
                        tick_count += 1;
                    }
                    let mut k = j + tick_count;
                    let mut closed = false;
                    while k < len {
                        if bytes[k] == b'`' {
                            let mut run = 0;
                            while k + run < len && bytes[k + run] == b'`' {
                                run += 1;
                            }
                            if run == tick_count {
                                j = k + run;
                                closed = true;
                                break;
                            }
                            k += run;
                        } else {
                            k += markdown[k..].chars().next().unwrap().len_utf8();
                        }
                    }
                    if !closed {
                        j += tick_count;
                    }
                    continue;
                }
                if bytes[j] == b'\n' {
                    let mut k = j + 1;
                    if k < len && bytes[k] == b'\r' {
                        k += 1;
                    }
                    if k < len && bytes[k] == b'\n' {
                        break;
                    }
                    j += 1;
                    continue;
                }
                if bytes[j] == b'$' {
                    if j + 1 < len && bytes[j + 1] == b'$' {
                        break;
                    }
                    let prev_is_ws = matches!(bytes[j - 1], b' ' | b'\t' | b'\n' | b'\r');
                    let next_is_digit = j + 1 < len && bytes[j + 1].is_ascii_digit();
                    if !prev_is_ws && !next_is_digit {
                        valid_close = Some(j);
                    }
                    break;
                }
                j += markdown[j..].chars().next().unwrap().len_utf8();
            }

            if let Some(close_idx) = valid_close {
                out.push_str(&markdown[i..=close_idx]);
                at_line_start = false;
                i = close_idx + 1;
            } else {
                out.push_str("\\$");
                at_line_start = false;
                i += 1;
            }
            continue;
        }

        let ch = markdown[i..].chars().next().unwrap();
        out.push(ch);
        at_line_start = ch == '\n';
        i += ch.len_utf8();
    }

    out
}

fn quote_multichar_identifiers(s: &str) -> String {
    const BUILTINS: &[&str] = &[
        "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh",
        "tanh", "log", "ln", "exp", "lim", "max", "min", "det", "dim", "gcd", "lcm", "deg", "arg",
        "ker", "hom", "mod", "inf", "sup", "root", "frac", "sqrt", "sum", "product", "integral",
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
        "lambda", "mu", "nu", "xi", "pi", "rho", "sigma", "tau", "upsilon", "phi", "chi", "psi",
        "omega", "Delta", "Gamma", "Theta", "Lambda", "Xi", "Pi", "Sigma", "Upsilon", "Phi", "Psi",
        "Omega", "times", "dot", "div", "plus", "minus", "approx", "equiv", "tilde", "in", "oo",
        "diff", "nabla", "forall", "exists", "union", "sect", "subset", "supset", "and", "or",
        "not",
    ];

    let mut out = String::new();
    let mut current_word = String::new();
    let mut in_quote = false;
    let flush_word = |out: &mut String, word: &mut String, quoted: bool| {
        if !word.is_empty() {
            if !quoted && word.chars().count() > 1 && !BUILTINS.contains(&word.as_str()) {
                out.push('"');
                out.push_str(word);
                out.push('"');
            } else {
                out.push_str(word);
            }
            word.clear();
        }
    };

    for c in s.chars() {
        if c == '"' {
            flush_word(&mut out, &mut current_word, in_quote);
            in_quote = !in_quote;
            out.push(c);
        } else if in_quote {
            out.push(c);
        } else if c.is_alphabetic() {
            current_word.push(c);
        } else {
            flush_word(&mut out, &mut current_word, false);
            out.push(c);
        }
    }
    flush_word(&mut out, &mut current_word, in_quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_translate_headings_and_styles() {
        let md =
            "# Title 1\n## Subtitle 2\n\nThis is **bold** and _italic_ text with `inline_code`.";
        let typst = translate_md_to_typst(md, &ConvertOptions::default());
        assert!(typst.contains("= Title 1"));
        assert!(typst.contains("== Subtitle 2"));
        assert!(typst.contains("*bold*"));
        assert!(typst.contains("_italic_"));
        assert!(typst.contains("`inline_code`"));
    }

    #[test]
    fn test_translate_table_and_math() {
        let md = "| A | B |\n|---|---|\n| 1 | $x^2 + y^2 = z^2$ |";
        let typst = translate_md_to_typst(md, &ConvertOptions::default());
        assert!(typst.contains("#table("));
        assert!(typst.contains("$x^2 + y^2 = z^2$"));
    }

    #[test]
    fn test_latex_to_typst_math_complex() {
        let latex = r"DCF = \sum_{t=1}^{n} \frac{FCF_t}{(1+WACC)^t} + \frac{FCF_n \times (1+g)}{(WACC - g) \times (1+WACC)^n}";
        let typst_math = latex_to_typst_math(latex);
        assert!(typst_math.contains("\"DCF\""));
        assert!(typst_math.contains("sum_(t=1)^(n)"));
        assert!(typst_math.contains("\"FCF\"_t"));
        assert!(typst_math.contains("\"WACC\""));
    }

    #[test]
    fn test_currency_dollars_not_parsed_as_math() {
        let md = "原价 $1,279.89/月，补贴后实付 **$0/月**。2027 年原价微涨 9.2% 至 $1,397.03/月。\n\nPrice is $100 and formula is $x + y = z$.";
        let typst = translate_md_to_typst(md, &ConvertOptions::default());
        assert!(typst.contains("\\$1,279.89/月"));
        assert!(typst.contains("*\\$0/月*"));
        assert!(typst.contains("\\$1,397.03/月"));
        assert!(typst.contains("\\$100"));
        assert!(typst.contains("$x + y = z$"));

        let pdf = compile_typst_to_pdf(&typst, Path::new(".")).expect("Typst should compile");
        assert!(!pdf.is_empty());
    }

    #[test]
    fn test_latex_to_typst_math_unicode_and_text() {
        let latex = r"总价 = 单价 \times 数量 + \text{补贴后实付}";
        let typst_math = latex_to_typst_math(latex);
        assert!(typst_math.contains("\"总价\""));
        assert!(typst_math.contains("\"单价\""));
        assert!(typst_math.contains("\"数量\""));
        assert!(typst_math.contains("\"补贴后实付\""));

        let typst = translate_md_to_typst(&format!("$${}$$", latex), &ConvertOptions::default());
        let pdf = compile_typst_to_pdf(&typst, Path::new(".")).expect("Typst should compile");
        assert!(!pdf.is_empty());
    }

    #[test]
    fn test_landscape_orientation_via_options() {
        let md = "# Wide Table\n\n| C1 | C2 | C3 | C4 |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 |";
        let options = ConvertOptions {
            orientation: Some("Landscape".to_string()),
            ..Default::default()
        };
        let typst = translate_md_to_typst_checked(md, &options).unwrap();
        assert!(typst.contains("flipped: true,"));
        let pdf = compile_typst_to_pdf(&typst, Path::new(".")).expect("Typst should compile");
        assert!(!pdf.is_empty());
    }

    #[test]
    fn test_frontmatter_parsing_and_stripping() {
        let md = "---\r\ntitle: Ignored Title\r\norientation: landscape\r\npaper-size: a3\r\ntheme: modern\r\nmargin: 10mm\r\nfont-family: Arial\r\nheader: Top Header\r\nfooter: Bottom Footer\r\ntoc: true\r\nno-page-numbers: true\r\n---\r\n# Real Heading\n\nBody content.";
        let typst = translate_md_to_typst_checked(md, &ConvertOptions::default()).unwrap();
        assert!(typst.contains("paper: \"a3\", flipped: true, margin: 10mm"));
        assert!(typst.contains("\"Arial\""));
        assert!(typst.contains("Top Header"));
        assert!(typst.contains("Bottom Footer"));
        assert!(typst.contains("#outline(indent: auto)"));
        assert!(!typst.contains("Ignored Title"));
        assert!(!typst.contains("orientation: landscape"));
        assert!(typst.contains("= Real Heading"));
    }

    #[test]
    fn test_precedence_cli_over_frontmatter_over_preset() {
        use crate::converter::PdfPresetDefaults;

        let md = "---\norientation: portrait\npaper_size: letter\n---\n\n# Content";
        let options = ConvertOptions {
            paper_size: Some("a5".to_string()),
            preset_pdf_defaults: PdfPresetDefaults {
                theme: Some("academic".to_string()),
                paper_size: Some("a3".to_string()),
                orientation: Some("landscape".to_string()),
            },
            ..Default::default()
        };

        let typst = translate_md_to_typst_checked(md, &options).unwrap();
        // CLI paper_size ("a5") overrides frontmatter ("letter") and preset ("a3")
        assert!(typst.contains("paper: \"a5\""));
        // Frontmatter orientation ("portrait") overrides preset ("landscape")
        assert!(!typst.contains("flipped: true"));
        // Preset theme ("academic") applies when neither CLI nor frontmatter sets theme
        assert!(typst.contains("#set heading(numbering: \"1.1 \")"));
    }

    #[test]
    fn test_invalid_orientation_returns_error() {
        let md = "# Hello";
        let bad_cli = ConvertOptions {
            orientation: Some("landscap".to_string()),
            ..Default::default()
        };
        assert!(translate_md_to_typst_checked(md, &bad_cli).is_err());

        let bad_fm_md = "---\norientation: diagonal\n---\n# Hello";
        assert!(translate_md_to_typst_checked(bad_fm_md, &ConvertOptions::default()).is_err());
    }

    #[test]
    fn test_leading_horizontal_rule_not_treated_as_frontmatter() {
        let md = "---\n\n# Heading\n\nSome text\n\n---\n";
        let typst = translate_md_to_typst_checked(md, &ConvertOptions::default()).unwrap();
        assert!(typst.contains("= Heading"));
        assert!(typst.contains("#line(length: 100%, stroke: 0.5pt + luma(180))"));
    }
}
