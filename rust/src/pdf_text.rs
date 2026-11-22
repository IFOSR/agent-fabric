//! Preserve table columns before binding financial values to PDF evidence.
use anyhow::{bail, Context, Result};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn extract(bytes: &[u8]) -> Result<String> {
    match layout_text(bytes) {
        Ok(text) if !text.trim().is_empty() => return Ok(text),
        Ok(_) => {}
        Err(error) => tracing::debug!(%error, "layout PDF extraction unavailable; using built-in extractor"),
    }
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes))
        .ok().and_then(Result::ok).unwrap_or_default();
    if text.trim().is_empty() {
        bail!("PDF 未提取到可读文本：可能是扫描件、图片型 PDF 或加密文件，请改用公告页或先 OCR");
    }
    Ok(text)
}

fn layout_text(bytes: &[u8]) -> Result<String> {
    let dir = std::env::temp_dir().join(format!("af-pdf-text-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&dir)?;
    let result = (|| {
        let input = dir.join("source.pdf");
        let output = dir.join("source.txt");
        std::fs::write(&input, bytes)?;
        let mut child = Command::new("pdftotext")
            .args(["-layout", "-enc", "UTF-8", "-nopgbrk"])
            .arg(&input).arg(&output)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().context("start pdftotext (Poppler)")?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() { bail!("pdftotext exited with {status}"); }
                break;
            }
            if started.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("pdftotext exceeded 30 seconds");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if std::fs::metadata(&output)?.len() > 32 * 1024 * 1024 {
            bail!("PDF extracted text exceeds 32 MiB");
        }
        std::fs::read_to_string(&output).context("read layout PDF text")
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_preserves_numeric_table_columns() {
        if Command::new("pdftotext").arg("-v").output().is_err() { return; }
        let stream = "BT /F1 12 Tf 50 700 Td (Total assets) Tj 160 0 Td (153803608808.29) Tj 130 0 Td (152841364930.92) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_string();
        let mut offsets = vec![0];
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i+1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets.iter().skip(1) { pdf.push_str(&format!("{offset:010} 00000 n \n")); }
        pdf.push_str(&format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
        let text = extract(pdf.as_bytes()).unwrap();
        let values: Vec<_> = text.split_whitespace().collect();
        assert!(values.contains(&"153803608808.29"), "{text}");
        assert!(values.contains(&"152841364930.92"), "{text}");
        assert!(!text.contains("153803608808.29152841364930.92"));
    }

    #[test]
    fn invalid_pdf_does_not_become_evidence() {
        assert!(extract(b"%PDF-invalid").is_err());
    }
}
