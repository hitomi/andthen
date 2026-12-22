//! One explicitly requested transformation per process. The caller chooses a
//! trusted, absolute worker path and dispatches this blocking API off the UI
//! thread. No JS engine, application services or credentials are shared.
pub use andthen_core::actions::script::Argument;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const CODE: usize = 128 * 1024;
const TEXT: usize = 4 * 1024 * 1024;
const WIRE: usize = 28 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Cancellation(AtomicBool);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub(crate) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn remaining(&self, deadline: Instant) -> Result<Duration, Error> {
        if self.0.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(Error::Timeout);
        }
        Ok(deadline - now)
    }
}

/// A single worker request. Parameter values travel as data, separate from code.
#[derive(Serialize)]
pub struct Job<'a> {
    pub code: &'a str,
    pub text: &'a str,
    pub arguments: &'a HashMap<String, Argument>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    CodeLimit,
    InputLimit,
    OutputLimit,
    Stopped,
    Timeout,
    Memory,
    Exit,
    Transport,
    Script(String),
}

impl Error {
    pub fn message(self, english: bool) -> String {
        let (zh, en) = match self {
            Self::CodeLimit => ("脚本超过 128 KiB。", "Script exceeds 128 KiB."),
            Self::InputLimit => ("输入超过 4 MiB。", "Input exceeds 4 MiB."),
            Self::OutputLimit => ("脚本输出过长。", "Script output is too long."),
            Self::Stopped => ("已停止。", "Stopped."),
            Self::Timeout => (
                "脚本超时，已终止运行。",
                "Script timed out and was stopped.",
            ),
            Self::Memory => (
                "脚本超出内存限制。",
                "The script exceeded its memory limit.",
            ),
            Self::Exit => (
                "脚本进程异常退出。",
                "The script process quit unexpectedly.",
            ),
            Self::Transport => (
                "无法运行脚本进程或读取结果。",
                "Can’t start the script process or read its output.",
            ),
            Self::Script(message) => return message,
        };
        if english { en } else { zh }.to_owned()
    }
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Transport
    }
}

// Arguments contribute JSON framing beyond their validated UTF-8 byte count.
// Bound the serialized request during encoding, before allocating excess space.
#[derive(Default)]
struct RequestBuffer(Vec<u8>);

impl Write for RequestBuffer {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if chunk.len() > WIRE - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Job<'_> {
    fn encode(&self) -> Result<Vec<u8>, Error> {
        if self.code.len() > CODE {
            return Err(Error::CodeLimit);
        }
        let mut size = self.text.len();
        for (key, value) in self.arguments {
            size = size.saturating_add(key.len()).saturating_add(match value {
                Argument::Text(value) => value.len(),
                Argument::Toggle(_) => 1,
            });
        }
        if size > TEXT {
            return Err(Error::InputLimit);
        }
        // JSON escapes can expand a control character by six bytes.
        let mut bytes = RequestBuffer::default();
        serde_json::to_writer(&mut bytes, self).map_err(|err| {
            if err.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
                Error::InputLimit
            } else {
                Error::Transport
            }
        })?;
        Ok(bytes.0)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    text: Option<String>,
    error: Option<String>,
}

fn decode(packet: &[u8]) -> Result<String, Error> {
    let reply: Reply = serde_json::from_slice(packet).map_err(|_| Error::Transport)?;
    match (reply.text, reply.error) {
        (Some(text), None) if text.len() <= TEXT => Ok(text),
        (None, Some(error)) if error.len() <= TEXT => Err(Error::Script(error)),
        (Some(_), None) | (None, Some(_)) => Err(Error::OutputLimit),
        _ => Err(Error::Transport),
    }
}

fn command(path: &Path, english: bool) -> Result<Command, Error> {
    // Never resolve a user supplied script or worker through PATH or a shell.
    if !path.is_absolute() {
        return Err(Error::Transport);
    }
    let mut command = Command::new(path);
    command
        .arg("--andthen-script-worker")
        .env_clear()
        .env(
            "LANG",
            if english {
                "en_US.UTF-8"
            } else {
                "zh_Hans.UTF-8"
            },
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.current_dir("/");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command
            .creation_flags(CREATE_NO_WINDOW)
            .current_dir(path.parent().ok_or(Error::Transport)?);
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
    }
    Ok(command)
}

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        // Dropping a std::process::Child alone leaves it running. In particular
        // a failed pipe, cancellation or deadline must also reap the child.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn exchange(
    mut input: std::process::ChildStdin,
    output: std::process::ChildStdout,
    request: Vec<u8>,
) -> Result<Vec<u8>, Error> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // Configure this writer only, never the whole process.
        if unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) } == -1 {
            return Err(Error::Transport);
        }
    }
    input.write_all(&request)?;
    drop(request);
    drop(input);
    let mut response = Vec::new();
    output.take(WIRE as u64 + 1).read_to_end(&mut response)?;
    if response.len() > WIRE {
        return Err(Error::OutputLimit);
    }
    Ok(response)
}

fn exit_result(status: ExitStatus) -> Result<(), Error> {
    match status.code() {
        Some(0) => Ok(()),
        Some(74) => Err(Error::Memory),
        Some(75) => Err(Error::Timeout),
        _ => Err(Error::Exit),
    }
}

pub fn worker() -> Option<String> {
    let host = std::env::current_exe().ok()?;
    let directory = host.parent()?;
    let path = if cfg!(target_os = "macos") && directory.ends_with("Contents/MacOS") {
        directory.parent()?.join("Helpers/andthen-worker")
    } else {
        directory.join(if cfg!(windows) {
            "andthen-worker.exe"
        } else {
            "andthen-worker"
        })
    };
    #[cfg(windows)]
    if !path.is_absolute() || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    path.into_os_string().into_string().ok()
}

#[derive(Clone)]
pub struct Runner {
    executable: PathBuf,
    pub english: bool,
    pub timeout: Duration,
}

impl Runner {
    pub fn new(executable: impl Into<PathBuf>, english: bool) -> Self {
        Self {
            executable: executable.into(),
            english,
            timeout: TIME,
        }
    }

    pub fn execute(&self, job: Job<'_>, cancel: &Cancellation) -> Result<String, Error> {
        let deadline = Instant::now() + self.timeout.min(TIME);
        cancel.remaining(deadline)?;
        let request = job.encode()?;
        cancel.remaining(deadline)?;
        let packet = thread::scope(|scope| {
            // Keep the guard INSIDE the scope: it must close the child before
            // the scope joins an I/O thread blocked on a full or empty pipe.
            let mut worker = Worker(command(&self.executable, self.english)?.spawn()?);
            let stdin = worker.0.stdin.take().ok_or(Error::Transport)?;
            let stdout = worker.0.stdout.take().ok_or(Error::Transport)?;
            let (tx, rx) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("AndThen script I/O".into())
                .spawn_scoped(scope, move || {
                    let _ = tx.send(exchange(stdin, stdout, request));
                })?;
            let packet = loop {
                let remaining = cancel.remaining(deadline)?;
                match rx.recv_timeout(remaining.min(Duration::from_millis(8))) {
                    Ok(data) => break data,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Transport),
                }
            };
            // Even if a child explicitly closes stdout, its lifetime remains
            // bounded by the same deadline. Never wait on an unbounded exit.
            if matches!(packet, Err(Error::OutputLimit)) {
                return packet;
            }
            loop {
                let remaining = cancel.remaining(deadline)?;
                if let Some(status) = worker.0.try_wait()? {
                    exit_result(status)?;
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(1)));
            }
            packet
        })?;
        let result = decode(&packet);
        cancel.remaining(deadline)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_cancelled_job_never_launches_a_worker() {
        let runner = Runner::new("not-an-executable", false);
        let cancel = Cancellation::default();
        cancel.cancel();
        let job = Job {
            code: "return input",
            text: "abc",
            arguments: &HashMap::new(),
        };
        assert_eq!(runner.execute(job, &cancel), Err(Error::Stopped));
    }

    #[test]
    fn limits_apply_before_startup_and_count_each_argument() {
        let runner = Runner::new("not-an-executable", false);
        let args = HashMap::new();
        let cancel = Cancellation::default();
        let job = Job {
            code: "return input",
            text: "",
            arguments: &args,
        };
        assert_eq!(runner.execute(job, &cancel), Err(Error::Transport));
        let code = " ".repeat(CODE + 1);
        assert_eq!(
            runner.execute(
                Job {
                    code: &code,
                    text: "",
                    arguments: &args
                },
                &cancel
            ),
            Err(Error::CodeLimit)
        );
        let arguments = HashMap::from([("a".into(), Argument::Toggle(true))]);
        let input = "x".repeat(TEXT - 1);
        assert_eq!(
            runner.execute(
                Job {
                    code: "",
                    text: &input,
                    arguments: &arguments
                },
                &cancel
            ),
            Err(Error::InputLimit)
        );
    }

    #[test]
    fn invalid_or_ambiguous_worker_frames_never_become_output() {
        assert_eq!(decode(br#"{"text":""}"#), Ok(String::new()));
        for bytes in [
            "{}",
            r#"{"text":"a","error":"b"}"#,
            r#"{"text":"a","text":"b"}"#,
            r#"{"text":17}"#,
            "not JSON",
        ] {
            assert_eq!(decode(bytes.as_bytes()), Err(Error::Transport));
        }
        assert_eq!(decode(&[0xff]), Err(Error::Transport));
        let payload = serde_json::json!({"text":"x".repeat(TEXT+1)});
        assert_eq!(
            decode(&serde_json::to_vec(&payload).unwrap()),
            Err(Error::OutputLimit)
        );
    }
}
