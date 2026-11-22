use crate::scenario::digest_bytes;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

pub struct BlobStore {
    root: PathBuf,
    publication: RwLock<()>,
}

impl BlobStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("blobs").join("sha256"),
            publication: RwLock::new(()),
        }
    }

    /// Hold from before put through the reference's database commit.
    pub fn publication(&self) -> RwLockReadGuard<'_, ()> {
        self.publication.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn erasure(&self) -> RwLockWriteGuard<'_, ()> {
        self.publication.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn remove(&self, digest: &str) -> Result<()> {
        anyhow::ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid blob digest"
        );
        match fs::remove_file(self.root.join(&digest[..2]).join(&digest[2..])) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("erase task blob"),
        }
    }

    pub fn put_bytes(&self, bytes: &[u8]) -> Result<(String, usize)> {
        let digest = digest_bytes(bytes);
        let dir = self.root.join(&digest[..2]);
        fs::create_dir_all(&dir)?;
        let path = dir.join(&digest[2..]);
        if !path.exists() {
            let tmp = dir.join(format!(".tmp-{}", digest));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &path)?;
        }
        Ok((digest, bytes.len()))
    }

    pub fn put_text(&self, text: &str) -> Result<(String, usize)> {
        self.put_bytes(text.as_bytes())
    }

    pub fn read(&self, digest: &str) -> Result<Vec<u8>> {
        let path = self.root.join(&digest[..2]).join(&digest[2..]);
        fs::read(&path).with_context(|| format!("blob {} not found", digest))
    }
}

pub struct TaskFs {
    pub data_dir: PathBuf,
}

impl TaskFs {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
        }
    }
    pub fn tasks_dir(&self) -> PathBuf {
        self.data_dir.join("tasks")
    }
    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.tasks_dir().join(task_id)
    }
    pub fn prepare_task_dirs(&self, task_id: &str) -> Result<()> {
        for sub in [
            "materials",
            "snapshots",
            "exports",
            "runs",
            "sessions",
            "archive",
        ] {
            fs::create_dir_all(self.task_dir(task_id).join(sub))?;
        }
        Ok(())
    }
    pub fn snapshot_dir(&self, task_id: &str, rel: &str) -> PathBuf {
        self.task_dir(task_id).join(rel)
    }
    pub fn exports_dir(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("exports")
    }
}
