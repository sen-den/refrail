//! The only place refrail spawns git, and the two other programs it runs headless: GitHub's
//! `gh` (asked once for its token) and Claude Code's `claude -p` (the digest and the review).
//!
//! Every call runs:
//! - without prompts (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, stdin empty or fed
//!   fixed bytes and closed), because background work must never pop a credential dialog;
//! - without a console window on Windows;
//! - without optional locks (`GIT_OPTIONAL_LOCKS=0`), so a `git status` here never takes
//!   `index.lock` from under an agent working in the same checkout;
//! - without askpass programs (git's or ssh's), which would open a credential dialog;
//! - with a timeout, after which the process tree is killed;
//! - through a limiter: at most [`MAX_PARALLEL`] local git processes at once, and a separate
//!   [`MAX_FETCHES`] for commands that talk to a remote ([`Git::network`]), so a slow remote
//!   never holds up the log.
//!
//! Callers must keep to the refs-only invariant in CLAUDE.md: nothing here may write a
//! working tree.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;

/// How often a stream looks at its cancel flag ([`Git::cancel_on`]).
pub const CANCEL_TICK: Duration = Duration::from_millis(100);

/// Most local git processes refrail runs at the same time, across the whole app.
pub const MAX_PARALLEL: usize = 4;

/// Most git processes talking to a remote (fetches) at once, on top of the local ones.
pub const MAX_FETCHES: usize = 4;

/// Timeout for commands that answer from refs or the index: rev-parse, worktree list, status.
pub const QUICK: Duration = Duration::from_secs(30);

/// Timeout for commands that walk a whole history, such as the graph's `git log --all`.
pub const SLOW: Duration = Duration::from_secs(180);

/// Timeout for commands that talk to a remote, such as `git fetch`.
pub const NETWORK: Duration = Duration::from_secs(120);

/// Oldest git that has `git replay`, which the rebase operations rely on.
const REPLAY_MIN: (u32, u32) = (2, 44);

/// The app-wide limiter every local git process goes through.
static LIMITER: Limiter = Limiter::new(MAX_PARALLEL);

/// The limiter of the commands that talk to a remote.
static NETWORK_LIMITER: Limiter = Limiter::new(MAX_FETCHES);

/// Most headless Claude runs at once; each takes a minute or more.
pub const MAX_CLAUDE: usize = 2;

/// The limiter of `claude -p` runs, apart from git's, so a review never holds up the log.
static CLAUDE_LIMITER: Limiter = Limiter::new(MAX_CLAUDE);

// ---------------------------------------------------------------------------------------------
// Errors

#[derive(Debug)]
pub enum GitError {
    /// git could not be started at all (not on PATH, bad working directory).
    Spawn { command: String, source: io::Error },
    /// git ran longer than its timeout and was killed.
    Timeout { command: String, after: Duration },
    /// git exited with a non-zero status.
    Failed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    /// Reading git's output failed, or the output was not what the caller expected.
    Output { command: String, message: String },
    /// git was stopped because a newer request replaced the one it ran for.
    Cancelled { command: String },
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::Spawn { command, source } => write!(f, "cannot run `{command}`: {source}"),
            GitError::Timeout { command, after } => {
                write!(
                    f,
                    "`{command}` did not finish in {} s and was stopped",
                    after.as_secs()
                )
            }
            GitError::Failed {
                command,
                code,
                stderr,
            } => {
                let code = code.map_or_else(|| "a signal".to_string(), |c| format!("code {c}"));
                write!(f, "`{command}` failed with {code}: {}", stderr.trim())
            }
            GitError::Output { command, message } => write!(f, "`{command}`: {message}"),
            GitError::Cancelled { command } => {
                write!(f, "`{command}` was stopped: a newer request replaced it")
            }
        }
    }
}

impl std::error::Error for GitError {}

// ---------------------------------------------------------------------------------------------
// Limiter

/// A counting semaphore: at most `max` permits are out at any time.
pub struct Limiter {
    running: Mutex<usize>,
    freed: Condvar,
    max: usize,
}

/// One running slot of a [`Limiter`]; dropping it frees the slot.
pub struct Permit<'a> {
    limiter: &'a Limiter,
}

impl Limiter {
    pub const fn new(max: usize) -> Self {
        Limiter {
            running: Mutex::new(0),
            freed: Condvar::new(),
            max,
        }
    }

    /// Blocks until a slot is free and takes it.
    pub fn acquire(&self) -> Permit<'_> {
        let mut running = self.lock();
        while *running >= self.max {
            running = self
                .freed
                .wait(running)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *running += 1;
        Permit { limiter: self }
    }

    /// How many slots are taken right now.
    pub fn running(&self) -> usize {
        *self.lock()
    }

    fn lock(&self) -> MutexGuard<'_, usize> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.limiter.lock() -= 1;
        self.limiter.freed.notify_one();
    }
}

/// How many local git processes refrail is running right now.
pub fn running() -> usize {
    LIMITER.running()
}

/// How many git processes talking to a remote refrail is running right now.
pub fn running_network() -> usize {
    NETWORK_LIMITER.running()
}

/// Runs `f` over `items` on up to [`MAX_PARALLEL`] threads and returns the results in input
/// order. The git calls inside `f` still go through the app-wide limiter, so nesting this or
/// running it next to other git work never exceeds [`MAX_PARALLEL`] processes.
pub fn parallel_map<T, R, F>(items: Vec<T>, f: F) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(T) -> R + Sync,
{
    let count = items.len();
    if count <= 1 {
        return items.into_iter().map(f).collect();
    }
    let queue = Mutex::new(items.into_iter().enumerate());
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..count).map(|_| None).collect());
    thread::scope(|scope| {
        for _ in 0..MAX_PARALLEL.min(count) {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let Some((index, item)) = next else { break };
                    let result = f(item);
                    results.lock().unwrap_or_else(PoisonError::into_inner)[index] = Some(result);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter()
        .map(|r| r.expect("every item was processed"))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Commands

/// A git invocation being built: `git(["log", "--all"]).cwd(repo).timeout(SLOW).stream()`.
pub struct Git {
    /// `git`, or `gh` for [`gh`], or Claude Code for [`claude`].
    program: OsString,
    cwd: Option<PathBuf>,
    args: Vec<OsString>,
    envs: Vec<(OsString, OsString)>,
    timeout: Duration,
    /// Bytes written to git's stdin before it is closed; without them stdin is empty.
    input: Option<Vec<u8>>,
    /// Runs under the network limiter instead of the local one.
    network: bool,
    /// A `claude` run: its own limiter.
    claude: bool,
    /// Stops git once set ([`Git::cancel_on`]).
    cancel: Option<Arc<AtomicBool>>,
}

/// Starts building `git <args>` with the [`QUICK`] timeout.
pub fn git<I, S>(args: I) -> Git
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Git {
        program: OsString::from("git"),
        cwd: None,
        args: args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect(),
        envs: Vec::new(),
        timeout: QUICK,
        input: None,
        network: false,
        claude: false,
        cancel: None,
    }
}

/// Starts building `gh <args>` (GitHub's CLI) under the same rules as git: no window, no
/// prompt (`GH_PROMPT_DISABLED`), stdin empty, a timeout and the local limiter. refrail asks it
/// only for the token it already holds (`gh auth token`).
pub fn gh<I, S>(args: I) -> Git
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut g = git(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1");
    g.program = OsString::from("gh");
    g
}

/// Starts building a headless `claude <args>` (Claude Code) under git's rules: no window, stdin
/// fed the prompt and closed, a timeout that stops its whole tree, and its own limiter of
/// [`MAX_CLAUDE`]. `REFRAIL_CLAUDE` names another program (a stand-in for checks).
pub fn claude<I, S>(args: I) -> Git
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut g = git(args);
    g.program = claude_program();
    g.claude = true;
    g
}

/// Starts `program args` in a terminal window of its own, in `dir`, for the person to use: a
/// Claude hand-off, `claude auth login`. refrail neither feeds nor reads it, and does not wait.
pub fn open_in_terminal(
    program: &OsStr,
    args: &[String],
    dir: &Path,
    title: &str,
) -> io::Result<()> {
    #[cfg(windows)]
    let child = {
        use std::os::windows::process::CommandExt;
        // `start` gives the program a console window of its own. Its line goes through cmd's
        // parser: each argument is quoted, and what cmd still reads inside quotes (a quote, a
        // percent sign, a line break) is replaced.
        let quote = |s: &str| {
            format!(
                "\"{}\"",
                s.replace('"', "'")
                    .replace('%', " percent")
                    .replace(['\r', '\n'], " ")
            )
        };
        let mut line = format!(
            "/c start {} /D {} {}",
            quote(title),
            quote(&dir.to_string_lossy()),
            quote(&program.to_string_lossy())
        );
        for a in args {
            line.push(' ');
            line.push_str(&quote(a));
        }
        Command::new("cmd")
            .raw_arg(line)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?
    };
    #[cfg(target_os = "macos")]
    let child = {
        let _ = title;
        let sh = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let mut line = format!(
            "cd {} && {}",
            sh(&dir.to_string_lossy()),
            sh(&program.to_string_lossy())
        );
        for a in args {
            line.push(' ');
            line.push_str(&sh(a));
        }
        let script = format!(
            "tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell",
            line.replace('\\', "\\\\").replace('"', "\\\"")
        );
        Command::new("osascript")
            .arg("-e")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let child = {
        let _ = title;
        Command::new("x-terminal-emulator")
            .arg("-e")
            .arg(program)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?
    };
    let mut child = child;
    // Reaped in the background, so it does not linger as a zombie.
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The Claude Code program refrail runs: `REFRAIL_CLAUDE`, else `claude` on the PATH.
pub fn claude_program() -> OsString {
    std::env::var_os("REFRAIL_CLAUDE")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| OsString::from("claude"))
}

impl Git {
    pub fn cwd(mut self, dir: impl AsRef<Path>) -> Self {
        self.cwd = Some(dir.as_ref().to_path_buf());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Stops git once `flag` is set, as a search the user has since changed. Only
    /// [`Git::stream`] watches it, every [`CANCEL_TICK`]; the stream then ends with
    /// [`GitError::Cancelled`].
    pub fn cancel_on(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel = Some(flag);
        self
    }

    /// Feeds `bytes` to git's stdin and closes it (`rev-list --stdin`, later `update-ref
    /// --stdin`). Nothing a person types ever reaches git.
    pub fn input(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.input = Some(bytes.into());
        self
    }

    /// Marks a command that talks to a remote: it runs under its own limiter of
    /// [`MAX_FETCHES`] with the [`NETWORK`] timeout, apart from the local commands.
    pub fn network(mut self) -> Self {
        self.network = true;
        self.timeout = NETWORK;
        self
    }

    fn limiter(&self) -> &'static Limiter {
        if self.claude {
            &CLAUDE_LIMITER
        } else if self.network {
            &NETWORK_LIMITER
        } else {
            &LIMITER
        }
    }

    /// Adds an environment variable for this call (on top of the no-prompt set, which cannot
    /// be overridden).
    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.envs
            .push((key.as_ref().to_os_string(), value.as_ref().to_os_string()));
        self
    }

    /// The command line as the Console tab shows it.
    pub fn describe(&self) -> String {
        let mut text = self.program.to_string_lossy().into_owned();
        for arg in &self.args {
            text.push(' ');
            let arg = arg.to_string_lossy();
            if arg.is_empty() || arg.contains([' ', '"', '\'']) {
                text.push('"');
                text.push_str(&arg.replace('"', "\\\""));
                text.push('"');
            } else {
                text.push_str(&arg);
            }
        }
        text
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        cmd.args(&self.args);
        for (key, value) in &self.envs {
            cmd.env(key, value);
        }
        // Set last so a caller's env() cannot turn prompts or optional locks back on.
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("LC_ALL", "C")
            .stdin(if self.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            // Its own process group, so kill_tree can stop git with everything it started.
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd
    }

    fn spawn(&self) -> Result<Child, GitError> {
        self.command().spawn().map_err(|source| GitError::Spawn {
            command: self.describe(),
            source,
        })
    }

    /// Runs to completion and returns the raw output whatever the exit status.
    pub fn output(self) -> Result<Output, GitError> {
        let _permit = self.limiter().acquire();
        let mut child = self.spawn()?;
        let deadline = Instant::now() + self.timeout;
        if let (Some(input), Some(mut stdin)) = (self.input.clone(), child.stdin.take()) {
            // On its own thread: git may read stdin only after filling stdout. A git that exits
            // early closes the pipe, which ends the write with an error to ignore.
            thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }

        // Both pipes are drained on their own threads so a chatty stderr cannot block stdout.
        let (done_tx, done_rx) = mpsc::channel();
        let stdout = drain(
            child.stdout.take().expect("stdout is piped"),
            done_tx.clone(),
        );
        let stderr = drain(child.stderr.take().expect("stderr is piped"), done_tx);
        for _ in 0..2 {
            let left = deadline.saturating_duration_since(Instant::now());
            match done_rx.recv_timeout(left) {
                Ok(()) => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    kill_tree(&mut child);
                    return Err(GitError::Timeout {
                        command: self.describe(),
                        after: self.timeout,
                    });
                }
            }
        }
        let Some(status) = wait_until(&mut child, deadline) else {
            kill_tree(&mut child);
            return Err(GitError::Timeout {
                command: self.describe(),
                after: self.timeout,
            });
        };
        let read = |handle: JoinHandle<io::Result<Vec<u8>>>| {
            handle
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("reader thread panicked")))
                .map_err(|e| GitError::Output {
                    command: self.describe(),
                    message: e.to_string(),
                })
        };
        Ok(Output {
            status,
            stdout: read(stdout)?,
            stderr: read(stderr)?,
        })
    }

    /// Runs to completion and returns stdout, or [`GitError::Failed`] on a non-zero exit.
    pub fn run(self) -> Result<Vec<u8>, GitError> {
        let command = self.describe();
        let out = self.output()?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(GitError::Failed {
                command,
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })
        }
    }

    /// Like [`Git::run`], with stdout decoded as UTF-8 (lossily).
    pub fn text(self) -> Result<String, GitError> {
        self.run()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Starts git and hands back its stdout to read while it runs. The timeout covers the
    /// whole run; dropping the stream before [`GitStream::finish`] stops git.
    pub fn stream(self) -> Result<GitStream, GitError> {
        debug_assert!(self.input.is_none(), "stream() does not feed stdin");
        let permit = self.limiter().acquire();
        let cancel = self.cancel.clone();
        // Replaced while it waited for its turn: never started.
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(GitError::Cancelled {
                command: self.describe(),
            });
        }
        let mut child = self.spawn()?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let (stderr_done, _) = mpsc::channel();
        let stderr = drain(child.stderr.take().expect("stderr is piped"), stderr_done);

        let child = Arc::new(Mutex::new(child));
        let killed = Arc::new(AtomicBool::new(false));
        let (stop_watchdog, watchdog_rx) = mpsc::channel::<()>();
        let watchdog = {
            let child = Arc::clone(&child);
            let killed = Arc::clone(&killed);
            let cancel = cancel.clone();
            let deadline = Instant::now() + self.timeout;
            thread::spawn(move || {
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let wait = if cancel.is_some() {
                        left.min(CANCEL_TICK)
                    } else {
                        left
                    };
                    // Any message or a dropped sender means the stream ended first.
                    if let Err(RecvTimeoutError::Timeout) = watchdog_rx.recv_timeout(wait) {
                        let cancelled = cancel.as_ref().is_some_and(|c| c.load(Ordering::SeqCst));
                        if cancelled || Instant::now() >= deadline {
                            killed.store(true, Ordering::SeqCst);
                            kill_tree(&mut child.lock().unwrap_or_else(PoisonError::into_inner));
                            return;
                        }
                    } else {
                        return;
                    }
                }
            })
        };

        Ok(GitStream {
            reader: BufReader::with_capacity(256 * 1024, stdout),
            child,
            stderr: Some(stderr),
            killed,
            cancel,
            stop_watchdog: Some(stop_watchdog),
            watchdog: Some(watchdog),
            command: self.describe(),
            timeout: self.timeout,
            finished: false,
            _permit: permit,
        })
    }
}

/// A running git whose stdout is read as it arrives. Read it through [`BufRead`], then call
/// [`GitStream::finish`] to learn whether git succeeded.
pub struct GitStream {
    reader: BufReader<ChildStdout>,
    child: Arc<Mutex<Child>>,
    stderr: Option<JoinHandle<io::Result<Vec<u8>>>>,
    killed: Arc<AtomicBool>,
    cancel: Option<Arc<AtomicBool>>,
    stop_watchdog: Option<mpsc::Sender<()>>,
    watchdog: Option<JoinHandle<()>>,
    command: String,
    timeout: Duration,
    finished: bool,
    _permit: Permit<'static>,
}

impl GitStream {
    pub fn command(&self) -> &str {
        &self.command
    }

    /// An error about the output itself (for parsers reading the stream).
    pub fn output_error(&self, message: impl Into<String>) -> GitError {
        if self.killed.load(Ordering::SeqCst) {
            return self.timeout_error();
        }
        GitError::Output {
            command: self.command.clone(),
            message: message.into(),
        }
    }

    /// Why git was killed: cancelled, or past its timeout.
    fn timeout_error(&self) -> GitError {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::SeqCst))
        {
            return GitError::Cancelled {
                command: self.command.clone(),
            };
        }
        GitError::Timeout {
            command: self.command.clone(),
            after: self.timeout,
        }
    }

    /// Waits for git to exit (stdout should be read to the end first) and reports how it went.
    pub fn finish(mut self) -> Result<(), GitError> {
        self.finished = true;
        // Drain whatever the caller left unread so git is not blocked on a full pipe.
        let _ = io::copy(&mut self.reader, &mut io::sink());
        let status = loop {
            if self.killed.load(Ordering::SeqCst) {
                break None;
            }
            match self
                .child
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .try_wait()
            {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(_) => break None,
            }
            thread::sleep(Duration::from_millis(2));
        };
        self.stop_watchdog.take();
        if let Some(watchdog) = self.watchdog.take() {
            let _ = watchdog.join();
        }
        let stderr = self
            .stderr
            .take()
            .and_then(|h| h.join().ok())
            .and_then(Result::ok)
            .unwrap_or_default();
        match status {
            _ if self.killed.load(Ordering::SeqCst) => Err(self.timeout_error()),
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(GitError::Failed {
                command: self.command.clone(),
                code: status.code(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            }),
            None => Err(self.output_error("lost track of the git process")),
        }
    }
}

impl Read for GitStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl BufRead for GitStream {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount)
    }
}

impl Drop for GitStream {
    fn drop(&mut self) {
        if !self.finished {
            // Abandoned mid-way (a newer request replaced it, or a parse error): stop git now
            // instead of letting it walk the rest of the history.
            kill_tree(&mut self.child.lock().unwrap_or_else(PoisonError::into_inner));
        }
        self.stop_watchdog.take();
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn drain(
    mut pipe: impl Read + Send + 'static,
    done: mpsc::Sender<()>,
) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let result = pipe.read_to_end(&mut buf);
        let _ = done.send(());
        result.map(|_| buf)
    })
}

fn wait_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
            _ => return None,
        }
    }
}

/// Stops git and anything it started (a credential helper, ssh, a shell alias). On Windows
/// `git.exe` on PATH may be a launcher whose real git is a child process, so the whole tree
/// goes. The child is not reaped yet, so its id (and group id) cannot have been reused.
fn kill_tree(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    {
        if let Ok(group) = libc::pid_t::try_from(child.id()) {
            // SAFETY: plain syscall; the group was created for this child at spawn.
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

// ---------------------------------------------------------------------------------------------
// git version

#[derive(Debug, Serialize)]
pub struct GitInfo {
    /// Version as git prints it, e.g. `2.56.1.windows.1`.
    pub version: String,
    pub major: u32,
    pub minor: u32,
    /// Whether the replay-based operations (rebase onto dev) are available.
    pub replay_supported: bool,
}

pub fn info() -> Result<GitInfo, GitError> {
    let command = git(["--version"]);
    let describe = command.describe();
    let text = command.text()?.trim().to_string();
    parse_version(&text).ok_or_else(|| GitError::Output {
        command: describe,
        message: format!("unexpected output: {text}"),
    })
}

fn parse_version(text: &str) -> Option<GitInfo> {
    let version = text.strip_prefix("git version ")?;
    let mut parts = version.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    Some(GitInfo {
        version: version.to_string(),
        major,
        minor,
        replay_supported: (major, minor) >= REPLAY_MIN,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn parses_git_for_windows() {
        let info = parse_version("git version 2.56.1.windows.1").unwrap();
        assert_eq!((info.major, info.minor), (2, 56));
        assert_eq!(info.version, "2.56.1.windows.1");
        assert!(info.replay_supported);
    }

    #[test]
    fn parses_apple_git_and_flags_old_versions() {
        let info = parse_version("git version 2.39.5 (Apple Git-154)").unwrap();
        assert_eq!((info.major, info.minor), (2, 39));
        assert!(!info.replay_supported);
    }

    #[test]
    fn rejects_unexpected_output() {
        assert!(parse_version("not git").is_none());
        assert!(parse_version("git version x.y").is_none());
    }

    #[test]
    fn runs_the_installed_git() {
        let info = info().expect("git must be on PATH to build refrail");
        assert!(info.major >= 2);
    }

    #[test]
    fn reports_failures_with_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let err = git(["rev-parse", "HEAD"])
            .cwd(dir.path())
            .run()
            .unwrap_err();
        match err {
            GitError::Failed { code, stderr, .. } => {
                assert_eq!(code, Some(128));
                assert!(stderr.contains("not a git repository"), "{stderr}");
            }
            other => panic!("expected a failure, got {other}"),
        }
    }

    #[test]
    fn never_prompts_and_never_takes_optional_locks() {
        // A shell alias sees the environment git was started with; a caller's env() cannot
        // switch prompts or optional locks back on.
        let env = git(["-c", "alias.env=!env", "env"])
            .env("GIT_TERMINAL_PROMPT", "1")
            .env("GIT_OPTIONAL_LOCKS", "1")
            .env("GIT_ASKPASS", "dialog")
            .env("SSH_ASKPASS", "dialog")
            .network()
            .text()
            .unwrap();
        assert!(env.lines().any(|l| l == "GIT_TERMINAL_PROMPT=0"), "{env}");
        assert!(env.lines().any(|l| l == "GCM_INTERACTIVE=never"), "{env}");
        assert!(env.lines().any(|l| l == "GIT_OPTIONAL_LOCKS=0"), "{env}");
        assert!(
            env.lines().any(|l| l == "SSH_ASKPASS_REQUIRE=never"),
            "{env}"
        );
        assert!(!env.contains("ASKPASS=dialog"), "{env}");
    }

    #[test]
    fn feeds_stdin_and_closes_it() {
        let dir = tempfile::tempdir().unwrap();
        git(["init", "-q"]).cwd(dir.path()).run().unwrap();
        let oid = git(["hash-object", "-w", "--stdin"])
            .cwd(dir.path())
            .input("hello\n")
            .text()
            .unwrap();
        // The blob of "hello\n", as every git computes it.
        assert_eq!(oid.trim(), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn network_commands_have_their_own_limit() {
        // Fetch-like commands that mark when they start and then hold their network slot until
        // the test writes `stop`, so nothing here depends on how long anything takes. In a repo
        // of their own, so git runs them in this folder.
        let dir = tempfile::tempdir().unwrap();
        git(["init", "-q"]).cwd(dir.path()).run().unwrap();
        let nap = |i: usize| {
            let alias =
                format!("alias.nap=!touch started-{i}; while [ ! -e stop ]; do sleep 0.05; done");
            git(["-c", alias.as_str(), "nap"])
                .cwd(dir.path())
                .network()
                .output()
        };
        let started = |i: usize| dir.path().join(format!("started-{i}")).exists();
        // Writes `stop` however the test ends, so a failed assertion never leaves the network
        // pool held.
        struct Stop<'a>(&'a Path);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                let _ = std::fs::write(self.0.join("stop"), "");
            }
        }

        thread::scope(|s| {
            let stop = Stop(dir.path());
            let holding: Vec<_> = (0..MAX_FETCHES).map(|i| s.spawn(move || nap(i))).collect();
            // Commands of other tests may hold a slot for a moment; none ends before `stop`.
            while !(0..MAX_FETCHES).all(started) {
                assert!(
                    !holding.iter().any(|h| h.is_finished()),
                    "a network command ended before it was told to"
                );
                thread::sleep(Duration::from_millis(10));
            }
            // These four hold the whole network pool.
            assert_eq!(running_network(), MAX_FETCHES);
            // A fifth has to wait for one of them...
            let fifth = s.spawn(move || nap(MAX_FETCHES));
            // ...and local git does not: had it waited for a network slot, it could only have
            // run once a holder ended, and none ends before `stop`.
            git(["--version"]).text().unwrap();
            assert!(
                holding.iter().all(|h| !h.is_finished()),
                "local git waited for the network pool"
            );
            assert!(
                !started(MAX_FETCHES),
                "a fifth network command ran next to four"
            );

            drop(stop);
            for h in holding {
                h.join().unwrap().unwrap();
            }
            fifth.join().unwrap().unwrap();
            assert!(started(MAX_FETCHES), "the fifth ran once a slot was free");
        });
    }

    #[test]
    fn kills_git_that_runs_past_its_timeout() {
        let started = Instant::now();
        let err = git(["-c", "alias.nap=!sleep 20", "nap"])
            .timeout(Duration::from_millis(500))
            .output()
            .unwrap_err();
        assert!(matches!(err, GitError::Timeout { .. }), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn streams_output_and_times_out_a_stream() {
        let mut stream = git(["--version"]).stream().unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        stream.finish().unwrap();
        assert!(text.starts_with("git version "));

        let started = Instant::now();
        let mut stream = git(["-c", "alias.nap=!sleep 20", "nap"])
            .timeout(Duration::from_millis(500))
            .stream()
            .unwrap();
        let mut sink = Vec::new();
        let _ = stream.read_to_end(&mut sink);
        let err = stream.finish().unwrap_err();
        assert!(matches!(err, GitError::Timeout { .. }), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn stops_a_stream_when_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let mut stream = git(["-c", "alias.nap=!sleep 20", "nap"])
            .timeout(SLOW)
            .cancel_on(Arc::clone(&flag))
            .stream()
            .unwrap();
        let stop = Arc::clone(&flag);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::SeqCst);
        });
        let mut sink = Vec::new();
        let _ = stream.read_to_end(&mut sink);
        let err = stream.finish().unwrap_err();
        assert!(matches!(err, GitError::Cancelled { .. }), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );

        // Cancelled before it started: git never runs.
        let err = git(["--version"])
            .cancel_on(flag)
            .stream()
            .err()
            .expect("a cancelled stream does not start");
        assert!(matches!(err, GitError::Cancelled { .. }), "{err}");
    }

    #[test]
    fn limiter_never_lets_more_than_max_run() {
        let limiter = Limiter::new(4);
        let now = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    let _permit = limiter.acquire();
                    let current = now.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(current, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(15));
                    now.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= 4, "peak {peak}");
        assert!(
            peak >= 2,
            "the limiter should allow parallel work, peak {peak}"
        );
        assert_eq!(limiter.running(), 0);
    }

    #[test]
    fn parallel_map_keeps_order_and_bounds_git_processes() {
        let peak = AtomicUsize::new(0);
        let results = parallel_map((0..12).collect(), |i: usize| {
            let out = git(["--version"]).text().unwrap();
            peak.fetch_max(running(), Ordering::SeqCst);
            (i, out.starts_with("git version"))
        });
        assert_eq!(results.len(), 12);
        for (index, (i, ok)) in results.into_iter().enumerate() {
            assert_eq!(index, i);
            assert!(ok);
        }
        assert!(peak.load(Ordering::SeqCst) <= MAX_PARALLEL);
    }

    #[test]
    fn describes_commands_for_the_console() {
        let cmd = git(["log", "--format=%H %s", "--all"]);
        assert_eq!(cmd.describe(), "git log \"--format=%H %s\" --all");
    }
}
