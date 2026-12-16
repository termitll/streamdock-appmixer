use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tracing_appender::rolling::{self, RollingFileAppender};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Default value for raw WebSocket logging in production builds.
/// Set `DEBUG_RAW_WS=1` to dump every raw WebSocket frame.
const DEFAULT_DEBUG_RAW_WS: bool = false;

#[derive(Debug, Clone)]
pub struct LoggingConfig {
    pub log_file: PathBuf,
    pub debug_raw_ws: bool,
}

/// Thread-safe writer wrapper around `RollingFileAppender` that flushes each write
/// so diagnostic logs survive abrupt process termination by the host.
struct ImmediateFlushWriter {
    inner: Mutex<RollingFileAppender>,
}

struct LockedFlushWriter<'a> {
    guard: std::sync::MutexGuard<'a, RollingFileAppender>,
}

impl Write for LockedFlushWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.guard.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.guard.flush()
    }
}

impl Drop for LockedFlushWriter<'_> {
    fn drop(&mut self) {
        let _ = self.guard.flush();
    }
}

impl<'a> MakeWriter<'a> for ImmediateFlushWriter {
    type Writer = LockedFlushWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        LockedFlushWriter { guard }
    }
}

pub fn resolve_log_dir() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(parent) = exe_path.parent()
    {
        return parent.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn parse_env_bool(name: &str) -> Option<bool> {
    let val = std::env::var(name).ok()?;
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn init_logging(log_dir: &Path, also_stderr: bool) -> Result<LoggingConfig, String> {
    let file_appender = rolling::never(log_dir, "plugin.log");
    let writer = ImmediateFlushWriter {
        inner: Mutex::new(file_appender),
    };

    let debug_raw_ws = parse_env_bool("DEBUG_RAW_WS").unwrap_or(DEFAULT_DEBUG_RAW_WS);

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if debug_raw_ws {
            EnvFilter::new("debug")
        } else {
            EnvFilter::new("info")
        }
    });

    if also_stderr {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;

        let file_layer = tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .with_target(true)
            .with_thread_names(true);

        let stderr_layer = tracing_subscriber::fmt::layer()
            .with_writer(io::stderr)
            .with_ansi(false)
            .with_target(true);

        tracing_subscriber::registry()
            .with(env_filter)
            .with(file_layer)
            .with(stderr_layer)
            .try_init()
            .map_err(|e| format!("failed to initialize tracing subscriber: {e}"))?;
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_writer(writer)
            .with_ansi(false)
            .with_target(true)
            .with_thread_names(true)
            .try_init()
            .map_err(|e| format!("failed to initialize tracing subscriber: {e}"))?;
    }

    Ok(LoggingConfig {
        log_file: log_dir.join("plugin.log"),
        debug_raw_ws,
    })
}
