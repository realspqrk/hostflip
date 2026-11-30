//! Agent log: one line per event to stderr and to a size-rotated file
//! (`hostflip.log`, rotated at 1 MiB to `.1` .. `.3`). Timestamps are UTC.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::engine::Level;

const MAX_BYTES: u64 = 1 << 20;
const KEEP: usize = 3;

#[derive(Clone)]
pub struct Log {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    file: Option<Rotating>,
    verbose: bool,
}

struct Rotating {
    path: PathBuf,
    file: File,
    size: u64,
    max: u64,
}

impl Rotating {
    fn open(path: &Path, max: u64) -> std::io::Result<Rotating> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Rotating {
            path: path.to_path_buf(),
            file,
            size,
            max,
        })
    }

    fn rotated(&self, n: usize) -> PathBuf {
        let mut p = self.path.clone().into_os_string();
        p.push(format!(".{n}"));
        PathBuf::from(p)
    }

    fn write(&mut self, line: &str) -> std::io::Result<()> {
        if self.size > 0 && self.size + line.len() as u64 > self.max {
            for n in (1..KEEP).rev() {
                let _ = fs::rename(self.rotated(n), self.rotated(n + 1));
            }
            fs::rename(&self.path, self.rotated(1))?;
            *self = Rotating::open(&self.path, self.max)?;
        }
        self.file.write_all(line.as_bytes())?;
        self.size += line.len() as u64;
        Ok(())
    }
}

impl Log {
    /// `path`: log file (parent created); `None` = stderr only.
    pub fn new(path: Option<&Path>, verbose: bool) -> Result<Log> {
        let file = match path {
            Some(p) => {
                if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
                }
                Some(
                    Rotating::open(p, MAX_BYTES)
                        .with_context(|| format!("open {}", p.display()))?,
                )
            }
            None => None,
        };
        Ok(Log {
            inner: Arc::new(Mutex::new(Inner { file, verbose })),
        })
    }

    pub fn line(&self, level: Level, msg: &str) {
        let Ok(mut g) = self.inner.lock() else { return };
        if level == Level::Debug && !g.verbose {
            return;
        }
        let tag = match level {
            Level::Debug => "DEBUG",
            Level::Info => "INFO ",
            Level::Warn => "WARN ",
        };
        let line = format!("{} {tag} {msg}\n", utc_now());
        eprint!("{line}");
        if let Some(f) = g.file.as_mut()
            && let Err(e) = f.write(&line)
        {
            eprintln!("log file: {e}; continuing on stderr only");
            g.file = None;
        }
    }

    pub fn info(&self, msg: &str) {
        self.line(Level::Info, msg);
    }

    pub fn warn(&self, msg: &str) {
        self.line(Level::Warn, msg);
    }

    pub fn debug(&self, msg: &str) {
        self.line(Level::Debug, msg);
    }
}

fn utc_now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    utc(d.as_secs(), d.subsec_millis())
}

fn utc(secs: u64, ms: u32) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (H. Hinnant).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(utc(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc(951_782_400, 5), "2000-02-29T00:00:00.005Z");
        assert_eq!(utc(1_796_041_845, 123), "2026-11-30T12:30:45.123Z");
    }

    #[test]
    fn rotates_by_size() {
        let dir = std::env::temp_dir().join(format!("hostflip-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hostflip.log");
        let mut r = Rotating::open(&path, 100).unwrap();
        for i in 0..20 {
            r.write(&format!("line {i:02} .........................\n"))
                .unwrap();
        }
        let len = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        assert!(len(&path) <= 100);
        for n in 1..=KEEP {
            assert!(len(&r.rotated(n)) > 0, "rotated .{n} exists");
        }
        assert!(!r.rotated(KEEP + 1).exists());
        let last = fs::read_to_string(&path).unwrap();
        assert!(last.contains("line 19"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
