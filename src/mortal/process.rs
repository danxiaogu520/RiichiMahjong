use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::core::Seat;
use crate::mjai::{self, Event, EventExt, Metadata};

use super::MortalError;

/// A reply event from a Mortal / MJAI inference backend with optional diagnostics (Q-values, mask, shanten, etc.).
#[derive(Debug, Clone, PartialEq)]
pub struct MortalReply {
    pub event: Event,
    pub meta: Option<Metadata>,
}

impl From<EventExt> for MortalReply {
    fn from(value: EventExt) -> Self {
        Self { event: value.event, meta: value.meta }
    }
}

impl From<Event> for MortalReply {
    fn from(event: Event) -> Self {
        Self { event, meta: None }
    }
}

/// Unified async interface for external subprocess or in-process Mortal / MJAI bots.
pub trait MortalBackend: Send {
    /// Sends one MJAI event. `can_act == true` requests a decision for the current window;
    /// `can_act == false` synchronizes state only.
    fn send(
        &mut self,
        event: &Event,
        can_act: bool,
    ) -> impl Future<Output = Result<Option<MortalReply>, MortalError>> + Send;
}

/// Subprocess stdout reply protocol mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyMode {
    /// Default `python mortal.py <seat>` mode (`MORTAL_REVIEW_MODE=0`):
    /// non-prompt events include `can_act: false` and expect no stdout line; prompts read one JSON reply line.
    OnPrompt,
    /// 1:1 line-reply mode (`MORTAL_REVIEW_MODE=1` or bots replying `{"type":"none"}` to every event):
    /// reads one JSON reply line for every event sent.
    EveryEvent,
}

/// Launch configuration for official Mortal or any compatible MJAI JSONL stdio subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MortalProcessConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// When `true`, appends seat index `0..=3` to `args` (matching `python mortal.py <ID>`).
    pub append_seat_arg: bool,
    pub current_dir: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub reply_mode: ReplyMode,
    pub reply_timeout: Option<Duration>,
}

impl MortalProcessConfig {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            append_seat_arg: true,
            current_dir: None,
            env: Vec::new(),
            reply_mode: ReplyMode::OnPrompt,
            reply_timeout: Some(Duration::from_secs(30)),
        }
    }

    /// Convenience constructor for `python <script> <seat_id>`.
    pub fn python_script(python: impl Into<PathBuf>, script: impl AsRef<Path>) -> Self {
        Self::new(python).arg(script.as_ref().to_string_lossy().into_owned())
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn append_seat_arg(mut self, enabled: bool) -> Self {
        self.append_seat_arg = enabled;
        self
    }

    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sets the `MORTAL_CFG` environment variable read by official Mortal.
    pub fn mortal_cfg(self, path: impl AsRef<Path>) -> Self {
        self.env("MORTAL_CFG", path.as_ref().to_string_lossy().into_owned())
    }

    /// Toggles `MORTAL_REVIEW_MODE`, automatically switching to [`ReplyMode::EveryEvent`] when enabled.
    pub fn review_mode(mut self, enabled: bool) -> Self {
        self.env.retain(|(k, _)| k != "MORTAL_REVIEW_MODE");
        self.env.push(("MORTAL_REVIEW_MODE".into(), if enabled { "1" } else { "0" }.into()));
        self.reply_mode = if enabled { ReplyMode::EveryEvent } else { ReplyMode::OnPrompt };
        self
    }

    pub fn reply_mode(mut self, mode: ReplyMode) -> Self {
        self.reply_mode = mode;
        self
    }

    pub fn reply_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.reply_timeout = timeout;
        self
    }
}

/// Client communicating with an external Mortal subprocess over stdin/stdout MJAI JSONL.
#[derive(Debug)]
pub struct MortalProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_task: Option<JoinHandle<String>>,
    reply_mode: ReplyMode,
    reply_timeout: Option<Duration>,
}

impl MortalProcess {
    pub async fn spawn(config: &MortalProcessConfig, seat: Seat) -> Result<Self, MortalError> {
        let mut command = Command::new(&config.program);
        command.args(&config.args);
        if config.append_seat_arg {
            command.arg(seat.index().to_string());
        }
        if let Some(dir) = &config.current_dir {
            command.current_dir(dir);
        }
        for (key, value) in &config.env {
            command.env(key, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|e| MortalError::Spawn(e.to_string()))?;
        let stdin = child.stdin.take().ok_or_else(|| MortalError::Spawn("missing stdin".into()))?;
        let stdout =
            child.stdout.take().ok_or_else(|| MortalError::Spawn("missing stdout".into()))?;
        let stderr_task = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = stderr.read_to_end(&mut buf).await;
                String::from_utf8_lossy(&buf).into_owned()
            })
        });

        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_task,
            reply_mode: config.reply_mode,
            reply_timeout: config.reply_timeout,
        })
    }

    async fn read_reply_line(&mut self) -> Result<MortalReply, MortalError> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = match self.reply_timeout {
                Some(limit) => tokio::time::timeout(limit, self.stdout.read_line(&mut line))
                    .await
                    .map_err(|_| MortalError::Timeout(limit))?
                    .map_err(|e| MortalError::Io(e.to_string()))?,
                None => self
                    .stdout
                    .read_line(&mut line)
                    .await
                    .map_err(|e| MortalError::Io(e.to_string()))?,
            };
            if read == 0 {
                let stderr = self.collect_stderr().await;
                let status = self.child.try_wait().ok().flatten().and_then(|s| s.code());
                return Err(MortalError::ProcessExited { status, stderr });
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: EventExt = serde_json::from_str(trimmed)
                .map_err(|e| MortalError::Protocol(format!("invalid bot JSON `{trimmed}`: {e}")))?;
            return Ok(parsed.into());
        }
    }

    async fn collect_stderr(&mut self) -> String {
        if let Some(handle) = self.stderr_task.take() {
            match tokio::time::timeout(Duration::from_millis(250), handle).await {
                Ok(Ok(text)) => text.trim().to_string(),
                _ => String::new(),
            }
        } else {
            String::new()
        }
    }

    /// Closes subprocess stdin and waits for graceful exit, killing the process on timeout.
    pub async fn shutdown(mut self) -> Result<(), MortalError> {
        drop(self.stdin.take());
        let wait = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        match wait {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(MortalError::Io(e.to_string())),
            Err(_) => {
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
                Ok(())
            }
        }
    }
}

impl MortalBackend for MortalProcess {
    async fn send(
        &mut self,
        event: &Event,
        can_act: bool,
    ) -> Result<Option<MortalReply>, MortalError> {
        let encoded = mjai::encode_with_can_act(event, (!can_act).then_some(false))
            .map_err(|e| MortalError::Protocol(e.to_string()))?;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| MortalError::Io("process stdin already closed".into()))?;
        stdin
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| MortalError::Io(e.to_string()))?;
        stdin.write_all(b"\n").await.map_err(|e| MortalError::Io(e.to_string()))?;
        stdin.flush().await.map_err(|e| MortalError::Io(e.to_string()))?;

        if can_act || self.reply_mode == ReplyMode::EveryEvent {
            Ok(Some(self.read_reply_line().await?))
        } else {
            Ok(None)
        }
    }
}
