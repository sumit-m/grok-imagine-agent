use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// How long to keep reading output after the process exits. A child it spawned
/// (a background worker) can inherit the pipes and hold them open long after.
const PIPE_GRACE: Duration = Duration::from_secs(2);

pub struct Output {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl Output {
    pub fn combined(&self) -> String {
        match (self.stdout.trim().is_empty(), self.stderr.trim().is_empty()) {
            (_, true) => self.stdout.clone(),
            (true, false) => self.stderr.clone(),
            (false, false) => format!("{}\n{}", self.stdout.trim_end(), self.stderr),
        }
    }

    pub fn failure_text(&self) -> String {
        let text = self.combined();
        let text = text.trim();
        if text.is_empty() {
            format!("exit code {:?}", self.code)
        } else {
            text.to_string()
        }
    }
}

pub fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    hide_window(&mut cmd);
    cmd
}

#[cfg(windows)]
fn hide_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_cmd: &mut Command) {}

/// How much of a command's input and output a reported call carries.
const REPORTED_BYTES: usize = 16 * 1024;

thread_local! {
    /// The ACP session this thread's commands are reported to, if any.
    static SESSION: RefCell<Option<String>> = const { RefCell::new(None) };
}
static CALLS: AtomicU64 = AtomicU64::new(0);

/// Reports every command this thread runs to `session` as an ACP tool call:
/// its command line and stdin, then its output and exit. buzz-acp passes
/// them to the owner (encrypted), whose Activity view shows them.
pub fn report_to(session: &str) {
    SESSION.with(|s| *s.borrow_mut() = Some(session.to_string()));
}

pub fn run(cmd: Command, stdin: Option<&str>, timeout: Duration) -> std::io::Result<Output> {
    let Some(session) = SESSION.with(|s| s.borrow().clone()) else {
        return execute(cmd, stdin, timeout);
    };
    let id = format!("cmd-{}", CALLS.fetch_add(1, Ordering::Relaxed));
    let line = command_line(&cmd);
    let mut input = json!({ "command": line });
    if let Some(text) = stdin {
        input["stdin"] = clipped(text).into();
    }
    report(
        &session,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": line,
            "kind": "execute",
            "status": "in_progress",
            "rawInput": input,
        }),
    );
    let result = execute(cmd, stdin, timeout);
    let (status, text, raw) = match &result {
        Ok(output) => {
            let mut text = output.combined().trim_end().to_string();
            let ending = if output.timed_out {
                format!("timed out after {}s", timeout.as_secs())
            } else {
                format!(
                    "exit code {}",
                    output.code.map_or("none".into(), |c| c.to_string())
                )
            };
            text = if text.is_empty() {
                ending
            } else {
                format!("{text}\n\n{ending}")
            };
            (
                if output.success {
                    "completed"
                } else {
                    "failed"
                },
                text,
                json!({ "exitCode": output.code, "timedOut": output.timed_out }),
            )
        }
        Err(e) => (
            "failed",
            format!("could not start: {e}"),
            json!({ "isError": true }),
        ),
    };
    report(
        &session,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": status,
            "content": [{ "type": "content", "content": { "type": "text", "text": clipped(&text) } }],
            "rawOutput": raw,
        }),
    );
    result
}

fn report(session: &str, update: Value) {
    let message = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": { "sessionId": session, "update": update },
    });
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// `program args…` as a shell would take it, the program by its file name.
fn command_line(cmd: &Command) -> String {
    let program = Path::new(cmd.get_program())
        .file_name()
        .unwrap_or(cmd.get_program())
        .to_string_lossy()
        .into_owned();
    std::iter::once(program)
        .chain(cmd.get_args().map(|arg| quoted(&arg.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quoted(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn clipped(text: &str) -> String {
    if text.len() <= REPORTED_BYTES {
        return text.to_string();
    }
    let mut end = REPORTED_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} more bytes)", &text[..end], text.len() - end)
}

fn execute(mut cmd: Command, stdin: Option<&str>, timeout: Duration) -> std::io::Result<Output> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;

    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break (child.wait().ok(), true);
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let pipes_close_by = Instant::now() + PIPE_GRACE;
    Ok(Output {
        success: !timed_out && status.is_some_and(|s| s.success()),
        code: status.and_then(|s| s.code()),
        stdout: stdout.finish(pipes_close_by),
        stderr: stderr.finish(pipes_close_by),
        timed_out,
    })
}

struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    eof: mpsc::Receiver<()>,
}

impl Drain {
    fn finish(self, deadline: Instant) -> String {
        let _ = self
            .eof
            .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let bytes = self.bytes.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> Drain {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let (tx, eof) = mpsc::channel();
    let sink = bytes.clone();
    std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                sink.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .extend_from_slice(&chunk[..n]);
            }
        }
        let _ = tx.send(());
    });
    Drain { bytes, eof }
}

#[cfg(test)]
mod line_tests {
    use super::*;

    #[test]
    fn a_reported_command_reads_as_typed() {
        let mut cmd = Command::new("/opt/x/imagine");
        cmd.args(["generate", "--model", "grok-imagine", "a cat's hat"]);
        assert_eq!(
            command_line(&cmd),
            "imagine generate --model grok-imagine 'a cat'\\''s hat'"
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn returns_once_the_process_exits_even_if_a_grandchild_holds_the_pipe() {
        let mut cmd = command(Path::new("cmd"));
        cmd.args(["/C", "echo done& start /b ping -n 15 127.0.0.1 >nul"]);
        let started = Instant::now();
        let output = run(cmd, None, Duration::from_secs(30)).unwrap();
        assert!(output.success);
        assert_eq!(output.stdout.trim(), "done");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= PIPE_GRACE,
            "the grandchild should hold the pipe: {elapsed:?}"
        );
        assert!(elapsed < PIPE_GRACE * 2, "{elapsed:?}");
    }
}
