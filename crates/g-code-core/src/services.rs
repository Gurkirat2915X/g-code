//! Persistent cross-platform background service manager (`service` tool & `/services` UI).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::sync::watch;

const MAX_SERVICE_LOG_LINES: usize = 1000;
static NEXT_SERVICE_GEN: AtomicU64 = AtomicU64::new(1);

/// Lifecycle state of one managed background service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Running,
    Exited(Option<i32>),
    Stopped,
}

impl ServiceStatus {
    pub fn label(self) -> String {
        match self {
            Self::Running => "running".into(),
            Self::Exited(Some(code)) => format!("exited({code})"),
            Self::Exited(None) => "exited".into(),
            Self::Stopped => "stopped".into(),
        }
    }

    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Read-only snapshot rendered in `/services` UI and `service` list output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSnapshot {
    pub name: String,
    pub command: String,
    pub cwd: String,
    pub pid: Option<u32>,
    pub status: ServiceStatus,
    pub uptime_secs: u64,
    pub log_line_count: usize,
}

/// Output returned after starting or restarting a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStartOutcome {
    pub snapshot: ServiceSnapshot,
    pub matched_ready: bool,
    pub initial_logs: Vec<String>,
}

/// Output returned when querying service logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceLogsResult {
    pub snapshot: ServiceSnapshot,
    pub lines: Vec<String>,
}

struct ManagedService {
    name: String,
    generation: u64,
    command: String,
    cwd: PathBuf,
    pid: Option<u32>,
    started_at: Instant,
    status: ServiceStatus,
    logs: VecDeque<String>,
    child: Option<Box<dyn ChildWrapper>>,
    notify_tx: watch::Sender<u64>,
    seq: u64,
}

impl ManagedService {
    fn snapshot(&self) -> ServiceSnapshot {
        ServiceSnapshot {
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: self.cwd.to_string_lossy().to_string(),
            pid: self.pid,
            status: self.status,
            uptime_secs: self.started_at.elapsed().as_secs(),
            log_line_count: self.logs.len(),
        }
    }

    fn refresh_status(&mut self) {
        if let Some(child) = self.child.as_mut()
            && let Ok(Some(exit)) = child.try_wait()
        {
            self.status = ServiceStatus::Exited(exit.code());
            self.child = None;
            self.seq = self.seq.wrapping_add(1);
            let _ = self.notify_tx.send(self.seq);
        }
    }

    fn push_log_line(&mut self, line: String) {
        if self.logs.len() >= MAX_SERVICE_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
        self.seq = self.seq.wrapping_add(1);
        let _ = self.notify_tx.send(self.seq);
    }
}

/// Spawns a shell command wrapped in a Windows Job Object or Unix Process Group for clean tree termination.
pub fn spawn_shell_wrapped(cwd: &Path, command: &str) -> std::io::Result<Box<dyn ChildWrapper>> {
    let (program, flags): (PathBuf, &[&str]) = if cfg!(windows) {
        (
            crate::sysbin::resolve("powershell"),
            &["-NoProfile", "-NonInteractive", "-Command"],
        )
    } else {
        (crate::sysbin::resolve("sh"), &["-c"])
    };

    let mut cmd = CommandWrap::with_new(program, |c| {
        c.args(flags);
        c.arg(command);
        c.current_dir(cwd);
        c.stdin(Stdio::null());
        c.stdout(Stdio::piped());
        c.stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW — prevent child console prompts corrupting the TUI
        crate::sandbox::scrub_secret_env(c, &[]);
    });
    cmd.wrap(KillOnDrop);
    #[cfg(windows)]
    cmd.wrap(JobObject);
    #[cfg(unix)]
    cmd.wrap(ProcessGroup::leader());
    cmd.spawn()
}

/// Thread-safe registry of persistent background services scoped to one session/app instance.
#[derive(Debug, Clone)]
pub struct ServiceManager {
    inner: Arc<Mutex<BTreeMap<String, ManagedService>>>,
    running: Arc<AtomicUsize>,
    _lifecycle: Arc<LifecycleGuard>,
}

#[derive(Debug)]
struct LifecycleGuard {
    inner: Weak<Mutex<BTreeMap<String, ManagedService>>>,
    running: Arc<AtomicUsize>,
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        if let Some(arc) = self.inner.upgrade() {
            stop_all_locked(&arc, &self.running);
        }
    }
}

impl Default for ServiceManager {
    fn default() -> Self {
        let inner = Arc::new(Mutex::new(BTreeMap::new()));
        let running = Arc::new(AtomicUsize::new(0));
        let _lifecycle = Arc::new(LifecycleGuard {
            inner: Arc::downgrade(&inner),
            running: Arc::clone(&running),
        });
        Self {
            inner,
            running,
            _lifecycle,
        }
    }
}

impl std::fmt::Debug for ManagedService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedService")
            .field("name", &self.name)
            .field("pid", &self.pid)
            .field("status", &self.status)
            .finish()
    }
}

impl ServiceManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of services currently in [`ServiceStatus::Running`] (lock-free atomic read).
    pub fn running_count(&self) -> usize {
        self.running.load(Ordering::Relaxed)
    }

    /// Snapshots of all tracked services, refreshing exit status and atomic running count first.
    pub fn snapshots(&self) -> Vec<ServiceSnapshot> {
        let Ok(mut map) = self.inner.lock() else {
            return Vec::new();
        };
        let mut count = 0usize;
        let snaps = map
            .values_mut()
            .map(|svc| {
                svc.refresh_status();
                if svc.status.is_running() {
                    count += 1;
                }
                svc.snapshot()
            })
            .collect();
        self.running.store(count, Ordering::Relaxed);
        snaps
    }

    /// Starts (or replaces) a named background service and waits briefly for readiness or early exit.
    pub async fn start(
        &self,
        raw_name: &str,
        command: &str,
        cwd: &Path,
        ready_pattern: Option<&str>,
        wait_secs: u64,
    ) -> Result<ServiceStartOutcome, String> {
        let name = sanitize_service_name(raw_name)?;
        if command.trim().is_empty() {
            return Err("`command` must not be empty.".into());
        }
        if !cwd.is_dir() {
            return Err(format!(
                "Working directory '{}' does not exist.",
                cwd.display()
            ));
        }

        // Stop any running instance with the same name first so bound ports are released cleanly.
        let _ = self.stop(&name).await;

        let mut child = spawn_shell_wrapped(cwd, command)
            .map_err(|err| format!("Failed to launch service '{name}': {err}"))?;
        let pid = child.id();
        let stdout_pipe = child.stdout().take();
        let stderr_pipe = child.stderr().take();

        let (notify_tx, mut notify_rx) = watch::channel(0u64);
        let gen_id = NEXT_SERVICE_GEN.fetch_add(1, Ordering::Relaxed);
        let svc = ManagedService {
            name: name.clone(),
            generation: gen_id,
            command: command.to_string(),
            cwd: cwd.to_path_buf(),
            pid,
            started_at: Instant::now(),
            status: ServiceStatus::Running,
            logs: VecDeque::new(),
            child: Some(child),
            notify_tx,
            seq: 0,
        };

        {
            let mut map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
            map.insert(name.clone(), svc);
            update_running_count(&map, &self.running);
        }

        tokio::spawn(pump_lines(
            Arc::downgrade(&self.inner),
            name.clone(),
            gen_id,
            stdout_pipe,
            false,
        ));
        tokio::spawn(pump_lines(
            Arc::downgrade(&self.inner),
            name.clone(),
            gen_id,
            stderr_pipe,
            true,
        ));
        tokio::spawn(watch_service_exit(
            Arc::downgrade(&self.inner),
            Arc::clone(&self.running),
            name.clone(),
            gen_id,
        ));

        let wait_limit = Duration::from_secs(wait_secs.min(30));
        let deadline = tokio::time::Instant::now() + wait_limit;
        let ready_needle = ready_pattern
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let mut matched_ready = false;
        let mut checked_seq = 0usize;

        if !wait_limit.is_zero() {
            loop {
                let (is_done, has_ready) = {
                    let mut map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
                    if let Some(svc) = map.get_mut(&name) {
                        svc.refresh_status();
                        let ready = ready_needle.as_ref().is_some_and(|needle| {
                            let len = svc.logs.len();
                            let start_idx = checked_seq.min(len);
                            let found = svc
                                .logs
                                .iter()
                                .skip(start_idx)
                                .any(|l| contains_ignore_ascii_or_unicode(l, needle));
                            checked_seq = len;
                            found
                        });
                        (!svc.status.is_running(), ready)
                    } else {
                        (true, false)
                    }
                };

                if has_ready {
                    matched_ready = true;
                    break;
                }
                if is_done {
                    break;
                }

                let now = tokio::time::Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline - now;
                if tokio::time::timeout(remaining, notify_rx.changed())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }

        let mut map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
        let svc = map
            .get_mut(&name)
            .ok_or_else(|| format!("Service '{name}' disappeared unexpectedly."))?;
        svc.refresh_status();
        let initial_logs: Vec<String> = svc
            .logs
            .iter()
            .rev()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        Ok(ServiceStartOutcome {
            snapshot: svc.snapshot(),
            matched_ready,
            initial_logs,
        })
    }

    /// Terminates a service's full process tree cleanly.
    pub async fn stop(&self, raw_name: &str) -> Result<ServiceSnapshot, String> {
        let name = sanitize_service_name(raw_name)?;
        let taken_child = {
            let mut map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
            let svc = map
                .get_mut(&name)
                .ok_or_else(|| format!("No service named '{name}'."))?;
            svc.refresh_status();
            let c = svc.child.take();
            if c.is_some() || svc.status.is_running() {
                svc.status = ServiceStatus::Stopped;
                svc.seq = svc.seq.wrapping_add(1);
                let _ = svc.notify_tx.send(svc.seq);
            }
            update_running_count(&map, &self.running);
            c
        };

        if let Some(mut child) = taken_child {
            let _ = std::pin::Pin::from(child.kill()).await;
        }

        let map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
        Ok(map
            .get(&name)
            .ok_or_else(|| format!("No service named '{name}'."))?
            .snapshot())
    }

    /// Stops an existing service (releasing its port) and relaunches it.
    pub async fn restart(
        &self,
        raw_name: &str,
        override_cmd: Option<&str>,
        override_cwd: Option<&Path>,
        ready_pattern: Option<&str>,
        wait_secs: u64,
    ) -> Result<ServiceStartOutcome, String> {
        let name = sanitize_service_name(raw_name)?;
        let (prev_cmd, prev_cwd) = {
            let map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
            let svc = map
                .get(&name)
                .ok_or_else(|| format!("No service named '{name}' to restart."))?;
            (svc.command.clone(), svc.cwd.clone())
        };
        let command = override_cmd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&prev_cmd)
            .to_string();
        let cwd = override_cwd.unwrap_or(&prev_cwd).to_path_buf();
        self.start(&name, &command, &cwd, ready_pattern, wait_secs)
            .await
    }

    /// Reads status and bounded tail logs (optionally substring-filtered) for `raw_name`.
    pub fn logs(
        &self,
        raw_name: &str,
        tail_lines: usize,
        filter: Option<&str>,
    ) -> Result<ServiceLogsResult, String> {
        let name = sanitize_service_name(raw_name)?;
        let mut map = self.inner.lock().map_err(|_| "Service lock poisoned")?;
        let svc = map
            .get_mut(&name)
            .ok_or_else(|| format!("No service named '{name}'."))?;
        svc.refresh_status();

        let cap = tail_lines.clamp(1, 200);
        let needle = filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let lines: Vec<String> = match needle {
            None => {
                let skip = svc.logs.len().saturating_sub(cap);
                svc.logs.iter().skip(skip).cloned().collect()
            }
            Some(ref n) => {
                let mut rev: Vec<String> = svc
                    .logs
                    .iter()
                    .rev()
                    .filter(|line| contains_ignore_ascii_or_unicode(line, n))
                    .take(cap)
                    .cloned()
                    .collect();
                rev.reverse();
                rev
            }
        };

        Ok(ServiceLogsResult {
            snapshot: svc.snapshot(),
            lines,
        })
    }

    /// Synchronously kills and drops all managed children cleanly on exit.
    pub fn stop_all_sync(&self) {
        stop_all_locked(&self.inner, &self.running);
    }
}

fn update_running_count(map: &BTreeMap<String, ManagedService>, running: &AtomicUsize) {
    let count = map.values().filter(|s| s.status.is_running()).count();
    running.store(count, Ordering::Relaxed);
}

fn stop_all_locked(inner: &Mutex<BTreeMap<String, ManagedService>>, running: &AtomicUsize) {
    let Ok(mut map) = inner.lock() else {
        return;
    };
    for svc in map.values_mut() {
        if let Some(mut child) = svc.child.take() {
            let _ = child.start_kill();
            svc.status = ServiceStatus::Stopped;
        }
    }
    running.store(0, Ordering::Relaxed);
}

fn contains_ignore_ascii_or_unicode(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
}

async fn pump_lines<R: AsyncRead + Unpin>(
    weak_inner: Weak<Mutex<BTreeMap<String, ManagedService>>>,
    name: String,
    gen_id: u64,
    pipe: Option<R>,
    is_stderr: bool,
) {
    let Some(reader) = pipe else {
        return;
    };
    let mut reader = BufReader::new(reader);
    let mut raw_buf: Vec<u8> = Vec::with_capacity(256);
    const MAX_LINE_BYTES: usize = 64 * 1024;
    const READ_CHUNK: usize = 8 * 1024;
    let mut chunk = [0u8; READ_CHUNK];

    let push_line = |raw_buf: &mut Vec<u8>| -> bool {
        while matches!(raw_buf.last(), Some(b'\n' | b'\r')) {
            raw_buf.pop();
        }
        let line = String::from_utf8_lossy(raw_buf).into_owned();
        raw_buf.clear();

        let formatted = if is_stderr {
            format!("[stderr] {line}")
        } else {
            line
        };
        let Some(inner) = weak_inner.upgrade() else {
            return false;
        };
        let Ok(mut map) = inner.lock() else {
            return false;
        };
        let Some(svc) = map.get_mut(&name) else {
            return false;
        };
        if svc.generation != gen_id {
            return false;
        }
        svc.push_log_line(formatted);
        true
    };

    // Chunked reads with a hard per-line cap: `read_until(b'\n')` would buffer a whole
    // unterminated line (however large) before the 64 KiB truncation ever runs.
    'pump: loop {
        let n = match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        for &b in &chunk[..n] {
            if b == b'\n' {
                if !push_line(&mut raw_buf) {
                    break 'pump;
                }
            } else if raw_buf.len() < MAX_LINE_BYTES {
                raw_buf.push(b);
            }
        }
    }
    // Emit a final unterminated line at EOF (mirrors read_until's last non-empty read).
    if !raw_buf.is_empty() {
        let _ = push_line(&mut raw_buf);
    }

    if let Some(inner) = weak_inner.upgrade()
        && let Ok(mut map) = inner.lock()
        && let Some(svc) = map.get_mut(&name)
        && svc.generation == gen_id
    {
        svc.refresh_status();
    }
}

async fn watch_service_exit(
    weak_inner: Weak<Mutex<BTreeMap<String, ManagedService>>>,
    running: Arc<AtomicUsize>,
    name: String,
    gen_id: u64,
) {
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let Some(inner) = weak_inner.upgrade() else {
            break;
        };
        let keep_watching = {
            let Ok(mut map) = inner.lock() else {
                return;
            };
            let Some(svc) = map.get_mut(&name) else {
                return;
            };
            if svc.generation != gen_id {
                return;
            }
            svc.refresh_status();
            let alive = svc.status.is_running() && svc.child.is_some();
            update_running_count(&map, &running);
            alive
        };
        if !keep_watching {
            break;
        }
    }
}

fn sanitize_service_name(raw: &str) -> Result<String, String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return Err("Service `name` must not be empty.".into());
    }
    if clean.len() > 32
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Service `name` must be 1-32 chars of letters, digits, '-' or '_'.".into());
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("g_code_svc_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn starts_tails_restarts_and_stops_service_cleanly() {
        let root = temp_dir("lifecycle");
        let mgr = ServiceManager::new();

        let cmd = if cfg!(windows) {
            "Write-Output 'READY:5173'; Start-Sleep -Seconds 20"
        } else {
            "echo READY:5173; sleep 20"
        };

        let started = mgr
            .start("dev", cmd, &root, Some("ready:5173"), 5)
            .await
            .expect("service starts");
        assert!(started.snapshot.status.is_running());
        assert!(started.matched_ready);
        assert!(
            started
                .initial_logs
                .iter()
                .any(|l| l.contains("READY:5173"))
        );
        assert_eq!(mgr.running_count(), 1);

        let logs = mgr.logs("dev", 10, Some("READY")).expect("reads logs");
        assert_eq!(logs.lines.len(), 1);

        let restarted = mgr
            .restart("dev", None, None, Some("READY:5173"), 5)
            .await
            .expect("restarts cleanly");
        assert!(restarted.snapshot.status.is_running());
        assert_eq!(mgr.running_count(), 1);

        let stopped = mgr.stop("dev").await.expect("stops cleanly");
        assert_eq!(stopped.status, ServiceStatus::Stopped);
        assert_eq!(mgr.running_count(), 0);

        let _ = fs::remove_dir_all(&root);
    }
}
