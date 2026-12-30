//! Command-line argument parsing and optional headless conversion mode.
//!
//! Existing V1.0 invocation (`coni-pdf-to-epub [files/dirs...]`) keeps opening
//! the GUI with the given PDFs queued. V1.1 adds:
//! * `--layout-mode <auto|single|double|raw>` (default `auto`);
//! * `--dump-layout-ir <path>` to export the intermediate `PageIR` + AST JSON;
//! * `--dump-debug-pages <dir>` to write annotated per-page PNG overlays;
//! * `--cli` to run conversions without opening the GUI (headless mode).

use std::path::PathBuf;

use core_pipeline::model::{ConversionConfig, LayoutMode};
use core_pipeline::pipeline::{convert_pdf_blocking, CancellationToken};

use crate::state::collect_pdf_files;

/// Parsed command-line options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub pdf_paths: Vec<PathBuf>,
    pub layout_mode: LayoutMode,
    pub dump_layout_ir: Option<String>,
    pub dump_debug_pages: Option<String>,
    pub smoke_test: bool,
    /// Run headless conversion instead of opening the GUI window.
    pub headless: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            pdf_paths: Vec::new(),
            layout_mode: LayoutMode::Auto,
            dump_layout_ir: None,
            dump_debug_pages: None,
            smoke_test: false,
            headless: false,
        }
    }
}

pub fn parse_layout_mode(value: &str) -> Result<LayoutMode, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(LayoutMode::Auto),
        "single" => Ok(LayoutMode::Single),
        "double" => Ok(LayoutMode::Double),
        "raw" => Ok(LayoutMode::Raw),
        other => Err(format!(
            "无效的 --layout-mode 值 `{other}`，可选值为 auto | single | double | raw"
        )),
    }
}

/// Parse arguments (without argv[0]).
pub fn parse_args<I>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--layout-mode=") {
            opts.layout_mode = parse_layout_mode(value)?;
        } else if arg == "--layout-mode" {
            let value = iter
                .next()
                .ok_or_else(|| "--layout-mode 缺少参数值 (auto|single|double|raw)".to_string())?;
            opts.layout_mode = parse_layout_mode(&value)?;
        } else if let Some(value) = arg.strip_prefix("--dump-layout-ir=") {
            if value.trim().is_empty() {
                return Err("--dump-layout-ir 缺少输出路径".to_string());
            }
            opts.dump_layout_ir = Some(value.to_string());
        } else if arg == "--dump-layout-ir" {
            let value = iter
                .next()
                .ok_or_else(|| "--dump-layout-ir 缺少输出路径".to_string())?;
            if value.trim().is_empty() {
                return Err("--dump-layout-ir 缺少输出路径".to_string());
            }
            opts.dump_layout_ir = Some(value);
        } else if let Some(value) = arg.strip_prefix("--dump-debug-pages=") {
            if value.trim().is_empty() {
                return Err("--dump-debug-pages 缺少输出目录".to_string());
            }
            opts.dump_debug_pages = Some(value.to_string());
        } else if arg == "--dump-debug-pages" {
            let value = iter
                .next()
                .ok_or_else(|| "--dump-debug-pages 缺少输出目录".to_string())?;
            if value.trim().is_empty() {
                return Err("--dump-debug-pages 缺少输出目录".to_string());
            }
            opts.dump_debug_pages = Some(value);
        } else if arg == "--smoke-test" {
            opts.smoke_test = true;
        } else if arg == "--cli" {
            opts.headless = true;
        } else if arg.starts_with("--") {
            // Unknown flags are ignored for forward compatibility.
        } else {
            opts.pdf_paths.push(PathBuf::from(arg));
        }
    }
    Ok(opts)
}

/// Build a conversion config carrying the CLI layout options.
pub fn build_config(options: &CliOptions) -> ConversionConfig {
    let mut config = ConversionConfig::default();
    config.layout_mode = options.layout_mode;
    config.dump_layout_ir = options.dump_layout_ir.clone();
    config.dump_debug_pages = options.dump_debug_pages.clone();
    config
}

/// Run headless conversions for every PDF resolved from the CLI inputs.
/// Returns the number of failed files.
pub fn run_headless(options: &CliOptions) -> Result<usize, String> {
    let pdfs = collect_pdf_files(&options.pdf_paths);
    if pdfs.is_empty() {
        return Err("未找到可转换的 PDF 文件".to_string());
    }
    let mut failures = 0usize;
    for (idx, pdf) in pdfs.iter().enumerate() {
        let config = build_config(options);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let token = CancellationToken::new();
        let task_id = format!("cli-{}", idx + 1);
        match convert_pdf_blocking(&task_id, pdf, config, tx, token) {
            Ok(outcome) => {
                println!(
                    "{} -> {}",
                    pdf.display(),
                    outcome.output_path.display()
                );
                for warning in &outcome.warnings {
                    eprintln!("警告 ({}): {warning}", pdf.display());
                }
            }
            Err(err) => {
                failures += 1;
                eprintln!("转换失败 ({}): {err}", pdf.display());
            }
        }
    }
    Ok(failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliOptions, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_to_auto_and_collects_pdf_paths() {
        let opts = parse(&["a.pdf", r"D:\books\b.pdf"]).unwrap();
        assert_eq!(opts.layout_mode, LayoutMode::Auto);
        assert_eq!(opts.dump_layout_ir, None);
        assert_eq!(opts.dump_debug_pages, None);
        assert!(!opts.smoke_test);
        assert!(!opts.headless);
        assert_eq!(
            opts.pdf_paths,
            vec![PathBuf::from("a.pdf"), PathBuf::from(r"D:\books\b.pdf")]
        );
    }

    #[test]
    fn parses_layout_modes_and_does_not_treat_mode_as_path() {
        for (text, expected) in [
            ("auto", LayoutMode::Auto),
            ("single", LayoutMode::Single),
            ("double", LayoutMode::Double),
            ("raw", LayoutMode::Raw),
            ("RAW", LayoutMode::Raw),
        ] {
            let opts = parse(&["--layout-mode", text, "book.pdf"]).unwrap();
            assert_eq!(opts.layout_mode, expected);
            assert_eq!(opts.pdf_paths, vec![PathBuf::from("book.pdf")]);
            let eq = parse(&[&format!("--layout-mode={text}"), "book.pdf"]).unwrap();
            assert_eq!(eq.layout_mode, expected);
            assert_eq!(eq.pdf_paths, vec![PathBuf::from("book.pdf")]);
        }
    }

    #[test]
    fn parses_dump_path_and_headless_flags() {
        let opts = parse(&[
            "--dump-layout-ir",
            "out/ir.json",
            "--cli",
            "--smoke-test",
            "x.pdf",
        ])
        .unwrap();
        assert_eq!(opts.dump_layout_ir.as_deref(), Some("out/ir.json"));
        assert!(opts.headless);
        assert!(opts.smoke_test);
        assert_eq!(opts.pdf_paths, vec![PathBuf::from("x.pdf")]);

        let eq = parse(&["--dump-layout-ir=ir.json", "--layout-mode=single"]).unwrap();
        assert_eq!(eq.dump_layout_ir.as_deref(), Some("ir.json"));
        assert_eq!(eq.layout_mode, LayoutMode::Single);

        let debug = parse(&[
            "--dump-debug-pages",
            "out/debug",
            "--dump-debug-pages=alt/debug",
        ])
        .unwrap();
        assert_eq!(debug.dump_debug_pages.as_deref(), Some("alt/debug"));
        let debug_sep = parse(&["--dump-debug-pages", "out/debug", "x.pdf"]).unwrap();
        assert_eq!(debug_sep.dump_debug_pages.as_deref(), Some("out/debug"));
        assert_eq!(debug_sep.pdf_paths, vec![PathBuf::from("x.pdf")]);
    }

    #[test]
    fn rejects_invalid_or_missing_values() {
        assert!(parse(&["--layout-mode", "bogus"]).is_err());
        assert!(parse(&["--layout-mode"]).is_err());
        assert!(parse(&["--layout-mode="]).is_err());
        assert!(parse(&["--dump-layout-ir"]).is_err());
        assert!(parse(&["--dump-layout-ir="]).is_err());
        assert!(parse(&["--dump-debug-pages"]).is_err());
        assert!(parse(&["--dump-debug-pages="]).is_err());
    }

    #[test]
    fn config_carries_layout_options() {
        let opts = parse(&[
            "--layout-mode",
            "raw",
            "--dump-layout-ir",
            "d.json",
            "--dump-debug-pages",
            "dbg",
        ])
        .unwrap();
        let cfg = build_config(&opts);
        assert_eq!(cfg.layout_mode, LayoutMode::Raw);
        assert_eq!(cfg.dump_layout_ir.as_deref(), Some("d.json"));
        assert_eq!(cfg.dump_debug_pages.as_deref(), Some("dbg"));
    }
}
