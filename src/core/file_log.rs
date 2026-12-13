// Persistent per-session file log (logs/ next to the exe).
//
// Best-effort only: if the logs folder or the file cannot be
// created (e.g. read-only directory), the program keeps running
// without a file log — at most one line on stderr, no panics,
// no fatal errors. Only std is used (no chrono, no new deps):
// the epoch-seconds -> civil date/time conversion below is
// hand-rolled (Howard Hinnant's civil-from-days algorithm).
//
// One .txt per process session, named with the start time
// (UTC, because std has no local-timezone support):
//   logs/aleja-tool-2026-11-18_15-30-00.txt
// If the name already exists (two sessions in the same second),
// a -2, -3... suffix is added. Every line is appended AND
// flushed as it is produced, so nothing is lost if the program
// is killed; closing just flushes once more.
//
// Two ways to write, sharing the same file:
//   * console: the `clog!` macro (println! + global line), or
//     the global functions directly. The global logger is
//     initialized ONCE in main(), before dispatching to GUI
//     or console.
//   * GUI: GuiApp::log_line funnels every line through
//     write_global_line. The file keeps the full session; the
//     visible output tail is reset when each new job starts.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Split epoch seconds into civil date/time parts (UTC).
/// Returns (year, month, day, hour, minute, second).
fn timestamp_parts(epoch_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (epoch_secs / 86_400) as i64;
    let secs_of_day = epoch_secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = (secs_of_day / 3_600) as u32;
    let minute = ((secs_of_day % 3_600) / 60) as u32;
    let second = (secs_of_day % 60) as u32;
    (year, month, day, hour, minute, second)
}

/// Days since 1970-01-01 -> (year, month, day), proleptic
/// Gregorian calendar (Howard Hinnant's civil_from_days:
/// shift to the civil era starting 0000-03-01, split into
/// 400-year eras, then year-of-era / day-of-year / month).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153; // [0, 11], Mar=0
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Epoch seconds -> "2026-11-18_15-30-00" (file-name stamp, UTC).
pub fn format_timestamp(epoch_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = timestamp_parts(epoch_secs);
    format!("{year:04}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}")
}

/// Epoch seconds -> "2026-11-18 15:30:00" (human-readable, UTC).
pub fn format_display_timestamp(epoch_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = timestamp_parts(epoch_secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Current time as epoch seconds (0 if the clock is before
/// 1970, which cannot happen on a real machine but must not
/// panic here either).
fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Current time as a file-name stamp.
pub fn format_timestamp_now() -> String {
    format_timestamp(now_epoch_secs())
}

/// A single session's log file. Disabled (no file) when the
/// folder/file could not be created; every method then no-ops.
// Log de sesión: la ruta del fichero se conserva como parte del estado.
#[allow(dead_code)]
pub struct FileLog {
    file: Option<File>,
    path: Option<PathBuf>,
}

impl FileLog {
    /// Create the session file in `logs/` next to the running
    /// executable (parent dir of current_exe); if current_exe
    /// fails, fall back to the current working directory.
    pub fn init() -> Self {
        let base = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
            .or_else(|| std::env::current_dir().ok());
        let Some(base) = base else {
            eprintln!("file log disabled: cannot locate the program directory");
            return Self {
                file: None,
                path: None,
            };
        };
        Self::open_in(&base.join("logs"))
    }

    /// Create the session file in the given logs directory
    /// (created if needed). Used by init() and by the tests
    /// (with a temp dir). On any failure the log is disabled
    /// and exactly one line goes to stderr.
    pub fn open_in(logs_dir: &Path) -> Self {
        if let Err(error) = std::fs::create_dir_all(logs_dir) {
            eprintln!(
                "file log disabled: cannot create {}: {error}",
                logs_dir.display()
            );
            return Self {
                file: None,
                path: None,
            };
        }
        let stamp = format_timestamp_now();
        let mut candidate = logs_dir.join(format!("aleja-tool-{stamp}.txt"));
        // Two sessions in the same second: -2, -3...
        let mut suffix = 2u32;
        while candidate.exists() {
            candidate = logs_dir.join(format!("aleja-tool-{stamp}-{suffix}.txt"));
            suffix += 1;
        }
        let mut file = match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(error) => {
                eprintln!(
                    "file log disabled: cannot create {}: {error}",
                    candidate.display()
                );
                return Self {
                    file: None,
                    path: None,
                };
            }
        };
        // The only extra line the file gets beyond what is
        // shown on screen: one session header at the top.
        let header = format!(
            "ALEJA Tool session log, started {} UTC\n",
            format_display_timestamp(now_epoch_secs())
        );
        let _ = file.write_all(header.as_bytes());
        let _ = file.flush();
        Self {
            file: Some(file),
            path: Some(candidate),
        }
    }

    /// Append one line (as shown on screen) and flush at once,
    /// so a crash right after still leaves it in the file.
    /// A line may itself contain newlines (e.g. a multi-line
    /// device-info dump): sensitive device identifiers are
    /// redacted before the content is written.
    pub fn write_line(&mut self, line: &str) {
        if let Some(file) = self.file.as_mut() {
            let sanitized = redact_sensitive_log(line);
            let _ = writeln!(file, "{sanitized}");
            let _ = file.flush();
        }
    }

    /// Flush whatever is pending (called on clean shutdown).
    pub fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }

    /// Path of the session file, if the log is enabled.
    // Ruta del fichero de log: se conserva para la consola/GUI.
    #[allow(dead_code)]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// True when a file is open and lines are being recorded.
    // True si el log está activo: se conserva para la consola/GUI.
    #[allow(dead_code)]
    pub fn is_enabled(&self) -> bool {
        self.file.is_some()
    }
}

/// Redact common device-identity fields from persistent logs.
/// The on-screen log is unchanged; this applies to files that
/// users may later share.
pub fn redact_sensitive_log(log: &str) -> String {
    log.lines()
        .map(|line| {
            let mut line = line.to_string();
            for label in ["imei:", "serial:", "serial=", "serie "] {
                redact_value_after(&mut line, label);
            }
            if line.to_ascii_lowercase().contains("adb ") {
                redact_value_after(&mut line, "-s ");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_value_after(line: &mut String, label: &str) {
    let mut search_from = 0;
    loop {
        let lower = line.to_ascii_lowercase();
        if search_from >= lower.len() {
            return;
        }
        let Some(label_offset) = lower[search_from..].find(label) else {
            return;
        };
        let after_label = search_from + label_offset + label.len();
        let Some(value_offset) = line[after_label..].find(|ch: char| !ch.is_whitespace()) else {
            return;
        };
        let value_start = after_label + value_offset;
        let value_len = line[value_start..]
            .find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | ']' | ',' | ';' | '\'' | '"'))
            .unwrap_or(line.len() - value_start);
        if value_len == 0 {
            return;
        }
        line.replace_range(value_start..value_start + value_len, "[REDACTED]");
        search_from = value_start + "[REDACTED]".len();
    }
}

// ---- Global logger (console + GUI share one file) ----

/// The process-wide logger, initialized once in main().
static FILE_LOG: OnceLock<Mutex<FileLog>> = OnceLock::new();

/// Initialize the global file log (once; later calls no-op).
/// Must be called in main() before dispatching to GUI/console.
pub fn init_global_file_log() {
    let _ = FILE_LOG.set(Mutex::new(FileLog::init()));
}

/// Write one line to the global file log (no-op if it was
/// never initialized or is disabled). Never panics: a
/// poisoned mutex just drops the line. La línea también
/// queda en la cola en memoria (ver global_log_tail): la
/// columna de Salida de la GUI la lee de ahí, sin tocar el
/// archivo.
pub fn write_global_line(line: &str) {
    if let Some(lock) = FILE_LOG.get() {
        if let Ok(mut log) = lock.lock() {
            log.write_line(line);
        }
    }
    let tail = LOG_TAIL.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut tail) = tail.lock() {
        tail.push_back(line.to_string());
        while tail.len() > LOG_TAIL_CAP {
            tail.pop_front();
        }
    }
}

/// Clear only the in-memory output shown in the GUI. The
/// session file remains a complete history.
pub fn clear_global_log_tail() {
    if let Some(lock) = LOG_TAIL.get() {
        if let Ok(mut tail) = lock.lock() {
            tail.clear();
        }
    }
}

/// Cola en memoria de las últimas líneas del registro
/// (capada): la columna de Salida de la GUI muestra esto,
/// no el archivo. Vive aparte del FileLog y puede limpiarse
/// al empezar un trabajo sin perder el registro en disco.
const LOG_TAIL_CAP: usize = 300;
static LOG_TAIL: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

/// Copia de las últimas líneas del registro (hasta
/// LOG_TAIL_CAP), en orden. Vacía si aún no se registró
/// nada en esta sesión.
pub fn global_log_tail() -> Vec<String> {
    match LOG_TAIL.get() {
        Some(lock) => match lock.lock() {
            Ok(tail) => tail.iter().cloned().collect(),
            Err(_) => Vec::new(),
        },
        None => Vec::new(),
    }
}

/// Flush the global file log (clean shutdown).
pub fn flush_global_file_log() {
    if let Some(lock) = FILE_LOG.get() {
        if let Ok(mut log) = lock.lock() {
            log.flush();
        }
    }
}

/// Console log: prints the line to stdout AND appends it to
/// the session file, with exactly the same text. Drop-in
/// replacement for println! in menu.rs / main.rs (same
/// formatting syntax; `clog!()` prints an empty line).
/// `use crate::clog;` where it is used.
#[macro_export]
macro_rules! clog {
    () => {{
        println!();
        $crate::core::file_log::write_global_line("");
    }};
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        println!("{line}");
        $crate::core::file_log::write_global_line(&line);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_for_epoch_zero() {
        assert_eq!(format_timestamp(0), "1970-01-01_00-00-00");
        assert_eq!(format_display_timestamp(0), "1970-01-01 00:00:00");
    }

    #[test]
    fn timestamp_for_known_epochs() {
        // Verified with `date -u -d @<epoch>`.
        assert_eq!(format_timestamp(1_700_000_000), "2023-11-14_22-13-20");
        assert_eq!(format_timestamp(1_704_067_200), "2024-01-01_00-00-00");
        assert_eq!(format_timestamp(1_735_689_600), "2025-01-01_00-00-00");
        assert_eq!(format_timestamp(1_794_960_000), "2026-11-18_00-00-00");
    }

    #[test]
    fn timestamp_handles_leap_days() {
        // 2020-02-29 and 2000-02-29 (divisible by 400: leap).
        assert_eq!(format_timestamp(1_582_934_400), "2020-02-29_00-00-00");
        assert_eq!(format_timestamp(951_782_400), "2000-02-29_00-00-00");
        // 1900-03-01 would follow a non-leap Feb 1900, but the
        // epoch only starts in 1970; 2100-03-01 (non-leap 2100)
        // is in range: 4_107_542_400.
        assert_eq!(format_timestamp(4_107_542_400), "2100-03-01_00-00-00");
    }

    #[test]
    fn timestamp_end_of_day() {
        assert_eq!(format_timestamp(86_399), "1970-01-01_23-59-59");
        assert_eq!(format_timestamp(86_400), "1970-01-02_00-00-00");
    }

    #[test]
    fn civil_from_days_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_722), (2023, 12, 31));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn logger_writes_lines_to_a_file() {
        let dir = std::env::temp_dir().join("aleja-tool-file-log-test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut log = FileLog::open_in(&dir);
        assert!(log.is_enabled());
        let path = log.path().map(|path| path.to_path_buf());
        assert!(path.is_some());
        log.write_line("first line");
        log.write_line("second line");
        log.write_line("imei: 123456789012345");
        log.write_line("serial: TEST_SERIAL");
        log.flush();
        if let Some(path) = path {
            match std::fs::read_to_string(&path) {
                Ok(contents) => {
                    assert!(contents.contains("ALEJA Tool session log, started"));
                    assert!(contents.contains("first line\n"));
                    assert!(contents.contains("second line\n"));
                    assert!(contents.contains("imei: [REDACTED]"));
                    assert!(contents.contains("serial: [REDACTED]"));
                    assert!(!contents.contains("123456789012345"));
                    assert!(!contents.contains("TEST_SERIAL"));
                }
                Err(error) => assert!(false, "log file readable: {error}"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persistent_log_redacts_common_device_identifiers() {
        let redacted = redact_sensitive_log(
            "imei: 354462102486010\nserial: R28M326Z4AB\nADB serial=R28M326Z4AB\nadb -s R28M326Z4AB shell reboot",
        );
        assert!(!redacted.contains("354462102486010"));
        assert!(!redacted.contains("R28M326Z4AB"));
        assert_eq!(redacted.matches("[REDACTED]").count(), 4);
    }

    #[test]
    fn clearing_output_tail_removes_prior_operation_lines() {
        let tail = LOG_TAIL.get_or_init(|| Mutex::new(VecDeque::new()));
        {
            let mut tail = tail.lock().unwrap();
            tail.clear();
            tail.push_back("old operation".to_string());
        }

        assert_eq!(global_log_tail(), vec!["old operation".to_string()]);
        clear_global_log_tail();
        assert!(global_log_tail().is_empty());
    }

    #[test]
    fn redaction_handles_multiple_identifiers_and_unicode_prefixes() {
        let redacted =
            redact_sensitive_log("Información serial: FIRST serial: SECOND\nIMEI: 354462102486010");
        assert!(!redacted.contains("FIRST"));
        assert!(!redacted.contains("SECOND"));
        assert!(!redacted.contains("354462102486010"));
        assert!(redacted.contains("Información serial: [REDACTED]"));
    }

    #[test]
    fn logger_second_file_in_same_second_gets_suffix() {
        let dir = std::env::temp_dir().join("aleja-tool-file-log-test-2");
        let _ = std::fs::remove_dir_all(&dir);
        let first = FileLog::open_in(&dir);
        let second = FileLog::open_in(&dir);
        assert!(first.is_enabled());
        assert!(second.is_enabled());
        let first_path = first.path().map(|path| path.to_path_buf());
        let second_path = second.path().map(|path| path.to_path_buf());
        assert!(first_path.is_some());
        assert!(second_path.is_some());
        if let (Some(first), Some(second)) = (first_path, second_path) {
            assert_ne!(first, second);
            // Same second: the second name is the first name
            // with -2 before .txt; if the clock ticked between
            // the two opens it is just a different timestamp,
            // which is also fine.
            let first_name = first
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let second_name = second
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            if let (Some(first_name), Some(second_name)) = (first_name, second_name) {
                if second_name.starts_with(first_name.trim_end_matches(".txt")) {
                    assert!(
                        second_name.contains("-2.txt"),
                        "second file gets -2 suffix: {second_name}"
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logger_disabled_when_dir_cannot_be_created() {
        // A file where a directory is expected: create_dir_all
        // fails, and the logger must just be disabled.
        let dir = std::env::temp_dir().join("aleja-tool-file-log-test-3");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&dir);
        if std::fs::write(&dir, b"not a directory").is_err() {
            assert!(false, "blocker file writable");
        }
        let log = FileLog::open_in(&dir);
        assert!(!log.is_enabled());
        assert!(log.path().is_none());
        let _ = std::fs::remove_file(&dir);
    }
}
