use anyhow::{bail, Context, Result};
use pulldown_cmark::{html, Event, Options, Parser, Tag, TagEnd};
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
        let shell_root = PathBuf::from(&home).join("Library/Caches/ms-playwright");
        if let Ok(entries) = std::fs::read_dir(&shell_root) {
            let mut shells: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("chromium_headless_shell-")
                })
                .map(|e| {
                    e.path()
                        .join("chrome-headless-shell-mac-arm64/chrome-headless-shell")
                })
                .filter(|p| p.is_file())
                .collect();
            shells.sort();
            if let Some(path) = shells.pop() {
                return Some(path);
            }
        }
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

pub(crate) fn render_html(markdown: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_FOOTNOTES);
    let mut images = Vec::new();
    let mut in_image = false;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let parser = Parser::new_ext(markdown, options).filter_map(|event| match event {
        Event::Start(Tag::Image { dest_url, .. }) => {
            in_image = true;
            if crate::report::safe_chart_uri(&dest_url) {
                let token = format!("AFCHART{}X{}END", marker, images.len());
                images.push((token.clone(), dest_url.to_string()));
                Some(Event::Text(token.into()))
            } else {
                Some(Event::Text("[外部图片未嵌入；请参阅原始资料]".into()))
            }
        }
        Event::End(TagEnd::Image) => {
            in_image = false;
            None
        }
        _ if in_image => None,
        other => Some(other),
    });
    let mut body = String::new();
    html::push_html(&mut body, parser);
    // Only AF's locally generated charts are inserted after sanitization. Never
    // load remote images or executable HTML while exporting a business report.
    let mut body = ammonia::Builder::default()
        .rm_tags(&["img"])
        .clean(&body)
        .to_string();
    body = regex::Regex::new(r"(?s)<table>(\s*<thead>\s*<tr>\s*<th>编号</th>\s*<th>来源材料</th>)")
        .unwrap()
        .replace_all(&body, "<table class=\"bibliography\">$1")
        .into_owned();
    body = regex::Regex::new(r"<p><strong>(图：[^<]+)</strong></p>")
        .unwrap()
        .replace_all(&body, "<p class=\"chart-title\"><strong>$1</strong></p>")
        .into_owned();
    // Keep a monetary value or ratio intact even in tables with long source
    // identifiers. Breaking a number between its decimal digits is misleading.
    body = regex::Regex::new(r"<td>(\s*[+−-]?[0-9][0-9,]*(?:\.[0-9]+)?%?\s*)</td>")
        .unwrap()
        .replace_all(&body, "<td class=\"numeric-cell\">$1</td>")
        .into_owned();
    for (token, uri) in images {
        body = body.replace(
            &token,
            &format!(
                "<img class=\"report-chart\" alt=\"数据图（图下附原始数值表）\" src=\"{}\" />",
                uri
            ),
        );
    }
    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<style>
@page {{ size: A4; margin: 19mm 17mm 21mm; @bottom-center {{ content: counter(page); font-size: 9px; color: #64756c; }} }}
* {{ box-sizing: border-box; }}
body {{ font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif; color: #1f2937; font-size: 12px; line-height: 1.85; overflow-wrap: anywhere; }}
h1 {{ font-size: 21px; line-height: 1.35; margin: 0 0 14px; color: #0f172a; }}
h2 {{ font-size: 16px; margin: 22px 0 8px; padding-bottom: 5px; border-bottom: 1px solid #dbe3ef; color: #0f172a; page-break-after: avoid; }}
h3 {{ font-size: 13px; margin: 15px 0 5px; color: #1e3a5f; page-break-after: avoid; }}
p {{ margin: 8px 0; orphans: 3; widows: 3; }}
.report-chart {{ display: block; width: 100%; max-height: 155mm; object-fit: contain; margin: 12px auto; break-inside: avoid; }}
.chart-title {{ break-after: avoid; }}
.bibliography {{ table-layout: fixed; }}
.bibliography th:nth-child(1), .bibliography td:nth-child(1) {{ width: 7%; white-space: nowrap; }}
.bibliography th:nth-child(2), .bibliography td:nth-child(2) {{ width: 57%; }}
.bibliography th:nth-child(3), .bibliography td:nth-child(3) {{ width: 23%; }}
.bibliography th:nth-child(4), .bibliography td:nth-child(4) {{ width: 13%; }}
thead {{ display: table-header-group; }}
tr {{ break-inside: avoid; }}
ul, ol {{ margin: 5px 0; padding-left: 20px; }}
li {{ margin: 2px 0; }}
table {{ border-collapse: collapse; width: 100%; margin: 8px 0 12px; font-size: 9.5px; }}
th, td {{ border: 1px solid #cbd5e1; padding: 4px 6px; text-align: left; vertical-align: top; overflow-wrap: anywhere; }}
td.numeric-cell {{ white-space: nowrap; overflow-wrap: normal; }}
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
    let profile =
        std::env::temp_dir().join(format!("af-pdf-profile-{}", uuid::Uuid::new_v4().simple()));
    let mut child = Command::new(&chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--disable-background-networking",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--timeout=20000",
            "--no-sandbox",
            "--no-pdf-header-footer",
            &format!("--user-data-dir={}", profile.display()),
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
            let _ = std::fs::remove_dir_all(&profile);
            if !status.success() {
                bail!("Chrome PDF export failed with status {}", status);
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&profile);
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
