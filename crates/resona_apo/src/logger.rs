//! Lightweight, Non-Panicking Diagnostic Logger for ResonaAPO
//! Writes events to %TEMP%\ResonaAPO.log (or EqualizerFDCraft log dir)

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

static LOG_MUTEX: Mutex<()> = Mutex::new(());
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn log_path() -> &'static PathBuf {
    LOG_PATH.get_or_init(|| {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let dir = PathBuf::from(local).join("EqualizerFDCraft");
            if std::fs::create_dir_all(&dir).is_ok() {
                return dir.join("ResonaAPO.log");
            }
        }
        std::env::temp_dir().join("ResonaAPO.log")
    })
}

pub fn log(msg: &str) {
    let _lock = match LOG_MUTEX.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let log_line = format!("[ResonaAPO +{}ms] {}\r\n", now % 100_000, msg);

    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = f.write_all(log_line.as_bytes());
        let _ = f.flush();
    }
}
