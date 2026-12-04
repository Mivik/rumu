//! Workspace backends: the four primitives (read bytes, write bytes, list
//! dir, exec) every workspace kind is reduced to. Two real backends exist —
//! [`LocalBackend`] (tokio fs + process) and [`SshBackend`] (shells out to
//! the system `ssh` binary with connection multiplexing, no extra crates).
//! The file primitives take **machine-absolute paths** (normalized by
//! `rumu-core::addr`); `exec` still starts in the workspace root.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use rumu_core::{IoError, Utf8TypedPathBuf, Utf8UnixPath};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// A workspace backend failure.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// A local filesystem or process operation failed.
    #[error(transparent)]
    Io(#[from] IoError),

    /// A remote command exited with an error.
    #[error("ssh {op} {path} failed (exit {code}): {stderr}")]
    Remote {
        op: &'static str,
        path: String,
        code: i32,
        stderr: String,
    },

    /// A remote path is missing.
    #[error("ssh {op} {path}: no such file or directory")]
    NotFound { op: &'static str, path: String },

    /// The ssh writer could not be spawned.
    #[error("spawning ssh write: {source}")]
    SpawnWrite {
        #[source]
        source: std::io::Error,
    },

    /// The ssh process itself failed.
    #[error("ssh {host} `{remote_cmd}`: {source}")]
    Ssh {
        host: String,
        remote_cmd: String,
        #[source]
        source: std::io::Error,
    },

    /// A non-POSIX path reached the ssh backend (a workspace-style bug).
    #[error("ssh paths must be POSIX: {0}")]
    NotPosix(String),
}

pub(crate) type Result<T> = std::result::Result<T, BackendError>;

/// The result of an exec: combined stdout+stderr and the exit code.
pub(crate) struct ExecOutput {
    pub combined: String,
    pub code: i32,
}

#[async_trait]
pub(crate) trait Backend: Send + Sync {
    /// Read a file at an absolute path on the workspace's machine.
    async fn read_bytes(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<u8>>;
    /// Create/overwrite a file. Its parent directory must exist: a missing one
    /// is [`is_not_found`], never created.
    async fn write_bytes(&self, abs: &Utf8TypedPathBuf, bytes: &[u8]) -> Result<()>;
    /// Delete a file; a missing one is [`is_not_found`].
    async fn remove_file(&self, abs: &Utf8TypedPathBuf) -> Result<()>;
    /// `(name, is_dir)` entries of a directory, sorted by name.
    async fn list_dir(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<(String, bool)>>;
    /// Run a bash script in the workspace root. Merging stderr into stdout is
    /// the backend's job (the `exec 2>&1` trick); timeouts are enforced by
    /// the caller. Output chunks are passed to `on_chunk` as they arrive (for
    /// live `bash` progress); the child and its descendants are killed if the
    /// future is dropped (see [`ProcessTree`]).
    async fn exec(
        &self,
        script: &str,
        on_chunk: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ExecOutput>;
}

/// How long output is still read after the shell exits: a process it left
/// running (`cmd &`, a dev server) can hold the pipe open forever.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(1);

/// Read one child pipe to EOF, forwarding chunks to the aggregator. Once the
/// aggregator has stopped listening, the rest is read and discarded, so a
/// process still writing to the pipe does not die of `SIGPIPE`.
async fn read_pipe<R>(
    mut reader: R,
    is_stderr: bool,
    tx: tokio::sync::mpsc::UnboundedSender<(bool, Vec<u8>)>,
) where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _ = tx.send((is_stderr, buf[..n].to_vec()));
            }
        }
    }
}

/// Decodes a byte stream chunk by chunk without splitting a multi-byte
/// character across two chunks (which would turn both halves into U+FFFD).
#[derive(Default)]
struct Utf8Chunks {
    pending: Vec<u8>,
}

impl Utf8Chunks {
    /// The text of the held-back bytes plus `bytes`, minus an incomplete
    /// character at the end, which waits for the next chunk.
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let keep = incomplete_tail(&self.pending);
        let tail = self.pending.split_off(self.pending.len() - keep);
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending = tail;
        text
    }

    /// Whatever is still held back (a truncated character at EOF).
    fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

/// How many trailing bytes form the start of a character that is not
/// complete yet (0 when the buffer ends on a character boundary).
fn incomplete_tail(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(4) {
        let b = bytes[bytes.len() - back];
        if b & 0xC0 != 0x80 {
            let len = match b {
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF7 => 4,
                _ => 1,
            };
            return if len > back { back } else { 0 };
        }
    }
    0
}

/// A spawned shell together with every process it starts. Dropping it
/// before the shell has exited (a timed-out, aborted or killed call) kills
/// the whole tree, not just the shell. Unix starts the shell in a new session
/// (`setsid`: `killpg` reaches its descendants, and none of them can grab
/// the server's terminal); Windows puts it in a job object. Descendants still
/// running after the shell exits on its own (`nohup … &`) are left alone.
struct ProcessTree {
    child: Box<dyn ChildWrapper>,
    exited: bool,
}

impl ProcessTree {
    fn spawn(command: Command) -> std::io::Result<Self> {
        let mut wrap = CommandWrap::from(command);
        #[cfg(unix)]
        wrap.wrap(ProcessSession);
        #[cfg(windows)]
        wrap.wrap(JobObject);
        Ok(Self {
            child: wrap.spawn()?,
            exited: false,
        })
    }

    /// Wait for the shell itself. The wrapper's own `wait` also waits for
    /// every descendant, which would hang on a backgrounded daemon.
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.child.inner_mut().wait().await?;
        self.exited = true;
        Ok(status)
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.child.start_kill();
        }
    }
}

/// Pump a spawned child's stdout/stderr through `on_chunk` and aggregate them
/// until the shell exits and the pipes close, or [`DRAIN_AFTER_EXIT`] after
/// the exit when something it started still holds them.
async fn collect_stream<P>(
    tree: &mut ProcessTree,
    pty: Option<P>,
    on_chunk: &mut (dyn for<'a> FnMut(&'a str) + Send),
) -> Result<(Vec<u8>, Vec<u8>, i32)>
where
    P: AsyncRead + Unpin + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    if let Some(pty) = pty {
        tokio::spawn(read_pipe(pty, false, tx.clone()));
    }
    if let Some(out) = tree.child.stdout().take() {
        tokio::spawn(read_pipe(out, false, tx.clone()));
    }
    if let Some(err) = tree.child.stderr().take() {
        tokio::spawn(read_pipe(err, true, tx.clone()));
    }
    drop(tx);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut stdout_text, mut stderr_text) = (Utf8Chunks::default(), Utf8Chunks::default());
    let mut status = None;
    let mut deadline = None;
    let mut lingering = false;
    loop {
        let drain = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let (is_stderr, bytes) = tokio::select! {
            msg = rx.recv() => match msg {
                Some(msg) => msg,
                None => break,
            },
            s = tree.wait(), if status.is_none() => {
                status = Some(s.map_err(|source| IoError::op("waiting for the shell", source))?);
                deadline = Some(tokio::time::Instant::now() + DRAIN_AFTER_EXIT);
                continue;
            }
            () = drain => {
                lingering = true;
                break;
            }
        };
        let (buf, decoder) = if is_stderr {
            (&mut stderr, &mut stderr_text)
        } else {
            (&mut stdout, &mut stdout_text)
        };
        buf.extend_from_slice(&bytes);
        let text = decoder.push(&bytes);
        if !text.is_empty() {
            on_chunk(&text);
        }
    }
    for text in [stdout_text.finish(), stderr_text.finish()] {
        if !text.is_empty() {
            on_chunk(&text);
        }
    }
    let status = match status {
        Some(s) => s,
        None => tree
            .wait()
            .await
            .map_err(|source| IoError::op("waiting for the shell", source))?,
    };
    if lingering {
        let note =
            "\n[processes it started are still running; their later output is not captured]\n";
        stdout.extend_from_slice(note.as_bytes());
        on_chunk(note);
    }
    Ok((stdout, stderr, status.code().unwrap_or(-1)))
}

// ---------------------------------------------------------------------------
// local
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn attach_half_pty(command: &mut Command) -> Option<tokio::fs::File> {
    use std::os::fd::AsFd;

    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use nix::pty::{OpenptyResult, Winsize, openpty};
    use nix::sys::termios::{OutputFlags, SetArg, tcgetattr, tcsetattr};

    let mut setup = || -> std::io::Result<tokio::fs::File> {
        let winsize = Winsize {
            ws_row: 30,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let OpenptyResult { master, slave } = openpty(Some(&winsize), None)?;
        // Keep newlines as LF rather than translating them to CRLF.
        let mut tio = tcgetattr(&slave)?;
        tio.output_flags.remove(OutputFlags::OPOST);
        tcsetattr(&slave, SetArg::TCSANOW, &tio)?;

        fcntl(master.as_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        fcntl(slave.as_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;

        // Blocking File reader avoids macOS kqueue missing PTY EOF wakeups.
        let reader = tokio::fs::File::from_std(std::fs::File::from(master));
        let slave_err = slave.try_clone()?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(slave_err))
            .stderr(Stdio::from(slave))
            .env("TERM", "xterm-256color")
            .env("TERM_PROGRAM", "ghostty")
            .env("COLUMNS", "120")
            .env("LINES", "30")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .env("GIT_TERMINAL_PROMPT", "0");
        Ok(reader)
    };

    match setup() {
        Ok(rx) => Some(rx),
        Err(e) => {
            tracing::warn!(error = %e, "half-PTY setup failed; falling back to pipes");
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            None
        }
    }
}

pub(crate) struct LocalBackend {
    pub root: PathBuf,
}

/// The shell the local backend runs commands with, found once per process.
/// Unix: `bash`, else `sh`. Windows: Git Bash, by absolute path — a bare
/// `bash` resolves to System32's WSL launcher before `PATH` is searched, and
/// that runs the command inside a Linux VM instead of on this machine.
fn local_shell() -> Option<&'static Path> {
    static SHELL: OnceLock<Option<PathBuf>> = OnceLock::new();
    SHELL
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let works = std::process::Command::new("bash")
                    .arg("-c")
                    .arg("true")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                Some(PathBuf::from(if works { "bash" } else { "sh" }))
            }
            #[cfg(windows)]
            {
                git_bash()
            }
        })
        .as_deref()
}

/// Git for Windows' `bin\bash.exe` (the launcher that puts its Unix tools on
/// `PATH`): next to the `git.exe` on `PATH`, else in the default install
/// directories, else any `bash.exe` on `PATH` outside the Windows directory
/// and WindowsApps (both hold WSL launchers).
#[cfg(windows)]
fn git_bash() -> Option<PathBuf> {
    let path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let from_git = path
        .iter()
        .filter(|d| d.join("git.exe").is_file())
        .map(|d| {
            // `Git\cmd\git.exe`, `Git\bin\git.exe` and `Git\mingw64\bin\git.exe`.
            let root = d
                .ancestors()
                .find(|a| a.join("bin").join("bash.exe").is_file())
                .unwrap_or(d);
            root.join("bin").join("bash.exe")
        });
    let installed = ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| {
            let base = PathBuf::from(base);
            if base.ends_with("Local") {
                base.join(r"Programs\Git\bin\bash.exe")
            } else {
                base.join(r"Git\bin\bash.exe")
            }
        });
    let system = std::env::var_os("SystemRoot").map(PathBuf::from);
    let on_path = path
        .iter()
        .filter(|d| {
            !system.as_ref().is_some_and(|s| d.starts_with(s)) && !d.ends_with("WindowsApps")
        })
        .map(|d| d.join("bash.exe"));
    from_git
        .chain(installed)
        .chain(on_path)
        .find(|p| p.is_file())
}

#[async_trait]
impl Backend for LocalBackend {
    async fn read_bytes(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<u8>> {
        Ok(tokio::fs::read(abs.as_str())
            .await
            .map_err(|source| IoError::new("reading", abs.as_str(), source))?)
    }

    async fn write_bytes(&self, abs: &Utf8TypedPathBuf, bytes: &[u8]) -> Result<()> {
        let full = Path::new(abs.as_str());
        tokio::fs::write(full, bytes)
            .await
            .map_err(IoError::at("writing", full))?;
        Ok(())
    }

    async fn remove_file(&self, abs: &Utf8TypedPathBuf) -> Result<()> {
        Ok(tokio::fs::remove_file(abs.as_str())
            .await
            .map_err(|source| IoError::new("removing", abs.as_str(), source))?)
    }

    async fn list_dir(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<(String, bool)>> {
        let mut reader = tokio::fs::read_dir(abs.as_str())
            .await
            .map_err(|source| IoError::new("listing", abs.as_str(), source))?;
        let mut entries = Vec::new();
        while let Some(entry) = reader
            .next_entry()
            .await
            .map_err(|source| IoError::new("reading an entry of", abs.as_str(), source))?
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
            entries.push((name, is_dir));
        }
        entries.sort();
        Ok(entries)
    }

    async fn exec(
        &self,
        script: &str,
        on_chunk: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ExecOutput> {
        let script = format!("{EXEC_PRELUDE}{script}");
        let shell = local_shell().ok_or_else(|| {
            IoError::new(
                "finding",
                "bash",
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no Git Bash found (install Git for Windows)",
                ),
            )
        })?;
        let mut command = Command::new(shell);
        command.arg("-c").arg(&script).current_dir(&self.root);
        #[cfg(unix)]
        let pty = attach_half_pty(&mut command);
        #[cfg(not(unix))]
        let pty: Option<tokio::io::Empty> = {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            None
        };
        let mut tree = ProcessTree::spawn(command).map_err(|source| {
            IoError::new(
                "spawning",
                format!("{} in {}", shell.display(), self.root.display()),
                source,
            )
        })?;
        let (stdout, stderr, code) = collect_stream(&mut tree, pty, on_chunk).await?;
        let mut combined = String::from_utf8_lossy(&stdout).into_owned();
        let stderr = String::from_utf8_lossy(&stderr);
        if !stderr.trim().is_empty() {
            combined.push('\n');
            combined.push_str(&stderr);
        }
        Ok(ExecOutput { combined, code })
    }
}

// ---------------------------------------------------------------------------
// ssh
// ---------------------------------------------------------------------------

/// Runs everything through the system `ssh` binary, multiplexing connections
/// (`ControlMaster=auto` + `ControlPersist=10m`): the first command pays the
/// connection cost, later ones ride the persistent master. Read/write/list
/// are remote POSIX commands with every path single-quote-escaped; ssh opens
/// the master lazily on first use.
pub(crate) struct SshBackend {
    pub host: String,
    pub root: Utf8TypedPathBuf,
    /// ControlPath socket directory; `None` disables multiplexing.
    pub ctl_dir: Option<PathBuf>,
}

/// Single-quote a string for interpolation into a remote POSIX shell command:
/// wrap in `'…'`, escaping embedded quotes as `'\''`. Safe for any content,
/// including newlines and `$`.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The ssh arguments for `host` (not including the program name — callers
/// spawn `ssh` themselves). Multiplexing options are included only when a
/// ControlPath `ctl` is given; the host is always the last argument.
pub(crate) fn ssh_args(host: &str, ctl: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = vec!["-o".into(), "BatchMode=yes".into()];
    if let Some(ctl) = ctl {
        args.push("-o".into());
        args.push("ControlMaster=auto".into());
        args.push("-o".into());
        args.push(format!("ControlPath={}", ctl.display()));
        args.push("-o".into());
        args.push("ControlPersist=10m".into());
    }
    args.push("-o".into());
    args.push("ConnectTimeout=10".into());
    args.push(host.into());
    args
}

/// A short, filesystem-safe ControlPath socket name for an ssh target.
pub(crate) fn ctl_path(dir: &Path, host: &str) -> PathBuf {
    let sanitized: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut hasher = DefaultHasher::new();
    host.hash(&mut hasher);
    dir.join(format!("{sanitized}-{:016x}.sock", hasher.finish()))
}

/// Exit status the remote read/list commands use for "no such path", so a
/// missing file maps to [`std::io::ErrorKind::NotFound`] like the local
/// backend (ssh itself exits 255; `cat`/`ls` use 1–2).
const REMOTE_MISSING_EXIT: i32 = 44;

/// `test -e <path> || exit 44; cat <path>` — the path is machine-absolute.
pub(crate) fn remote_read_cmd(abs: &Utf8UnixPath) -> String {
    let path = sh_quote(abs.as_str());
    format!("test -e {path} || exit {REMOTE_MISSING_EXIT}; cat {path}")
}

/// `test -d <parent> || exit 44; cat > <path>` (content arrives on stdin).
pub(crate) fn remote_write_cmd(abs: &Utf8UnixPath) -> String {
    let target = sh_quote(abs.as_str());
    match abs.parent() {
        Some(parent) if !matches!(parent.as_str(), "" | "/") => format!(
            "test -d {} || exit {REMOTE_MISSING_EXIT}; cat > {target}",
            sh_quote(parent.as_str())
        ),
        _ => format!("cat > {target}"),
    }
}

/// `test -e <path> || exit 44; rm -- <path>`.
pub(crate) fn remote_remove_cmd(abs: &Utf8UnixPath) -> String {
    let path = sh_quote(abs.as_str());
    format!("test -e {path} || exit {REMOTE_MISSING_EXIT}; rm -- {path}")
}

/// `LC_ALL=C ls -1pA <dir>` — one entry per line, dirs with a trailing `/`,
/// deterministic C-collation order, hidden entries included (matching the
/// local backend's `read_dir`).
pub(crate) fn remote_list_cmd(abs: &Utf8UnixPath) -> String {
    let path = sh_quote(abs.as_str());
    format!("test -e {path} || exit {REMOTE_MISSING_EXIT}; LC_ALL=C ls -1pA {path}")
}

/// Turn a failed remote read/write/list into an error; a missing path becomes
/// [`BackendError::NotFound`] (see [`is_not_found`]).
fn remote_failure(
    op: &'static str,
    abs: &Utf8UnixPath,
    out: &std::process::Output,
) -> BackendError {
    if out.status.code() == Some(REMOTE_MISSING_EXIT) {
        return BackendError::NotFound {
            op,
            path: abs.to_string(),
        };
    }
    BackendError::Remote {
        op,
        path: abs.to_string(),
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    }
}

/// What every exec script starts with. A leading `exec 2>&1` merges stderr
/// into stdout for the whole script (appending `2>&1` would lose to
/// redirections inside the command). `PYTHONUNBUFFERED`: Python writing to
/// our pipe would otherwise hold its output until 8 KiB pile up or it exits,
/// so a background task shows nothing for minutes.
const EXEC_PRELUDE: &str = "exec 2>&1\nexport PYTHONUNBUFFERED=1\n";

/// `bash -c <quoted script>` — the script rides as one argv element, quoted
/// whole, so the remote default shell only ever sees our single-quoted string.
/// It starts in the workspace root (ssh lands in the login directory).
pub(crate) fn remote_exec_cmd(root: &Utf8UnixPath, script: &str) -> String {
    let script = format!(
        "{EXEC_PRELUDE}cd {} || exit 1\n{script}",
        sh_quote(root.as_str())
    );
    format!("bash -c {}", sh_quote(&script))
}

/// A path for the ssh backend, which speaks POSIX: a Windows path reaching
/// it is a workspace-style bug.
fn posix(abs: &Utf8TypedPathBuf) -> Result<&Utf8UnixPath> {
    match abs {
        Utf8TypedPathBuf::Unix(path) => Ok(path),
        Utf8TypedPathBuf::Windows(path) => {
            debug_assert!(false, "ssh backend received a Windows path: {path}");
            Err(BackendError::NotPosix(path.to_string()))
        }
    }
}

impl SshBackend {
    fn ctl(&self) -> Option<PathBuf> {
        self.ctl_dir.as_deref().map(|dir| ctl_path(dir, &self.host))
    }

    fn command(&self, remote_cmd: &str) -> Command {
        let mut cmd = Command::new("ssh");
        cmd.args(ssh_args(&self.host, self.ctl().as_deref()))
            .arg(remote_cmd)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        cmd
    }

    async fn run(&self, remote_cmd: &str) -> Result<std::process::Output> {
        self.command(remote_cmd)
            .output()
            .await
            .map_err(|source| BackendError::Ssh {
                host: self.host.clone(),
                remote_cmd: remote_cmd.to_owned(),
                source,
            })
    }
}

#[async_trait]
impl Backend for SshBackend {
    async fn read_bytes(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<u8>> {
        let abs = posix(abs)?;
        let out = self.run(&remote_read_cmd(abs)).await?;
        if !out.status.success() {
            return Err(remote_failure("cat", abs, &out));
        }
        Ok(out.stdout)
    }

    async fn write_bytes(&self, abs: &Utf8TypedPathBuf, bytes: &[u8]) -> Result<()> {
        let abs = posix(abs)?;
        use tokio::io::AsyncWriteExt;
        let mut child = self
            .command(&remote_write_cmd(abs))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| BackendError::SpawnWrite { source })?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(bytes)
                .await
                .map_err(|source| IoError::op("writing to the ssh stdin", source))?;
            stdin
                .shutdown()
                .await
                .map_err(|source| IoError::op("closing the ssh stdin", source))?;
        }
        let out = child
            .wait_with_output()
            .await
            .map_err(|source| IoError::op("waiting for the ssh write", source))?;
        if !out.status.success() {
            return Err(remote_failure("write", abs, &out));
        }
        Ok(())
    }

    async fn remove_file(&self, abs: &Utf8TypedPathBuf) -> Result<()> {
        let abs = posix(abs)?;
        let out = self.run(&remote_remove_cmd(abs)).await?;
        if !out.status.success() {
            return Err(remote_failure("rm", abs, &out));
        }
        Ok(())
    }

    async fn list_dir(&self, abs: &Utf8TypedPathBuf) -> Result<Vec<(String, bool)>> {
        let abs = posix(abs)?;
        let out = self.run(&remote_list_cmd(abs)).await?;
        if !out.status.success() {
            return Err(remote_failure("ls", abs, &out));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut entries: Vec<(String, bool)> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| match l.strip_suffix('/') {
                Some(name) => (name.to_owned(), true),
                None => (l.to_owned(), false),
            })
            .collect();
        entries.sort();
        Ok(entries)
    }

    async fn exec(
        &self,
        script: &str,
        on_chunk: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ExecOutput> {
        let root = posix(&self.root)?;
        let mut command = self.command(&remote_exec_cmd(root, script));
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut tree = ProcessTree::spawn(command).map_err(|source| {
            IoError::new("spawning", format!("ssh exec on {}", self.host), source)
        })?;
        let (stdout, stderr, code) =
            collect_stream(&mut tree, None::<tokio::io::Empty>, on_chunk).await?;
        // stderr of the local ssh process itself (not the remote command)
        // rides along after the combined stream.
        let mut combined = String::from_utf8_lossy(&stdout).into_owned();
        let stderr = String::from_utf8_lossy(&stderr);
        if !stderr.trim().is_empty() {
            combined.push('\n');
            combined.push_str(&stderr);
        }
        Ok(ExecOutput { combined, code })
    }
}

/// Probe the remote OS/arch of an ssh target (`uname -sm`), cached per target
/// for the process lifetime (success and failure alike). Serves the
/// workspace listing's ssh line. `None` = not probed (no ctl dir / probe
/// failed).
pub(crate) async fn probe_uname(
    host: &str,
    ctl_dir: Option<&Path>,
    cache: &std::sync::Mutex<HashMap<String, Option<String>>>,
) -> Option<String> {
    {
        let cached = cache.lock().unwrap();
        if let Some(hit) = cached.get(host) {
            return hit.clone();
        }
    }
    let ctl = ctl_dir.map(|dir| ctl_path(dir, host));
    let probed = tokio::time::timeout(Duration::from_secs(5), async {
        let mut cmd = Command::new("ssh");
        cmd.args(ssh_args(host, ctl.as_deref()))
            .arg("uname -sm")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8(o.stdout)
                    .ok()
                    .map(|s| s.trim().to_owned())
            })
    })
    .await
    .unwrap_or_default()
    .filter(|s| !s.is_empty());
    cache
        .lock()
        .unwrap()
        .insert(host.to_owned(), probed.clone());
    probed
}

/// Is this backend error a missing file or directory?
pub(crate) fn is_not_found(e: &BackendError) -> bool {
    match e {
        BackendError::NotFound { .. } => true,
        BackendError::Io(io) => io.is_not_found(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_chunks_hold_split_characters() {
        let bytes = "a中😀b".as_bytes();
        // Every split point, including inside both multi-byte characters.
        for at in 0..=bytes.len() {
            let mut decoder = Utf8Chunks::default();
            let mut text = decoder.push(&bytes[..at]);
            text.push_str(&decoder.push(&bytes[at..]));
            text.push_str(&decoder.finish());
            assert_eq!(text, "a中😀b", "split at {at}");
        }
        // Invalid bytes still decode lossily, and a truncated character at
        // EOF comes out on `finish`.
        let mut decoder = Utf8Chunks::default();
        assert_eq!(decoder.push(b"x\xffy\xe4\xb8"), "x\u{fffd}y");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exec_uses_half_pty_without_stdin_or_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend {
            root: dir.path().to_owned(),
        };
        let out = backend
            .exec(
                "test -t 1 && echo tty; test -t 0 || echo nostdin",
                &mut |_| {},
            )
            .await
            .unwrap();
        assert_eq!(out.code, 0);
        assert_eq!(out.combined, "tty\nnostdin\n");

        let out = backend
            .exec("printf 'a\\nb\\n'", &mut |_| {})
            .await
            .unwrap();
        assert_eq!(out.combined, "a\nb\n");

        let mut chunks = String::new();
        let out = backend
            .exec("printf '\\033]9;4;1;50\\007done\\n'", &mut |c| {
                chunks.push_str(c)
            })
            .await
            .unwrap();
        assert_eq!(out.code, 0);
        assert!(chunks.contains("\x1b]9;4;1;50\x07"), "{chunks:?}");
        assert!(
            out.combined.contains("\x1b]9;4;1;50\x07"),
            "{:?}",
            out.combined
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exec_returns_while_a_started_process_holds_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend {
            root: dir.path().to_owned(),
        };
        let started = std::time::Instant::now();
        let out = backend
            .exec("sleep 5 & echo started", &mut |_| {})
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(out.code, 0);
        assert!(out.combined.starts_with("started\n"), "{}", out.combined);
        assert!(out.combined.contains("still running"), "{}", out.combined);
        // A command that leaves nothing behind gets no notice.
        let out = backend.exec("echo done", &mut |_| {}).await.unwrap();
        assert_eq!(out.combined, "done\n");
    }

    /// The remote commands, run by a local POSIX shell the way ssh hands them
    /// to the remote one.
    #[cfg(unix)]
    #[test]
    fn remote_commands_survive_any_path_and_report_missing_ones() {
        use std::io::Write;
        let sh = |cmd: &str, stdin: &[u8]| {
            let mut child = std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(stdin).unwrap();
            child.wait_with_output().unwrap()
        };
        for s in [
            "plain",
            "",
            "it's",
            "a'b'c",
            "$HOME `x` \"y\"",
            "line1\nline2",
        ] {
            let out = sh(&format!("printf %s {}", sh_quote(s)), b"");
            assert_eq!(String::from_utf8_lossy(&out.stdout), s);
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let file = format!("{root}/a'b $x `y`.txt");
        let file = Utf8UnixPath::new(&file);
        assert!(sh(&remote_write_cmd(file), b"hello").status.success());
        assert_eq!(sh(&remote_read_cmd(file), b"").stdout, b"hello");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let listed = sh(&remote_list_cmd(Utf8UnixPath::new(root)), b"").stdout;
        assert_eq!(String::from_utf8_lossy(&listed), "a'b $x `y`.txt\nsub/\n");
        assert!(sh(&remote_remove_cmd(file), b"").status.success());

        // Missing paths exit 44; a write never creates the parent.
        let missing = |cmd: String| sh(&cmd, b"x").status.code();
        let gone = format!("{root}/gone/f.txt");
        let gone = Utf8UnixPath::new(&gone);
        assert_eq!(missing(remote_read_cmd(file)), Some(REMOTE_MISSING_EXIT));
        assert_eq!(missing(remote_remove_cmd(file)), Some(REMOTE_MISSING_EXIT));
        assert_eq!(missing(remote_write_cmd(gone)), Some(REMOTE_MISSING_EXIT));
        assert_eq!(
            missing(remote_list_cmd(gone.parent().unwrap())),
            Some(REMOTE_MISSING_EXIT)
        );
        assert!(!dir.path().join("gone").exists());

        // The exec script starts in the root, with stderr merged in order.
        std::fs::write(dir.path().join("marker"), "here\n").unwrap();
        let out = sh(
            &remote_exec_cmd(
                Utf8UnixPath::new(root),
                "echo 'out'; echo err >&2; cat marker",
            ),
            b"",
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "out\nerr\nhere\n");
    }

    #[test]
    fn ssh_args_and_ctl_path() {
        let args = ssh_args("deploy@prod", Some(Path::new("/tmp/rumu-ssh/x.sock")));
        // The program name is added by the caller: the arguments start with
        // an option, and the destination is the last one (never first, or
        // ssh would take "ssh" as the host).
        assert_eq!(args[0], "-o");
        assert!(!args.iter().any(|a| a == "ssh"), "{args:?}");
        for needle in [
            "BatchMode=yes",
            "ControlMaster=auto",
            "ControlPath=/tmp/rumu-ssh/x.sock",
            "ControlPersist=10m",
        ] {
            assert!(args.iter().any(|a| a == needle), "{args:?} lacks {needle}");
        }
        assert_eq!(args.last().unwrap(), "deploy@prod");

        // Without a ctl dir multiplexing is skipped, everything else stays.
        let plain = ssh_args("deploy@prod", None);
        assert_eq!(plain[0], "-o");
        assert_eq!(plain.last().unwrap(), "deploy@prod");
        assert!(!plain.iter().any(|a| a.starts_with("Control")), "{plain:?}");

        let dir = Path::new("/tmp/rumu-ssh");
        let a = ctl_path(dir, "deploy@prod.example.com");
        let b = ctl_path(dir, "deploy@prod.example.com");
        let c = ctl_path(dir, "deploy@prod.example.org");
        assert_eq!(a, b, "stable per host");
        assert_ne!(a, c, "different hosts differ");
        assert!(
            a.to_string_lossy().len() < 100,
            "under the socket path limit"
        );
        assert!(
            a.file_name()
                .unwrap()
                .to_string_lossy()
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')),
            "filesystem-safe: {}",
            a.display()
        );
    }
}
