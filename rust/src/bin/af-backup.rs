//! AF data-directory backup and restore drill.
//!
//! Usage:
//!   af-backup backup [--data-dir=var] [--out=backups/af-<ts>]
//!   af-backup verify --backup=backups/af-<ts>
//!
//! `backup` takes a consistent SQLite snapshot (never copies the live main
//! file), copies the immutable blob store and task directories, then verifies
//! integrity, foreign keys and blob references before writing a manifest.
//!
//! `verify` re-checks a backup directory in isolation: integrity, foreign
//! keys, digest links and manifest consistency.

use anyhow::{bail, Context, Result};
use rusqlite::backup::Backup;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    match command {
        "backup" => run_backup(&args[1..]),
        "verify" => run_verify(&args[1..]),
        "--help" | "-h" | "" => {
            println!(
                "af-backup — AF data directory backup / restore drill\n\n\
                 Usage:\n  \
                 af-backup backup [--data-dir=<dir>] [--out=<dir>]\n  \
                 af-backup verify --backup=<dir>"
            );
            Ok(())
        }
        other => bail!("unknown command: {other} (expected backup|verify)"),
    }
}

fn parse_args(args: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < args.len() {
        let arg = args[idx].trim_start_matches("--").to_string();
        idx += 1;
        match arg.split_once('=') {
            Some((k, v)) => out.push((k.to_string(), v.to_string())),
            None => {
                // `--key value` form
                let value = args
                    .get(idx)
                    .filter(|next| !next.starts_with("--"))
                    .cloned()
                    .unwrap_or_else(|| "true".to_string());
                if value != "true" {
                    idx += 1;
                }
                out.push((arg, value));
            }
        }
    }
    Ok(out)
}

fn arg_value<'a>(args: &'a [(String, String)], key: &str) -> Option<&'a str> {
    args.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

/// Blob layout: `<dir>/blobs/sha256/<first 2 hex chars>/<remaining digest>`.
fn blob_path(dir: &Path, digest: &str) -> PathBuf {
    dir.join("blobs")
        .join("sha256")
        .join(&digest[..2])
        .join(&digest[2..])
}

fn copy_tree(from: &Path, to: &Path) -> Result<usize> {
    if !from.exists() {
        return Ok(0);
    }
    fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    let mut count = 0usize;
    for entry in fs::read_dir(from).with_context(|| format!("read dir {}", from.display()))? {
        let entry = entry?;
        let abs_from = entry.path();
        let abs_to = to.join(entry.file_name());
        let meta = entry.metadata()?;
        if meta.is_dir() {
            count += copy_tree(&abs_from, &abs_to)?;
        } else if meta.is_file() {
            fs::copy(&abs_from, &abs_to)
                .with_context(|| format!("copy {} -> {}", abs_from.display(), abs_to.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

fn count_rows(conn: &Connection, table: &str) -> Result<i64> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    conn.query_row(&sql, [], |row| row.get::<_, i64>(0))
        .with_context(|| format!("count {table}"))
}

fn run_backup(args: &[String]) -> Result<()> {
    let args = parse_args(args)?;
    let data_dir = PathBuf::from(arg_value(&args, "data-dir").unwrap_or("var"));
    let stamp = chrono::Utc::now()
        .format("%Y-%m-%dT%H-%M-%S%.3fZ")
        .to_string();
    let out_dir = match arg_value(&args, "out") {
        Some(out) => PathBuf::from(out),
        None => PathBuf::from("backups").join(format!("af-{stamp}")),
    };

    let live_db = data_dir.join("db").join("af.sqlite");
    if !live_db.exists() {
        bail!("database not found: {}", live_db.display());
    }
    fs::create_dir_all(&out_dir).with_context(|| format!("create {}", out_dir.display()))?;

    // Consistent snapshot through the SQLite online backup API.
    let snapshot_path = out_dir.join("af.sqlite");
    {
        let src = Connection::open_with_flags(&live_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("open {}", live_db.display()))?;
        let mut dst = Connection::open(&snapshot_path)
            .with_context(|| format!("create {}", snapshot_path.display()))?;
        let backup = Backup::new(&src, &mut dst).context("sqlite backup")?;
        backup
            .run_to_completion(64, std::time::Duration::from_millis(0), None)
            .context("sqlite backup run")?;
    }

    let copied = json!({
        "blobs": copy_tree(&data_dir.join("blobs").join("sha256"), &out_dir.join("blobs").join("sha256"))?,
        "tasks": copy_tree(&data_dir.join("tasks"), &out_dir.join("tasks"))?,
        "sessions": copy_tree(&data_dir.join("sessions"), &out_dir.join("sessions"))?,
        "runs": copy_tree(&data_dir.join("runs"), &out_dir.join("runs"))?,
    });

    let conn =
        Connection::open_with_flags(&snapshot_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    let fk_violations = conn
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(1))
        .optional()?;
    let stats = json!({
        "tasks": count_rows(&conn, "tasks")?,
        "executions": count_rows(&conn, "executions")?,
        "auditEvents": count_rows(&conn, "audit_events")?,
        "artifacts": count_rows(&conn, "artifact_versions")?,
        "archives": count_rows(&conn, "archives")?,
    });
    let mut stmt = conn.prepare("SELECT blob_digest FROM artifact_versions")?;
    let digests: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    drop(conn);

    let mut missing = 0usize;
    for digest in &digests {
        let file = blob_path(&out_dir, digest);
        if !file.exists() {
            missing += 1;
        }
    }
    if integrity != "ok" {
        bail!("backup integrity_check failed: {integrity}");
    }
    if fk_violations.is_some() {
        bail!("backup foreign_key_check failed");
    }
    if missing > 0 {
        bail!("backup is missing {missing} referenced blobs");
    }

    let manifest = json!({
        "createdAt": chrono::Utc::now().to_rfc3339(),
        "sourceDataDir": data_dir.display().to_string(),
        "dbSha256": sha256_file(&snapshot_path)?,
        "stats": stats,
        "copiedFiles": copied,
        "blobCount": digests.len(),
        "integrity": integrity,
    });
    fs::write(
        out_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&manifest)?);
    Ok(())
}

fn run_verify(args: &[String]) -> Result<()> {
    let args = parse_args(args)?;
    let backup_dir = PathBuf::from(
        arg_value(&args, "backup").context("usage: af-backup verify --backup=<dir>")?,
    );
    let db_path = backup_dir.join("af.sqlite");
    if !db_path.exists() {
        bail!("missing {}", db_path.display());
    }

    let conn = Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    let fk_violations = conn
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(1))
        .optional()?;
    let stats = json!({
        "tasks": count_rows(&conn, "tasks")?,
        "auditEvents": count_rows(&conn, "audit_events")?,
        "textArtifacts": count_rows(&conn, "artifact_versions")?,
        "archives": count_rows(&conn, "archives")?,
        "confirmedFindings": conn.query_row(
            "SELECT COUNT(*) FROM findings WHERE state='CONFIRMED'",
            [],
            |row| row.get::<_, i64>(0),
        )?,
    });
    let mut stmt = conn.prepare("SELECT id, kind, name, blob_digest FROM artifact_versions")?;
    let versions: Vec<(String, String, String, String)> = stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut stmt = conn.prepare("SELECT id, manifest_digest FROM archives")?;
    let archives: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    drop(conn);

    let blob_root = backup_dir.join("blobs").join("sha256");
    let mut missing: Vec<String> = Vec::new();
    let mut mismatched: Vec<String> = Vec::new();
    for (id, _kind, _name, digest) in &versions {
        let file = blob_root.join(&digest[..2]).join(&digest[2..]);
        if !file.exists() {
            missing.push(id.clone());
            continue;
        }
        if sha256_file(&file)? != *digest {
            mismatched.push(id.clone());
        }
    }
    for (id, manifest_digest) in &archives {
        let file = blob_root
            .join(&manifest_digest[..2])
            .join(&manifest_digest[2..]);
        if !file.exists() {
            missing.push(format!("manifest:{id}"));
        }
    }
    if let Some(manifest_path) = backup_dir
        .join("manifest.json")
        .exists()
        .then(|| backup_dir.join("manifest.json"))
    {
        let text = fs::read_to_string(&manifest_path)?;
        let manifest: serde_json::Value = serde_json::from_str(&text)?;
        if let Some(expected) = manifest.get("dbSha256").and_then(|v| v.as_str()) {
            if expected != sha256_file(&db_path)? {
                mismatched.push("af.sqlite".into());
            }
        }
    }

    let ok =
        integrity == "ok" && fk_violations.is_none() && missing.is_empty() && mismatched.is_empty();
    let report = json!({
        "ok": ok,
        "backup": backup_dir.display().to_string(),
        "integrity": integrity,
        "foreignKeyViolations": fk_violations.is_some(),
        "stats": stats,
        "missingBlobs": missing,
        "mismatchedBlobs": mismatched,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !ok {
        bail!("backup verification failed");
    }
    Ok(())
}
