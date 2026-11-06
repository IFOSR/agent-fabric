use anyhow::{bail, Context, Result};
use pulldown_cmark::{html, Options, Parser};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn chrome_binary() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("AF_CHROME") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let root = PathBuf::from(&home).join("Library/Caches/ms-playwright");
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("chromium-"))
                .map(|e| {
                    e.path()
                        .join("chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
                })
                .filter(|p| p.is_file())
                .collect();
            candidates.sort();
            if let Some(path) = candidates.pop() {
                return Some(path);
            }
        }
        let mac =
            PathBuf::from(home).join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
        if mac.is_file() {
            return Some(mac);
        }
    }
    for command in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/opt/homebrew/bin/chromium",
    ] {
        let path = PathBuf::from(command);
        if path.is_file() {
            return Some(path);
        }
    }
    for command in ["google-chrome", "chromium", "chromium-browser"] {
        if let Ok(output) = Command::new(command).arg("--version").output() {
            if output.status.success() {
                return Some(PathBuf::from(command));
            }
        }
    }
    None
}

fn render_html(markdown: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(markdown, options);
    let mut body = String::new();
    html::push_html(&mut body, parser);
    let body = ammonia::clean(&body);
    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<style>
@page {{ size: A4; margin: 16mm 14mm 18mm; }}
* {{ box-sizing: border-box; }}
body {{ font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif; color: #1f2937; font-size: 11px; line-height: 1.65; }}
h1 {{ font-size: 21px; line-height: 1.35; margin: 0 0 14px; color: #0f172a; }}
h2 {{ font-size: 16px; margin: 22px 0 8px; padding-bottom: 5px; border-bottom: 1px solid #dbe3ef; color: #0f172a; page-break-after: avoid; }}
h3 {{ font-size: 13px; margin: 15px 0 5px; color: #1e3a5f; page-break-after: avoid; }}
p {{ margin: 5px 0; }}
ul, ol {{ margin: 5px 0; padding-left: 20px; }}
li {{ margin: 2px 0; }}
table {{ border-collapse: collapse; width: 100%; margin: 8px 0 12px; font-size: 9.5px; }}
th, td {{ border: 1px solid #cbd5e1; padding: 4px 6px; text-align: left; vertical-align: top; }}
th {{ background: #eef3f9; font-weight: 600; }}
tr:nth-child(even) td {{ background: #fafcff; }}
code {{ font-family: "SFMono-Regular", Menlo, monospace; font-size: 9.5px; background: #f1f5f9; padding: 1px 3px; border-radius: 3px; }}
pre {{ background: #f8fafc; border: 1px solid #e2e8f0; padding: 8px; white-space: pre-wrap; word-break: break-word; }}
blockquote {{ margin: 8px 0; padding: 6px 10px; border-left: 3px solid #94a3b8; color: #475569; background: #f8fafc; }}
a {{ color: #1d4ed8; text-decoration: none; word-break: break-all; }}
hr {{ border: 0; border-top: 1px solid #dbe3ef; margin: 12px 0; }}
</style></head><body>{}</body></html>"#,
        body
    )
}

fn run_chrome(html_path: &Path, pdf_path: &Path) -> Result<()> {
    let chrome = chrome_binary()
        .context("未找到 Chromium/Chrome，无法导出 PDF；请设置 AF_CHROME 指向可执行文件")?;
    let html_url = reqwest::Url::from_file_path(html_path)
        .map_err(|_| anyhow::anyhow!("invalid HTML path"))?
        .to_string();
    let mut child = Command::new(&chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--no-pdf-header-footer",
            &format!("--print-to-pdf={}", pdf_path.display()),
            &html_url,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("spawn Chrome failed: {}", chrome.display()))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                bail!("Chrome PDF export failed with status {}", status);
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            bail!("Chrome PDF export timed out");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !pdf_path.is_file() || std::fs::metadata(pdf_path)?.len() < 100 {
        bail!("Chrome did not produce a PDF");
    }
    Ok(())
}

pub fn markdown_to_pdf(markdown: &str) -> Result<Vec<u8>> {
    let html = render_html(markdown);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let html_path = std::env::temp_dir().join(format!("af-report-{}.html", &id[..12]));
    let pdf_path = std::env::temp_dir().join(format!("af-report-{}.pdf", &id[..12]));
    std::fs::write(&html_path, html).context("write PDF HTML")?;
    let result = run_chrome(&html_path, &pdf_path);
    let bytes = std::fs::read(&pdf_path).ok();
    let _ = std::fs::remove_file(&html_path);
    let _ = std::fs::remove_file(&pdf_path);
    result?;
    bytes.ok_or_else(|| anyhow::anyhow!("PDF output disappeared"))
}
