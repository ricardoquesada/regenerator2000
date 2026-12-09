//! `unp64` process discovery, version probing, and isolated execution helpers.

use std::collections::hash_map::RandomState;
use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt::{self, Display};
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::parse::{ParseError, Unp64Outcome, interpret_run, parse_console, parse_version_banner};

/// Environment variable that sets the `unp64` binary path explicitly.
pub const UNP64_ENV: &str = "UNP64";

/// Program name on `PATH`.
const PROGRAM_NAME: &str = "unp64";

/// User-local binary directory relative to the home directory.
const LOCAL_BIN_DIR: [&str; 2] = [".local", "bin"];

/// `unp64` option that sets the output file name (`-o Name`).
///
/// Without this option, `unp64` writes `<input>.XXXX` next to the input file.
const OUTPUT_FLAG: &str = "-o";

/// Prefix for every temporary output file.
const TMP_PREFIX: &str = "unpacker_compare_all";

/// Prefix of the usage banner line used in error formatting.
const BANNER_PREFIX: &str = "UNP64 v";

/// Maximum execution time allowed for `unp64` runs and version probes.
const UNP64_TIMEOUT: Duration = Duration::from_secs(30);

// =============================================================================
// Errors
// =============================================================================

/// Reason why `unp64` failed to run or produced an unrecordable result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Unp64Error {
    /// No candidate binary answered the version probe.
    NotFound {
        /// Each candidate path and its rejection reason.
        tried: Vec<(PathBuf, String)>,
    },
    /// The operating system failed to start the binary.
    Spawn {
        /// The binary path.
        program: PathBuf,
        /// The operating-system error.
        message: String,
    },
    /// The no-argument call printed no usage banner.
    NoBanner {
        /// The binary path.
        program: PathBuf,
        /// Process exit code, or `None` if a signal terminated the process.
        exit_code: Option<i32>,
    },
    /// File I/O error on a temporary output file.
    Io {
        /// The file path.
        path: PathBuf,
        /// The operating-system error.
        message: String,
    },
    /// `unp64` produced an inconsistent or unrecordable result for `input`.
    Output {
        /// The input fixture path.
        input: PathBuf,
        /// The parse error.
        source: ParseError,
    },
}

impl Display for Unp64Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { tried } if tried.is_empty() => write!(
                f,
                "unp64 not found: no candidate binary (set {UNP64_ENV}=/path/to/unp64)"
            ),
            Self::NotFound { tried } => {
                f.write_str("unp64 not found (tried ")?;
                for (i, (program, reason)) in tried.iter().enumerate() {
                    if i > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{}: {reason}", program.display())?;
                }
                write!(f, "); install it or set {UNP64_ENV}=/path/to/unp64")
            }
            Self::Spawn { program, message } => {
                write!(f, "cannot run {}: {message}", program.display())
            }
            Self::NoBanner { program, exit_code } => {
                write!(
                    f,
                    "{} printed no `{BANNER_PREFIX}X.YY` usage banner (exit code ",
                    program.display()
                )?;
                match exit_code {
                    Some(code) => write!(f, "{code}")?,
                    None => f.write_str("none")?,
                }
                f.write_str("); is it unp64?")
            }
            Self::Io { path, message } => write!(f, "{}: {message}", path.display()),
            Self::Output { input, source } => write!(f, "{}: {source}", input.display()),
        }
    }
}

impl Error for Unp64Error {}

// =============================================================================
// Pure invocation helpers
// =============================================================================

/// Returns the candidate `unp64` binary paths in search order.
///
/// A non-empty `UNP64` environment variable is the only candidate so an
/// invalid explicit path fails immediately. Otherwise, this function returns
/// `unp64` on `PATH`, followed by `~/.local/bin/unp64` when `home` is non-empty.
///
/// # Example
///
/// With `UNP64` unset and `HOME=/home/a`, this function returns `["unp64",
/// "/home/a/.local/bin/unp64"]`.
#[must_use]
pub fn binary_candidates(unp64_env: Option<OsString>, home: Option<OsString>) -> Vec<PathBuf> {
    if let Some(explicit) = unp64_env.filter(|value| !value.is_empty()) {
        return vec![PathBuf::from(explicit)];
    }
    let mut candidates = vec![PathBuf::from(PROGRAM_NAME)];
    if let Some(home) = home.filter(|value| !value.is_empty()) {
        let mut local = PathBuf::from(home);
        local.extend(LOCAL_BIN_DIR);
        local.push(PROGRAM_NAME);
        candidates.push(local);
    }
    candidates
}

/// Returns the command-line arguments for one run: `<input> -o <output>`.
///
/// Prefixes relative input paths starting with `-` with `./` so `unp64` does
/// not interpret the filename as a command-line option.
#[must_use]
pub fn unp64_args(input: &Path, output: &Path) -> Vec<OsString> {
    let safe_input = if input.is_relative() && input.to_string_lossy().starts_with('-') {
        Path::new(".").join(input).into_os_string()
    } else {
        input.as_os_str().to_owned()
    };
    vec![
        safe_input,
        OsString::from(OUTPUT_FLAG),
        output.as_os_str().to_owned(),
    ]
}

/// Returns the temporary output path for case `index` of `process_id` inside
/// `dir`.
///
/// The process ID separates concurrent tool runs, and `index` separates cases.
/// The tool never writes files next to a fixture.
///
/// # Example
///
/// `tmp_output_path("/tmp", 42, 7)` returns
/// `/tmp/unpacker_compare_all-42-007.prg`.
#[must_use]
pub fn tmp_output_path(dir: &Path, process_id: u32, index: usize) -> PathBuf {
    dir.join(format!("{TMP_PREFIX}-{process_id}-{index:03}.prg"))
}

/// Output from the no-argument version probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutput {
    /// Process exit code, or `None` if a signal terminated the process.
    pub exit_code: Option<i32>,
    /// Combined stdout and stderr text.
    pub text: String,
}

/// Interprets the no-argument version probe of `program`.
///
/// `unp64` prints its usage banner and exits non-zero when called without
/// arguments. Only a spawn error or a missing usage banner fails the probe.
///
/// # Errors
///
/// Returns [`Unp64Error::Spawn`] if the probe failed to start, or
/// [`Unp64Error::NoBanner`] if the output contains no usage banner.
pub fn interpret_version_probe(
    program: &Path,
    probe: io::Result<ProbeOutput>,
) -> Result<String, Unp64Error> {
    let output = probe.map_err(|error| Unp64Error::Spawn {
        program: program.to_path_buf(),
        message: error.to_string(),
    })?;
    parse_version_banner(&output.text).map_err(|_| Unp64Error::NoBanner {
        program: program.to_path_buf(),
        exit_code: output.exit_code,
    })
}

// =============================================================================
// Process
// =============================================================================

/// Located `unp64` binary and its version string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unp64 {
    program: PathBuf,
    version: String,
}

impl Unp64 {
    /// Returns the first candidate binary that answers the version probe.
    ///
    /// # Errors
    ///
    /// Returns [`Unp64Error::NotFound`] with the rejection reason for every
    /// candidate if none answers.
    pub fn locate(candidates: &[PathBuf]) -> Result<Self, Unp64Error> {
        let mut tried = Vec::new();
        for program in candidates {
            match interpret_version_probe(program, probe(program)) {
                Ok(version) => {
                    return Ok(Self {
                        program: program.clone(),
                        version,
                    });
                }
                Err(error) => tried.push((program.clone(), error.to_string())),
            }
        }
        Err(Unp64Error::NotFound { tried })
    }

    /// Returns the binary path that answered the probe.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Returns the version from the usage banner, such as `"2.42"`.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Runs `unp64` on `input`, writes to an exclusive private temporary directory,
    /// and interprets the result.
    ///
    /// # Errors
    ///
    /// Returns [`Unp64Error::Spawn`] if `unp64` fails to start or times out,
    /// [`Unp64Error::Io`] if the temporary directory or output file cannot be
    /// created or read, or [`Unp64Error::Output`] if the result is inconsistent.
    pub fn run(&self, input: &Path, output: &Path) -> Result<Unp64Outcome, Unp64Error> {
        let base_dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(env::temp_dir);
        let temp_dir = TempOutputDir::create(&base_dir).map_err(|error| Unp64Error::Io {
            path: base_dir.clone(),
            message: error.to_string(),
        })?;
        let file_name = output
            .file_name()
            .unwrap_or_else(|| OsStr::new("unp64_out.prg"));
        let safe_output = temp_dir.path().join(file_name);

        let mut cmd = Command::new(&self.program);
        cmd.args(unp64_args(input, &safe_output));
        let process = run_command_with_timeout(&mut cmd, UNP64_TIMEOUT).map_err(|error| {
            Unp64Error::Spawn {
                program: self.program.clone(),
                message: error.to_string(),
            }
        })?;
        let console = parse_console(&combined_text(&process.stdout, &process.stderr));
        let file = match fs::read(&safe_output) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(Unp64Error::Io {
                    path: safe_output,
                    message: error.to_string(),
                });
            }
        };
        interpret_run(&console, file.as_deref()).map_err(|source| Unp64Error::Output {
            input: input.to_path_buf(),
            source,
        })
    }
}

/// Runs the no-argument version probe on `program`.
fn probe(program: &Path) -> io::Result<ProbeOutput> {
    let mut cmd = Command::new(program);
    let output = run_command_with_timeout(&mut cmd, UNP64_TIMEOUT)?;
    Ok(ProbeOutput {
        exit_code: output.status.code(),
        text: combined_text(&output.stdout, &output.stderr),
    })
}

/// Runs `cmd` with piped `stdout`/`stderr`, enforcing `timeout` via background pipe draining
/// and `try_wait()` polling, killing the child process if `timeout` elapses.
fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(handle) = stdout_handle {
                        let _ = handle.join();
                    }
                    if let Some(handle) = stderr_handle {
                        let _ = handle.join();
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("process timed out after {}ms", timeout.as_millis()),
                    ));
                }
                thread::sleep(
                    Duration::from_millis(10).min(deadline.saturating_duration_since(now)),
                );
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Concatenates `stdout` and `stderr` as UTF-8 text.
fn combined_text(stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    )
}

/// Exclusive temporary directory guard that deletes its directory tree on [`Drop`].
struct TempOutputDir {
    path: PathBuf,
}

impl TempOutputDir {
    /// Creates a unique private subdirectory under `base_dir` via `fs::create_dir`.
    fn create(base_dir: &Path) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        const MAX_ATTEMPTS: usize = 64;
        let pid = process::id();

        for _ in 0..MAX_ATTEMPTS {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let entropy = RandomState::new().build_hasher().finish();
            let candidate = base_dir.join(format!("{TMP_PREFIX}_{pid}_{seq}_{entropy:016x}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted temporary directory name attempts",
        ))
    }

    #[must_use]
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempOutputDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!(
                "warning: cannot remove temporary directory {}: {error}",
                self.path.display()
            );
        }
    }
}
