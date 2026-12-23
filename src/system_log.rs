//! Per-user operational history. Only the unprivileged client writes this file.
//! This history is independent of DNS query capture and the recovery journal.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 500;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemLog {
    pub timestamp_ms: u64,
    pub level: String,
    pub source: String,
    pub message: String,
}

impl SystemLog {
    pub(crate) fn new(level: &str, source: &str, message: impl AsRef<str>) -> Self {
        Self {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            level: level.into(),
            source: source.into(),
            message: message
                .as_ref()
                .chars()
                .filter(|c| !c.is_control())
                .take(1024)
                .collect(),
        }
    }
}

pub(crate) struct History(PathBuf);
impl History {
    pub(crate) fn new(dir: &Path, sandbox: bool) -> Self {
        Self(dir.join(if sandbox {
            "sandbox-events.json"
        } else {
            "system-events.json"
        }))
    }
    pub(crate) fn read(&self) -> Result<Vec<SystemLog>> {
        match fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("系统日志文件格式错误"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).context("无法读取系统日志"),
        }
    }
    fn write(&self, events: &[SystemLog]) -> Result<()> {
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.with_extension("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock).context("系统日志正忙")?;
        let mut rows = events.iter().rev().take(LIMIT).cloned().collect::<Vec<_>>();
        if !events.is_empty() {
            rows.extend(self.read()?.into_iter().take(LIMIT - rows.len()));
        }
        crate::files::atomic_write(&self.0, &serde_json::to_vec(&rows)?)
    }
    pub(crate) fn clear(&self) -> Result<()> {
        self.write(&[])
    }
    pub(crate) fn append(&self, events: &[SystemLog]) {
        // Never retry a DNS mutation just because diagnostic output failed.
        if !events.is_empty()
            && let Err(error) = self.write(events)
        {
            eprintln!("系统日志写入失败，{error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newest_first_bounded_and_isolated() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let history = History::new(tmp.path(), true);
        let events = (0..520)
            .map(|n| SystemLog::new("信息", "测试", n.to_string()))
            .collect::<Vec<_>>();
        history.append(&events[..300]);
        history.append(&events[300..]);
        let rows = history.read()?;
        assert_eq!(rows.len(), 500);
        assert_eq!(rows[0].message, "519");
        assert_eq!(rows[499].message, "20");
        assert!(History::new(tmp.path(), false).read()?.is_empty());
        history.clear()?;
        assert!(history.read()?.is_empty());
        Ok(())
    }
}
