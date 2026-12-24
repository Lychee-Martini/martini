use crate::error::MartiniError;
use clap::Args;
use serde::Serialize;
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Args, Debug, Clone)]
pub struct AwakeArgs {
    /// Keep the system awake for a fixed duration (e.g. 30s, 15m, 2h, 1h30m)
    #[arg(short, long, value_name = "DURATION", conflicts_with = "command")]
    pub duration: Option<String>,

    /// Run a command and keep the system awake until it exits
    #[arg(last = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

#[derive(Serialize, Debug)]
struct AwakeReport {
    status: &'static str,
    reason: &'static str,
    elapsed_secs: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    command_exit_code: Option<i32>,
}

/// Parses a human-readable duration string like `"30s"`, `"15m"`, `"2h"`, or `"1h30m"`.
pub fn parse_duration(input: &str) -> Result<Duration, MartiniError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(MartiniError::InvalidInputData {
            reason: "Duration cannot be empty".to_string(),
        });
    }

    let mut total_secs: u64 = 0;
    let mut num_buf = String::new();

    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }

        if ch.is_whitespace() {
            continue;
        }

        if num_buf.is_empty() {
            return Err(MartiniError::InvalidInputData {
                reason: format!("Invalid duration '{trimmed}': expected number before '{ch}'"),
            });
        }

        let value: u64 = num_buf
            .parse()
            .map_err(|_| MartiniError::InvalidInputData {
                reason: format!("Duration value out of range in '{trimmed}'"),
            })?;
        num_buf.clear();

        let multiplier = match ch.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => {
                return Err(MartiniError::InvalidInputData {
                    reason: format!("Unknown duration unit '{ch}' in '{trimmed}' (use s, m, h)"),
                });
            }
        };

        let add_secs =
            value
                .checked_mul(multiplier)
                .ok_or_else(|| MartiniError::InvalidInputData {
                    reason: format!("Duration overflow in '{trimmed}'"),
                })?;

        total_secs =
            total_secs
                .checked_add(add_secs)
                .ok_or_else(|| MartiniError::InvalidInputData {
                    reason: format!("Duration overflow in '{trimmed}'"),
                })?;
    }

    if !num_buf.is_empty() {
        return Err(MartiniError::InvalidInputData {
            reason: format!("Missing duration unit for '{num_buf}' in '{trimmed}' (use s, m, h)"),
        });
    }

    if total_secs == 0 {
        return Err(MartiniError::InvalidInputData {
            reason: "Duration must be greater than 0".to_string(),
        });
    }

    Ok(Duration::from_secs(total_secs))
}

/// RAII guard that prevents system idle sleep while allowing the display to turn off.
pub struct AwakeGuard {
    #[cfg(target_os = "windows")]
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(target_os = "windows")]
    handle: Option<std::thread::JoinHandle<()>>,

    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,

    #[cfg(target_os = "linux")]
    stdin: Option<std::process::ChildStdin>,
    #[cfg(target_os = "linux")]
    child: Option<std::process::Child>,
}

impl AwakeGuard {
    /// Acquires the OS keep-awake assertion (prevents idle sleep, allows display off).
    pub fn acquire() -> Result<Self, MartiniError> {
        #[cfg(target_os = "windows")]
        {
            Self::acquire_windows()
        }

        #[cfg(target_os = "macos")]
        {
            Self::acquire_macos()
        }

        #[cfg(target_os = "linux")]
        {
            Self::acquire_linux()
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Err(MartiniError::AwakeError {
                reason: "Keep-awake is not supported on this operating system".to_string(),
            })
        }
    }

    #[cfg(target_os = "windows")]
    fn acquire_windows() -> Result<Self, MartiniError> {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

        unsafe extern "system" {
            fn SetThreadExecutionState(es_flags: u32) -> u32;
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), MartiniError>>();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

        let handle = std::thread::Builder::new()
            .name("martini-awake".to_string())
            .spawn(move || {
                // SAFETY: SetThreadExecutionState is a thread-affine Win32 API in kernel32.dll.
                let prev = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                if prev == 0 {
                    let _ = ready_tx.send(Err(MartiniError::AwakeError {
                        reason: "SetThreadExecutionState failed to enable keep-awake".to_string(),
                    }));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv();
                // SAFETY: Reset execution state on the same thread before exiting.
                unsafe {
                    SetThreadExecutionState(ES_CONTINUOUS);
                }
            })
            .map_err(|e| MartiniError::AwakeError {
                reason: format!("Failed to spawn keep-awake thread: {e}"),
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_tx: Some(stop_tx),
                handle: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(MartiniError::AwakeError {
                    reason: "Keep-awake thread exited unexpectedly".to_string(),
                })
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn acquire_macos() -> Result<Self, MartiniError> {
        use std::process::Stdio;
        let pid = std::process::id().to_string();
        let child = Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MartiniError::AwakeError {
                reason: format!("Failed to launch /usr/bin/caffeinate: {e}"),
            })?;
        Ok(Self { child: Some(child) })
    }

    #[cfg(target_os = "linux")]
    fn acquire_linux() -> Result<Self, MartiniError> {
        use std::io::Read;
        use std::process::Stdio;

        let mut child = Command::new("systemd-inhibit")
            .args([
                "--what=idle",
                "--who=martini",
                "--why=Martini keep-awake",
                "--mode=block",
                "sh",
                "-c",
                "read _",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MartiniError::AwakeError {
                reason: format!(
                    "Failed to launch systemd-inhibit (systemd is required on Linux): {e}"
                ),
            })?;

        std::thread::sleep(Duration::from_millis(50));
        if let Some(status) = child.try_wait().map_err(|e| MartiniError::AwakeError {
            reason: format!("Failed to check systemd-inhibit status: {e}"),
        })? {
            let mut stderr_buf = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut stderr_buf);
            }
            let detail = stderr_buf.trim();
            return Err(MartiniError::AwakeError {
                reason: if detail.is_empty() {
                    format!("systemd-inhibit exited immediately with status {status}")
                } else {
                    format!("systemd-inhibit failed: {detail}")
                },
            });
        }

        let stdin = child.stdin.take();
        Ok(Self {
            stdin,
            child: Some(child),
        })
    }
}

impl Drop for AwakeGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.stop_tx.take();
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        #[cfg(target_os = "linux")]
        {
            self.stdin.take();
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static HANDLER_ONCE: Once = Once::new();

fn install_interrupt_handler() -> &'static AtomicBool {
    INTERRUPTED.store(false, Ordering::SeqCst);
    HANDLER_ONCE.call_once(|| {
        #[cfg(target_os = "windows")]
        {
            const CTRL_C_EVENT: u32 = 0;
            const CTRL_BREAK_EVENT: u32 = 1;
            const CTRL_CLOSE_EVENT: u32 = 2;

            unsafe extern "system" {
                fn SetConsoleCtrlHandler(
                    handler: Option<unsafe extern "system" fn(u32) -> i32>,
                    add: i32,
                ) -> i32;
            }

            unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> i32 {
                if matches!(
                    ctrl_type,
                    CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT
                ) {
                    INTERRUPTED.store(true, Ordering::SeqCst);
                    1
                } else {
                    0
                }
            }

            // SAFETY: Registers a static process-wide console control handler.
            unsafe {
                SetConsoleCtrlHandler(Some(ctrl_handler), 1);
            }
        }

        #[cfg(unix)]
        {
            const SIGINT: i32 = 2;
            const SIGTERM: i32 = 15;

            unsafe extern "C" {
                fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
            }

            extern "C" fn sig_handler(_sig: i32) {
                INTERRUPTED.store(true, Ordering::SeqCst);
            }

            // SAFETY: Registers an async-signal-safe AtomicBool flag handler for SIGINT/SIGTERM.
            unsafe {
                signal(SIGINT, sig_handler);
                signal(SIGTERM, sig_handler);
            }
        }
    });
    &INTERRUPTED
}

pub fn run_awake(args: &AwakeArgs, quiet: bool, json: bool) -> Result<i32, MartiniError> {
    let target_duration = args.duration.as_deref().map(parse_duration).transpose()?;

    let guard = AwakeGuard::acquire()?;
    let interrupted = install_interrupt_handler();
    let started = Instant::now();

    if !quiet && !json {
        if !args.command.is_empty() {
            println!(
                "Keep-awake active (display may turn off, system sleep prevented). Running: {}",
                args.command.join(" ")
            );
        } else if let Some(dur) = target_duration {
            println!(
                "Keep-awake active for {}s (display may turn off, system sleep prevented). Press Ctrl+C to stop.",
                dur.as_secs()
            );
        } else {
            println!(
                "Keep-awake active (display may turn off, system sleep prevented). Press Ctrl+C to stop."
            );
        }
    }

    let (reason, command_exit_code) = if !args.command.is_empty() {
        let mut child = Command::new(&args.command[0])
            .args(&args.command[1..])
            .spawn()
            .map_err(|e| MartiniError::AwakeError {
                reason: format!("Failed to execute '{}': {e}", args.command[0]),
            })?;

        let status = child.wait().map_err(|e| MartiniError::AwakeError {
            reason: format!("Failed waiting for '{}': {e}", args.command[0]),
        })?;
        ("command_exited", Some(status.code().unwrap_or(1)))
    } else if let Some(dur) = target_duration {
        loop {
            if interrupted.load(Ordering::SeqCst) {
                break ("interrupted", None);
            }
            if started.elapsed() >= dur {
                break ("duration_elapsed", None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    } else {
        while !interrupted.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        ("interrupted", None)
    };

    let elapsed_secs = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    drop(guard);

    if json {
        let report = AwakeReport {
            status: "completed",
            reason,
            elapsed_secs,
            command_exit_code,
        };
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else if !quiet {
        println!(
            "Keep-awake released ({reason}, elapsed {elapsed_secs:.2}s). Default power policy restored."
        );
    }

    Ok(command_exit_code.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_duration_valid() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("15m").unwrap(), Duration::from_secs(900));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("1h30m").unwrap(), Duration::from_secs(5400));
        assert_eq!(
            parse_duration("1H 2m 3s").unwrap(),
            Duration::from_secs(3723)
        );
    }

    #[test]
    fn test_parse_duration_invalid() {
        assert!(parse_duration("").is_err());
        assert!(parse_duration("   ").is_err());
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("10").is_err());
        assert!(parse_duration("10d").is_err());
        assert!(parse_duration("m").is_err());
    }

    #[test]
    fn test_awake_guard_acquire_and_drop() {
        let guard = AwakeGuard::acquire();
        #[cfg(target_os = "windows")]
        {
            let guard = guard.expect("Windows SetThreadExecutionState should succeed");
            drop(guard);
        }
        #[cfg(not(target_os = "windows"))]
        {
            drop(guard);
        }
    }
}
