//! Roundtrip assembly verification (Stage 3 of the exporter pipeline).
//!
//! [`verify_roundtrip`] and [`verify_all_assemblers`] export [`crate::state::AppState`] to a
//! temporary `.asm` bundle with [`ExportOptions::for_assembler`] and [`render_asm_with_options`].
//! This path avoids cloning [`crate::state::AppState`] and preserves all project, global, and
//! built-in enum definitions. It then runs the external cross-assembler and compares both the
//! 2-byte PRG load-address header and the reassembled payload byte-for-byte against `state.raw_data`.

use super::asm::render_asm_with_options;
use super::ir::{ExportBundle, ExportOptions};
use crate::state::{Addr, AddressMap, AppState, Assembler};
use std::collections::hash_map::RandomState;
use std::env;
use std::fmt::{self, Display, Write as _};
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const ASSEMBLER_TIMEOUT: Duration = Duration::from_secs(30);

/// Exclusive temporary directory guard that deletes its directory tree on [`Drop`].
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        const MAX_ATTEMPTS: usize = 64;
        let base = env::temp_dir();
        let pid = process::id();

        for _ in 0..MAX_ATTEMPTS {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let entropy = RandomState::new().build_hasher().finish();
            let candidate = base.join(format!("{prefix}_{pid}_{seq}_{entropy:016x}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "exhausted temporary directory name attempts",
        ))
    }

    #[must_use]
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Runs `cmd` with piped `stdout`/`stderr`, enforcing `timeout` and `cancelled` via background
/// pipe draining and `try_wait()` polling, killing and reaping the child on timeout, cancel, or error.
fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> io::Result<Output> {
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

    let cleanup_child = |child: &mut process::Child,
                         stdout_h: Option<thread::JoinHandle<Vec<u8>>>,
                         stderr_h: Option<thread::JoinHandle<Vec<u8>>>| {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(handle) = stdout_h {
            let _ = handle.join();
        }
        if let Some(handle) = stderr_h {
            let _ = handle.join();
        }
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancelled.load(Ordering::Relaxed) {
            cleanup_child(&mut child, stdout_handle, stderr_handle);
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "verification cancelled",
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                cleanup_child(&mut child, stdout_handle, stderr_handle);
                return Err(e);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            cleanup_child(&mut child, stdout_handle, stderr_handle);
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                format!("process timed out after {}ms", timeout.as_millis()),
            ));
        }
        thread::sleep(Duration::from_millis(10).min(deadline.saturating_duration_since(now)));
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

/// Result of a roundtrip verification for one cross-assembler.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    /// Target cross-assembler that ran verification.
    pub assembler: Assembler,
    /// `true` when the 2-byte PRG load address and reassembled payload match `state`.
    pub success: bool,
    /// `true` when the external cross-assembler binary/jar was not found in `PATH`.
    pub skipped: bool,
    /// Diagnostic message when `success` is `false` (empty on success).
    pub message: String,
    /// Number of payload bytes that differ (`0` = identical).
    pub diff_count: usize,
    /// Total bytes compared against `state.raw_data`.
    pub total_bytes: usize,
    /// 0-based byte offset in `raw_data` of the first differing byte, if any.
    pub first_mismatch_offset: Option<usize>,
    /// Resolved runtime 6502 [`Addr`] of [`Self::first_mismatch_offset`], if any.
    pub first_mismatch_addr: Option<Addr>,
}

impl VerifyResult {
    /// Returns `true` when verification was skipped because the assembler was not installed.
    #[must_use]
    pub const fn is_skipped(&self) -> bool {
        self.skipped
    }
}

/// Self-contained, `Send + 'static` snapshot of exported `.asm` bundles ready for off-thread
/// roundtrip verification via [`run_verify_job`] or [`run_verify_job_cancellable`].
#[must_use]
#[derive(Debug, Clone)]
pub struct VerifyJob {
    origin: Addr,
    expected_bytes: Vec<u8>,
    address_map: AddressMap,
    use_illegal_opcodes: bool,
    bundles: Vec<(Assembler, ExportBundle)>,
}

/// Internal outcome of invoking an external cross-assembler binary.
enum AssemblerError {
    NotFound(String),
    Failed(String),
}

/// Renders in-memory `.asm` bundles for all four supported cross-assemblers without disk I/O
/// or cloning [`AppState`], producing a `Send + 'static` [`VerifyJob`] for background execution.
pub fn prepare_verify_job(state: &AppState) -> VerifyJob {
    let bundles = Assembler::all()
        .iter()
        .map(|&assembler| {
            let asm_name = format!("verify_{}.asm", assembler_file_suffix(assembler));
            let dummy_path = Path::new(&asm_name);
            let options = ExportOptions::for_assembler(state, dummy_path, assembler);
            let bundle = render_asm_with_options(state, dummy_path, &options);
            (assembler, bundle)
        })
        .collect();

    VerifyJob {
        origin: state.origin(),
        expected_bytes: state.raw_data.clone(),
        address_map: state.address_map.clone(),
        use_illegal_opcodes: state.settings.use_illegal_opcodes,
        bundles,
    }
}

/// Executes a prepared [`VerifyJob`] across all four cross-assemblers in isolated temp dirs.
#[must_use]
pub fn run_verify_job(job: &VerifyJob) -> Vec<VerifyResult> {
    let never_cancelled = AtomicBool::new(false);
    run_verify_job_cancellable(job, &never_cancelled).unwrap_or_default()
}

/// Executes a prepared [`VerifyJob`] across all four cross-assemblers, aborting early and
/// returning `None` if `cancelled` becomes `true`.
#[must_use]
pub fn run_verify_job_cancellable(
    job: &VerifyJob,
    cancelled: &AtomicBool,
) -> Option<Vec<VerifyResult>> {
    let mut results = Vec::with_capacity(job.bundles.len());
    for (assembler, bundle) in &job.bundles {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let res = verify_rendered_bundle(
            *assembler,
            bundle,
            job.origin,
            &job.expected_bytes,
            &job.address_map,
            job.use_illegal_opcodes,
            cancelled,
        );
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        results.push(res);
    }
    Some(results)
}

/// Writes `bundle` to an isolated temporary directory, runs `assembler`, and compares the PRG.
fn verify_rendered_bundle(
    assembler: Assembler,
    bundle: &ExportBundle,
    origin: Addr,
    expected_bytes: &[u8],
    address_map: &AddressMap,
    use_illegal_opcodes: bool,
    cancelled: &AtomicBool,
) -> VerifyResult {
    let total_bytes = expected_bytes.len();
    let temp_dir = match TempDirGuard::create("regenerator2000_verify") {
        Ok(dir) => dir,
        Err(e) => {
            return VerifyResult {
                assembler,
                success: false,
                skipped: false,
                message: format!("Failed to create temp dir: {e}"),
                diff_count: 0,
                total_bytes,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            };
        }
    };
    let dir = temp_dir.path();
    let asm_stem = format!("verify_{}", assembler_file_suffix(assembler));
    let asm_file = dir.join(format!("{asm_stem}.asm"));
    let prg_file = dir.join(format!("{asm_stem}.prg"));

    if let Err(e) = fs::write(&asm_file, &bundle.primary_content) {
        return VerifyResult {
            assembler,
            success: false,
            skipped: false,
            message: format!("Export failed: {e}"),
            diff_count: 0,
            total_bytes,
            first_mismatch_offset: None,
            first_mismatch_addr: None,
        };
    }
    for sidecar in &bundle.sidecars {
        if let Err(e) = fs::write(dir.join(&sidecar.filename), &sidecar.bytes) {
            return VerifyResult {
                assembler,
                success: false,
                skipped: false,
                message: format!("Export sidecar '{}' failed: {e}", sidecar.filename),
                diff_count: 0,
                total_bytes,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            };
        }
    }

    match run_assembler(
        assembler,
        &asm_file,
        &prg_file,
        dir,
        use_illegal_opcodes,
        cancelled,
    ) {
        Err(AssemblerError::NotFound(msg)) => {
            return VerifyResult {
                assembler,
                success: false,
                skipped: true,
                message: msg,
                diff_count: 0,
                total_bytes,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            };
        }
        Err(AssemblerError::Failed(msg)) => {
            return VerifyResult {
                assembler,
                success: false,
                skipped: false,
                message: msg,
                diff_count: 0,
                total_bytes,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            };
        }
        Ok(stderr) => {
            if !stderr.is_empty() {
                log::debug!("Assembler stderr for {assembler}: {stderr}");
            }
        }
    }

    match fs::read(&prg_file) {
        Ok(assembled_bytes) => compare_assembled_prg(
            origin,
            expected_bytes,
            address_map,
            &assembled_bytes,
            assembler,
        ),
        Err(e) => VerifyResult {
            assembler,
            success: false,
            skipped: false,
            message: format!("could not read assembled output: {e}"),
            diff_count: 0,
            total_bytes,
            first_mismatch_offset: None,
            first_mismatch_addr: None,
        },
    }
}

impl Display for VerifyResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.success {
            write!(
                f,
                "  ✓ {} — byte-identical ({} bytes)",
                self.assembler, self.total_bytes
            )
        } else if self.skipped {
            write!(f, "  ⊘ {} — {}", self.assembler, self.message)
        } else {
            write!(f, "  ✗ {} — {}", self.assembler, self.message)
        }
    }
}

/// Runs an export, assemble, and byte-diff roundtrip for a [`crate::state::Assembler`].
///
/// Returns a [`VerifyResult`] that indicates whether the assembled PRG output is
/// byte-identical to the original binary.
///
/// This function performs five steps:
/// 1. Builds [`ExportOptions::for_assembler`] without cloning [`crate::state::AppState`].
/// 2. Renders `.asm` and `.bin` sidecars in memory via [`render_asm_with_options`] and writes
///    them into an isolated temporary directory.
/// 3. Runs the external assembler (`64tass`, `acme`, `cl65`, or `KickAss.jar`).
/// 4. Compares the 2-byte PRG load-address header against `state.origin` and the payload
///    against `state.raw_data`.
/// 5. Deletes the temporary directory.
pub fn verify_roundtrip(state: &AppState, assembler: Assembler) -> VerifyResult {
    let asm_name = format!("verify_{}.asm", assembler_file_suffix(assembler));
    let dummy_path = Path::new(&asm_name);
    let options = ExportOptions::for_assembler(state, dummy_path, assembler);
    let bundle = render_asm_with_options(state, dummy_path, &options);
    let never_cancelled = AtomicBool::new(false);
    verify_rendered_bundle(
        assembler,
        &bundle,
        state.origin(),
        &state.raw_data,
        &state.address_map,
        state.settings.use_illegal_opcodes,
        &never_cancelled,
    )
}

/// Verifies roundtrip assembly for all four supported assemblers.
#[must_use]
pub fn verify_all_assemblers(state: &AppState) -> Vec<VerifyResult> {
    let job = prepare_verify_job(state);
    run_verify_job(&job)
}

// ---- Helper functions for verification ----

fn compare_assembled_prg(
    origin: Addr,
    expected: &[u8],
    address_map: &AddressMap,
    assembled_bytes: &[u8],
    assembler: Assembler,
) -> VerifyResult {
    let total = expected.len();
    if assembled_bytes.len() < 2 {
        let first_mismatch_offset = (!expected.is_empty()).then_some(0);
        let first_mismatch_addr =
            first_mismatch_offset.and_then(|off| address_map.offset_to_addr(off));
        return VerifyResult {
            assembler,
            success: false,
            skipped: false,
            message: format!(
                "assembled PRG is too short ({} bytes, expected 2-byte load address header)",
                assembled_bytes.len()
            ),
            diff_count: total,
            total_bytes: total,
            first_mismatch_offset,
            first_mismatch_addr,
        };
    }

    let assembled_origin = u16::from_le_bytes([assembled_bytes[0], assembled_bytes[1]]);
    // In 64tass, ACME, and KickAssembler, the origin directive sets the 2-byte PRG header.
    // In ca65, the verification linker config (`verify_ca65.cfg`, derived from `c64-asm.cfg`)
    // always writes its default `$0801` linker start address.
    let origin_matches = assembler == Assembler::Ca65 || assembled_origin == origin.0;
    let payload = &assembled_bytes[2..];
    let compare_len = total.min(payload.len());
    let common_diffs = expected
        .iter()
        .zip(payload.iter())
        .filter(|(a, b)| a != b)
        .count();
    let diff_count = common_diffs + total.abs_diff(payload.len());

    if origin_matches && diff_count == 0 && payload.len() == total {
        return VerifyResult {
            assembler,
            success: true,
            skipped: false,
            message: String::new(),
            diff_count: 0,
            total_bytes: total,
            first_mismatch_offset: None,
            first_mismatch_addr: None,
        };
    }

    let mut first_mismatch_offset = expected
        .iter()
        .zip(payload.iter())
        .position(|(a, b)| a != b);
    // If the overlapping prefix matched and the assembled output is shorter, jump to the first
    // missing byte in `expected`. If assembled output is longer with identical prefix, keep
    // `None` rather than pointing to a matching byte.
    if first_mismatch_offset.is_none() && payload.len() < total {
        first_mismatch_offset = Some(payload.len());
    }
    let first_mismatch_addr = first_mismatch_offset.and_then(|off| address_map.offset_to_addr(off));

    let mut msg = String::new();
    if !origin_matches {
        let _ = write!(
            msg,
            "load address mismatch: expected ${:04x}, got ${assembled_origin:04x}",
            origin.0
        );
    }
    if payload.len() != total {
        if !msg.is_empty() {
            msg.push_str("; ");
        }
        let _ = write!(
            msg,
            "size mismatch: original={total} assembled={}",
            payload.len()
        );
    }
    if common_diffs > 0 {
        if !msg.is_empty() {
            msg.push_str("; ");
        }
        let _ = write!(msg, "{common_diffs} of {compare_len} bytes differ");

        // List the first five differing bytes for debugging.
        let mut shown = 0;
        for (i, (a, b)) in expected.iter().zip(payload.iter()).enumerate() {
            if a != b {
                if shown < 5 {
                    if let Some(addr) = address_map.offset_to_addr(i) {
                        let _ = write!(
                            msg,
                            "\n    +${i:04x} (${addr:04x}): expected ${a:02x}, got ${b:02x}"
                        );
                    } else {
                        let _ = write!(msg, "\n    +${i:04x}: expected ${a:02x}, got ${b:02x}");
                    }
                }
                shown += 1;
            }
        }
        if shown > 5 {
            let _ = write!(msg, "\n    ... and {} more", shown - 5);
        }
    }

    VerifyResult {
        assembler,
        success: false,
        skipped: false,
        message: msg,
        diff_count,
        total_bytes: total,
        first_mismatch_offset,
        first_mismatch_addr,
    }
}

fn assembler_file_suffix(asm: Assembler) -> &'static str {
    match asm {
        Assembler::Tass64 => "64tass",
        Assembler::Acme => "acme",
        Assembler::Ca65 => "ca65",
        Assembler::Kick => "kick",
    }
}

/// Runs the external cross-assembler to produce a PRG file and returns `Ok(stderr)` on success.
fn run_assembler(
    assembler: Assembler,
    asm_file: &Path,
    prg_file: &Path,
    work_dir: &Path,
    use_illegal_opcodes: bool,
    cancelled: &AtomicBool,
) -> Result<String, AssemblerError> {
    let output = match assembler {
        Assembler::Tass64 => {
            let mut cmd = Command::new("64tass");
            cmd.arg("-C");
            if use_illegal_opcodes {
                cmd.arg("-i");
            }
            cmd.arg("-o")
                .arg(prg_file)
                .arg(asm_file)
                .current_dir(work_dir);
            run_command_with_timeout(&mut cmd, ASSEMBLER_TIMEOUT, cancelled)
        }
        Assembler::Acme => {
            let mut cmd = Command::new("acme");
            if use_illegal_opcodes {
                cmd.arg("--cpu").arg("6510");
            }
            cmd.arg("--format")
                .arg("cbm")
                .arg("-o")
                .arg(prg_file)
                .arg(asm_file)
                .current_dir(work_dir);
            run_command_with_timeout(&mut cmd, ASSEMBLER_TIMEOUT, cancelled)
        }
        Assembler::Ca65 => {
            // cl65 runs both the ca65 assembler and the ld65 linker in one step.
            // Use a custom linker config with `size = $10000 - %S` instead of `c64-asm.cfg`
            // (`size = $D000 - %S`) so valid 52 KB-64 KB binaries link cleanly.
            const CA65_FULL_MEM_CFG: &str = "\
FEATURES {
    STARTADDRESS: default = $0801;
}
SYMBOLS {
    __LOADADDR__: type = import;
}
MEMORY {
    ZP:       file = \"\", start = $0002,  size = $00FE,      define = yes;
    LOADADDR: file = %O, start = %S - 2, size = $0002;
    MAIN:     file = %O, start = %S,     size = $10000 - %S;
}
SEGMENTS {
    ZEROPAGE: load = ZP,       type = zp,  optional = yes;
    LOADADDR: load = LOADADDR, type = ro;
    EXEHDR:   load = MAIN,     type = ro,  optional = yes;
    CODE:     load = MAIN,     type = rw;
    RODATA:   load = MAIN,     type = ro,  optional = yes;
    DATA:     load = MAIN,     type = rw,  optional = yes;
    BSS:      load = MAIN,     type = bss, optional = yes, define = yes;
}
";
            let cfg_path = work_dir.join("verify_ca65.cfg");
            fs::write(&cfg_path, CA65_FULL_MEM_CFG).and_then(|()| {
                let mut cmd = Command::new("cl65");
                cmd.arg("-t").arg("c64");
                if use_illegal_opcodes {
                    cmd.arg("--cpu").arg("6502X");
                }
                cmd.arg("-C")
                    .arg(&cfg_path)
                    .arg(asm_file)
                    .arg("-o")
                    .arg(prg_file)
                    .current_dir(work_dir);
                run_command_with_timeout(&mut cmd, ASSEMBLER_TIMEOUT, cancelled)
            })
        }
        Assembler::Kick => {
            // Resolve relative KICKASS_JAR paths before changing current_dir to work_dir.
            let raw_jar = env::var("KICKASS_JAR").unwrap_or_else(|_| "KickAss.jar".to_string());
            let jar_path = fs::canonicalize(&raw_jar).unwrap_or_else(|_| PathBuf::from(&raw_jar));
            let mut cmd = Command::new("java");
            cmd.arg("-jar")
                .arg(&jar_path)
                .arg(asm_file)
                .arg("-o")
                .arg(prg_file)
                .current_dir(work_dir);
            run_command_with_timeout(&mut cmd, ASSEMBLER_TIMEOUT, cancelled)
        }
    };

    match output {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            if out.status.success() {
                Ok(stderr)
            } else {
                // KickAssembler reports "Unable to access jarfile" when the jar is not installed.
                if stderr.contains("Unable to access jarfile")
                    || stdout.contains("Unable to access jarfile")
                {
                    return Err(AssemblerError::NotFound(format!(
                        "{assembler} not found in PATH (skipped)"
                    )));
                }
                Err(AssemblerError::Failed(format!(
                    "assembler exited with {}\nstdout: {}\nstderr: {}",
                    out.status, stdout, stderr
                )))
            }
        }
        Err(e) => {
            if e.kind() == ErrorKind::NotFound {
                Err(AssemblerError::NotFound(format!(
                    "{assembler} not found in PATH (skipped)"
                )))
            } else {
                Err(AssemblerError::Failed(format!(
                    "failed to execute {assembler}: {e}"
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        Addr, AddressMap, AddressRegion, AppState, Assembler, BlockType, EnumDefinition, Location,
        OffsetRadix, RegionId, RegionKind, SymbolicOffset, SymbolicOffsetBase, TargetSpace,
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    #[test]
    fn test_compare_assembled_prg_checks_load_address_header_and_payload() {
        let origin = Addr(0x0801);
        let map = AddressMap::new(origin);
        let payload = [0xA9, 0x00, 0x60];

        // 1. Valid 2-byte little-endian load address ($0801 -> 01 08) + matching payload
        let valid_prg = [0x01, 0x08, 0xA9, 0x00, 0x60];
        let ok_res = compare_assembled_prg(origin, &payload, &map, &valid_prg, Assembler::Tass64);
        assert!(ok_res.success);
        assert!(!ok_res.skipped);
        assert_eq!(ok_res.diff_count, 0);
        assert_eq!(ok_res.first_mismatch_offset, None);
        assert_eq!(ok_res.first_mismatch_addr, None);

        // 2. Wrong load address ($1000 -> 00 10) with matching payload must fail verification
        let wrong_origin_prg = [0x00, 0x10, 0xA9, 0x00, 0x60];
        let bad_origin =
            compare_assembled_prg(origin, &payload, &map, &wrong_origin_prg, Assembler::Tass64);
        assert!(!bad_origin.success);
        assert!(
            bad_origin
                .message
                .contains("load address mismatch: expected $0801, got $1000"),
            "Unexpected message: {}",
            bad_origin.message
        );

        // 3. Payload byte mismatch records exact first_mismatch_offset and first_mismatch_addr
        let bad_byte_prg = [0x01, 0x08, 0xA9, 0xFF, 0x60];
        let bad_byte =
            compare_assembled_prg(origin, &payload, &map, &bad_byte_prg, Assembler::Tass64);
        assert!(!bad_byte.success);
        assert_eq!(bad_byte.diff_count, 1);
        assert_eq!(bad_byte.first_mismatch_offset, Some(1));
        assert_eq!(bad_byte.first_mismatch_addr, Some(Addr(0x0802)));

        // 4. Truncated PRG (< 2 bytes) must fail verification
        let truncated_prg = [0x01];
        let short_res =
            compare_assembled_prg(origin, &payload, &map, &truncated_prg, Assembler::Tass64);
        assert!(!short_res.success);
        assert!(short_res.message.contains("assembled PRG is too short"));
    }

    #[test]
    fn test_verify_roundtrip_preserves_enums_without_cloning_state() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // LDA #$00, LDX #$01, LDY #$02, RTS
        state.raw_data = vec![0xA9, 0x00, 0xA2, 0x01, 0xA0, 0x02, 0x60];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.settings.assembler = Assembler::Tass64;

        // 1. Project enum (`state.enums`) at $1000
        let mut proj_variants = BTreeMap::new();
        proj_variants.insert(0, "PROJ_BLACK".to_string());
        state.enums.insert(
            "ProjectColors".to_string(),
            EnumDefinition {
                name: "ProjectColors".to_string(),
                description: None,
                variants: proj_variants,
                source_file: None,
            },
        );
        state.annotations.update(Location::Offset(0), |e| {
            e.enum_usage = Some("ProjectColors".to_string());
        });

        // 2. User global enum (`state.user_global_enums`) at $1002
        let mut global_variants = BTreeMap::new();
        global_variants.insert(1, "MODE_PLAY".to_string());
        state.user_global_enums.insert(
            "GlobalModes".to_string(),
            EnumDefinition {
                name: "GlobalModes".to_string(),
                description: None,
                variants: global_variants,
                source_file: None,
            },
        );
        state.annotations.update(Location::Offset(2), |e| {
            e.enum_usage = Some("GlobalModes".to_string());
        });

        // 3. Builtin enum (`state.builtin_enums`) at $1004
        let mut builtin_variants = BTreeMap::new();
        builtin_variants.insert(2, "FLAG_ACTIVE".to_string());
        state.builtin_enums.insert(
            "BuiltinFlags".to_string(),
            EnumDefinition {
                name: "BuiltinFlags".to_string(),
                description: None,
                variants: builtin_variants,
                source_file: None,
            },
        );
        state.annotations.update(Location::Offset(4), |e| {
            e.enum_usage = Some("BuiltinFlags".to_string());
        });

        let dummy_path = Path::new("verify_enums.asm");

        for &asm in Assembler::all() {
            // Verify in-memory rendering preserves all three enum pools without mutating `state`
            let options = ExportOptions::for_assembler(&state, dummy_path, asm);
            let bundle = render_asm_with_options(&state, dummy_path, &options);
            assert!(
                bundle.primary_content.contains("PROJ_BLACK"),
                "{asm} rendered output missing ProjectColors::PROJ_BLACK:\n{}",
                bundle.primary_content
            );
            assert!(
                bundle.primary_content.contains("MODE_PLAY"),
                "{asm} rendered output missing GlobalModes::MODE_PLAY:\n{}",
                bundle.primary_content
            );
            assert!(
                bundle.primary_content.contains("FLAG_ACTIVE"),
                "{asm} rendered output missing BuiltinFlags::FLAG_ACTIVE:\n{}",
                bundle.primary_content
            );
            assert_eq!(state.settings.assembler, Assembler::Tass64);

            // Verify actual roundtrip assembly when assembler binary is installed
            let result = verify_roundtrip(&state, asm);
            if result.message.contains("not found in PATH") {
                continue;
            }
            assert!(
                result.success,
                "{asm} roundtrip failed for binary with enums: {}",
                result.message
            );
            assert_eq!(result.diff_count, 0);
        }
    }

    fn assert_roundtrip_all_available_assemblers(state: &AppState, label: &str) {
        for &asm in Assembler::all() {
            let result = verify_roundtrip(state, asm);
            if result.message.contains("not found in PATH") {
                continue;
            }
            assert!(
                result.success,
                "{asm} roundtrip failed for {label}: {}",
                result.message
            );
            assert_eq!(
                result.diff_count, 0,
                "{asm} diff_count non-zero for {label}"
            );
        }
    }

    #[test]
    fn test_verify_v1_single_relocated_stub_with_pre_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // Base [0..15) ($0801..=$080F):
        //   0..2  ($0801): LDX #$04       (A2 04)
        //   2..5  ($0803): LDA $080F,X    (BD 0F 08) -> SymbolicOffset(PreLabel(R1), -1)
        //   5..8  ($0806): STA $0333,X    (9D 33 03)
        //   8..9  ($0809): DEX            (CA)
        //   9..11 ($080A): BNE $0803      (D0 F7)
        //  11..14 ($080C): JSR $0334      (20 34 03)
        //  14..15 ($080F): RTS            (60)
        // R1 [15..23) @ $0334..=$033B (phys $0810):
        //  15..17 ($0334): LDA #$01       (A9 01)
        //  17..19 ($0336): BNE $033B      (D0 03)
        //  19..22 ($0338): JMP $0334      (4C 34 03)
        //  22..23 ($033B): RTS            (60)
        state.raw_data = vec![
            0xA2, 0x04, 0xBD, 0x0F, 0x08, 0x9D, 0x33, 0x03, 0xCA, 0xD0, 0xF7, 0x20, 0x34, 0x03,
            0x60, 0xA9, 0x01, 0xD0, 0x03, 0x4C, 0x34, 0x03, 0x60,
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 15,
                file_end: 23,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("cassette_stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            }],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.annotations.update(Location::Offset(2), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(1)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            });
        });

        state.perform_analysis();
        assert_roundtrip_all_available_assemblers(&state, "V1 single relocated stub");
    }

    #[test]
    fn test_verify_v2_two_overlays_colliding_auto_labels_and_sidecars() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // Base [0..10) ($0801..=$080A):
        //   0..3  ($0801): LDA $080B,X  (BD 0B 08) -> R1 PreLabel
        //   3..6  ($0804): JSR $0334    (20 34 03) -> pinned to Region(R1)
        //   6..9  ($0807): LDA $0813,X  (BD 13 08) -> R2 PreLabel
        //   9..10 ($080A): RTS          (60)
        // R1 [10..18) @ $0334..=$033B (phys $080B):
        //  10..13 ($0334): JMP $0334    (4C 34 03) -> auto label s_0334_r1
        //  13..14 ($0337): RTS          (60)
        //  14..18 ($0338): ExternalFile [0xAA, 0xBB, 0xCC, 0xDD]
        // R2 [18..26) @ $0334..=$033B (phys $0813):
        //  18..21 ($0334): JMP $0334    (4C 34 03) -> auto label s_0334_r2
        //  21..22 ($0337): RTS          (60)
        //  22..26 ($0338): ExternalFile [0x11, 0x22, 0x33, 0x44]
        state.raw_data = vec![
            0xBD, 0x0B, 0x08, 0x20, 0x34, 0x03, 0xBD, 0x13, 0x08, 0x60, 0x4C, 0x34, 0x03, 0x60,
            0xAA, 0xBB, 0xCC, 0xDD, 0x4C, 0x34, 0x03, 0x60, 0x11, 0x22, 0x33, 0x44,
        ];
        let mut block_types = vec![BlockType::Code; state.raw_data.len()];
        block_types[14..18].fill(BlockType::ExternalFile);
        block_types[22..26].fill(BlockType::ExternalFile);
        state.block_types = block_types;

        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 10,
                    file_end: 18,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("overlay1".to_string()),
                    pre_label: Some("r1_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 18,
                    file_end: 26,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("overlay2".to_string()),
                    pre_label: Some("r2_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.annotations.update(Location::Offset(3), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });

        state.perform_analysis();

        let r1_lbl = state
            .labels
            .get(&Location::Offset(10))
            .and_then(|v| v.first())
            .map(|l| l.name.as_str());
        let r2_lbl = state
            .labels
            .get(&Location::Offset(18))
            .and_then(|v| v.first())
            .map(|l| l.name.as_str());
        assert!(
            r1_lbl.is_some() && r2_lbl.is_some() && r1_lbl != r2_lbl,
            "Colliding overlay auto-labels must be disambiguated: r1={r1_lbl:?}, r2={r2_lbl:?}"
        );

        assert_roundtrip_all_available_assemblers(&state, "V2 overlapping overlays + sidecars");
    }

    #[test]
    fn test_verify_v3_zero_page_relocated_forward_and_backward_refs() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        state.settings.preserve_long_bytes = true;

        // Base [0..16) ($0801..=$0810) forward ZP refs + preserve_long_bytes abs ref:
        //   0..2  : LDA $50      (A5 50) -> ZeroPage
        //   2..4  : LDA $50,X    (B5 50) -> ZeroPageX
        //   4..6  : LDA ($50,X)  (A1 50) -> IndirectX
        //   6..8  : LDA ($50),Y  (B1 50) -> IndirectY
        //   8..10 : LDX $51      (A6 51) -> ZeroPage
        //  10..12 : LDX $50,Y    (B6 50) -> ZeroPageY
        //  12..15 : LDA $0050    (AD 50 00) -> Absolute (preserve_long_bytes)
        //  15..16 : RTS          (60)
        // R1 [16..20) @ $0050..=$0053:
        //  16..18 ($0050): DataByte [0x11, 0x22]
        //  18..20 ($0052): LDA $50 (A5 50), RTS (60) -> actually make 18..21: A5 50 60!
        // Base [21..24) ($0816..=$0818) backward ZP ref:
        //  21..23 : LDA $50      (A5 50)
        //  23..24 : RTS          (60)
        state.raw_data = vec![
            0xA5, 0x50, 0xB5, 0x50, 0xA1, 0x50, 0xB1, 0x50, 0xA6, 0x51, 0xB6, 0x50, 0xAD, 0x50,
            0x00, 0x60, 0x11, 0x22, 0xA5, 0x50, 0x60, 0xA5, 0x50, 0x60,
        ];
        let mut block_types = vec![BlockType::Code; state.raw_data.len()];
        block_types[16] = BlockType::DataByte;
        block_types[17] = BlockType::DataByte;
        state.block_types = block_types;

        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 16,
                file_end: 21,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0050),
                },
                name: Some("zp_block".to_string()),
                pre_label: Some("zp_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            }],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.perform_analysis();
        assert_roundtrip_all_available_assemblers(&state, "V3 zero-page forward/backward refs");
    }

    #[test]
    fn test_verify_v4_adjacent_regions_non_addressable_base_resume_and_eof() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // [0..2)   Base ($0801): NOP, RTS
        // [2..6)   R1 ($0334) with PreLabel: LDA #$01, JMP $0334 -> wait: 2+3=5 bytes! Make [2..7): A9 01 4C 34 03
        // [7..12)  R2 ($0400) with PreLabel: LDA #$02, JMP $0400 (A9 02 4C 00 04)
        // [12..16) R3 (NonAddressable): DE AD BE EF
        // [16..18) Base ($0811): NOP, RTS (EA 60)
        // [18..22) R4 ($0500) ending at EOF with PreLabel: LDA #$03, RTS (A9 03 60 EA)
        state.raw_data = vec![
            0xEA, 0x60, 0xA9, 0x01, 0x4C, 0x34, 0x03, 0xA9, 0x02, 0x4C, 0x00, 0x04, 0xDE, 0xAD,
            0xBE, 0xEF, 0xEA, 0x60, 0xA9, 0x03, 0x60, 0xEA,
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 2,
                    file_end: 7,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r1".to_string()),
                    pre_label: Some("r1_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 7,
                    file_end: 12,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0400),
                    },
                    name: Some("r2".to_string()),
                    pre_label: Some("r2_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(3),
                    file_start: 12,
                    file_end: 16,
                    kind: RegionKind::NonAddressable,
                    name: Some("na_pad".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(4),
                    file_start: 18,
                    file_end: 22,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0500),
                    },
                    name: Some("r4_eof".to_string()),
                    pre_label: Some("r4_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.perform_analysis();
        assert_roundtrip_all_available_assemblers(
            &state,
            "V4 adjacent R1->R2->NonAddressable->Base->R4(EOF)",
        );
    }

    #[test]
    fn test_verify_v5_1541_disallow_outward_isolated_externals() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // Base [0..6) ($0801..=$0806):
        //   0..3 : LDA $1800 (AD 00 18) -> Base external $1800
        //   3..5 : LDA $FC   (A5 FC)    -> Base external $00FC
        //   5..6 : RTS       (60)
        // R3 [6..12) @ $0500 (disallow_inward = true, disallow_outward = true):
        //   6..9 : LDA $1800 (AD 00 18) -> Isolated(R3) external $1800
        //   9..11: LDA $FC   (A5 FC)    -> Isolated(R3) external $00FC
        //  11..12: RTS       (60)
        state.raw_data = vec![
            0xAD, 0x00, 0x18, 0xA5, 0xFC, 0x60, 0xAD, 0x00, 0x18, 0xA5, 0xFC, 0x60,
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(3),
                file_start: 6,
                file_end: 12,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0500),
                },
                name: Some("drive_1541".to_string()),
                pre_label: Some("drive_src".to_string()),
                disallow_inward: true,
                disallow_outward: true,
            }],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.perform_analysis();
        assert_roundtrip_all_available_assemblers(&state, "V5 1541 disallow_outward isolation");
    }

    #[test]
    fn test_verify_v6_non_addressable_with_pre_label_referenced_from_base() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // Base [0..4) ($0801..=$0804):
        //   0..3 : LDA $080A,X  (BD 0A 08) -> forward ref to R2 NonAddressable PreLabel `na_blob`
        //   3..4 : RTS          (60)
        // R1 [4..10) Relocated @ $0334..=$0339 (phys $0805..=$080A):
        //   4..7 : JMP $0334    (4C 34 03)
        //   7..9 : LDA #$01     (A9 01)
        //   9..10: RTS          (60)
        // R2 [10..14) NonAddressable (phys $080B..=$080E, pre_label = "na_blob"):
        //  10..14: [0xDE, 0xAD, 0xBE, 0xEF]
        // Base [14..18) ($080F..=$0812):
        //  14..17: LDA $080B,X  (BD 0B 08) -> backward ref to R2 NonAddressable PreLabel `na_blob`
        //  17..18: RTS          (60)
        state.raw_data = vec![
            0xBD, 0x0A, 0x08, 0x60, 0x4C, 0x34, 0x03, 0xA9, 0x01, 0x60, 0xDE, 0xAD, 0xBE, 0xEF,
            0xBD, 0x0B, 0x08, 0x60,
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 4,
                    file_end: 10,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("reloc_stub".to_string()),
                    pre_label: Some("reloc_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 10,
                    file_end: 14,
                    kind: RegionKind::NonAddressable,
                    name: Some("blob".to_string()),
                    pre_label: Some("na_blob".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(2)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            });
        });

        state.perform_analysis();
        assert_roundtrip_all_available_assemblers(
            &state,
            "V6 Relocated -> NonAddressable(with pre_label) -> BaseSpace",
        );
    }

    #[test]
    fn test_verify_ca65_accepts_large_binary_above_51kb() {
        if Command::new("cl65").arg("--version").output().is_err() {
            return;
        }
        let mut state = AppState::new();
        // 56 KB payload at $0801 ($0801..=$E800) exceeds stock `c64-asm.cfg` `$D000` limit.
        state
            .load_binary(Addr(0x0801), vec![0xEA; 56 * 1024])
            .expect("load 56 KB binary");
        state.block_types = vec![BlockType::DataByte; state.raw_data.len()];
        state.perform_analysis();

        let res = verify_roundtrip(&state, Assembler::Ca65);
        assert!(
            res.success,
            "56 KB binary must verify under ca65: {}",
            res.message
        );
    }

    #[test]
    fn test_temp_dir_guard_creates_exclusive_dir_and_drops_cleanly() {
        let guard = TempDirGuard::create("r2000_guard_test").expect("create temp dir guard");
        let dir_path = guard.path().to_path_buf();
        assert!(
            dir_path.is_dir(),
            "temp dir must exist while guard is alive"
        );
        fs::write(dir_path.join("probe.txt"), b"ok").expect("write file inside guarded dir");
        drop(guard);
        assert!(
            !dir_path.exists(),
            "temp dir must be removed when guard is dropped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_command_with_timeout_kills_hanging_child() {
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let started = Instant::now();
        let never_cancelled = AtomicBool::new(false);
        let err = run_command_with_timeout(&mut cmd, Duration::from_millis(50), &never_cancelled)
            .expect_err("sleep 10 should time out in 50ms");
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout should kill child well before 10s elapsed"
        );
    }

    #[test]
    fn test_verify_roundtrip_scoped_zero_page_variable_aliases_all_assemblers() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.preserve_long_bytes = true;
        // Scope 1 [0..=9] ($1000..=$1009):
        //   0..2  : LDA $FB         (A5 FB) -> src_ptr
        //   2..5  : LDA $00FB       (AD FB 00) -> forced absolute src_ptr
        //   5..7  : LDA ($FB),Y     (B1 FB) -> (src_ptr),y
        //   7..9  : STA $FC         (85 FC) -> tmp
        //   9..10 : RTS             (60)
        // Scope 2 [10..=14] ($100A..=$100E):
        //  10..12 : LDA $FD         (A5 FD) -> src_ptr (same alias name, different ZP addr!)
        //  12..14 : STA $FE         (85 FE) -> tmp
        //  14..15 : RTS             (60)
        // Outside scopes [15..=17] ($100F..=$1011):
        //  15..17 : LDA $FB         (A5 FB) -> global zpa_fb / global_fb
        //  17..18 : RTS             (60)
        state.raw_data = vec![
            0xA5, 0xFB, 0xAD, 0xFB, 0x00, 0xB1, 0xFB, 0x85, 0xFC, 0x60, 0xA5, 0xFD, 0x85, 0xFE,
            0x60, 0xA5, 0xFB, 0x60,
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let scope1_vars = BTreeMap::from([
            (Addr(0x00FB), "src_ptr".to_string()),
            (Addr(0x00FC), "tmp".to_string()),
        ]);
        let scope2_vars = BTreeMap::from([
            (Addr(0x00FD), "src_ptr".to_string()),
            (Addr(0x00FE), "tmp".to_string()),
        ]);
        state
            .create_add_scope_command_with_vars(0, 9, &scope1_vars)
            .expect("add scope 1")
            .command
            .apply(&mut state);
        state
            .create_add_scope_command_with_vars(10, 14, &scope2_vars)
            .expect("add scope 2")
            .command
            .apply(&mut state);
        state.perform_analysis();

        let dummy_path = Path::new("scoped_zp_vars.asm");
        for &asm in Assembler::all() {
            let options = ExportOptions::for_assembler(&state, dummy_path, asm);
            let bundle = render_asm_with_options(&state, dummy_path, &options);
            if asm == Assembler::Acme {
                assert!(
                    !bundle.primary_content.contains("src_ptr ="),
                    "ACME omits scopes and must not emit conflicting scoped equates:\n{}",
                    bundle.primary_content
                );
            } else {
                assert!(
                    bundle.primary_content.contains("src_ptr = $fb"),
                    "{asm} output missing scope 1 alias `src_ptr = $fb`:\n{}",
                    bundle.primary_content
                );
                assert!(
                    bundle.primary_content.contains("src_ptr = $fd"),
                    "{asm} output missing scope 2 alias `src_ptr = $fd`:\n{}",
                    bundle.primary_content
                );
                assert!(
                    bundle.primary_content.contains("(src_ptr),y"),
                    "{asm} output missing `(src_ptr),y`:\n{}",
                    bundle.primary_content
                );
            }
        }

        assert_roundtrip_all_available_assemblers(&state, "scoped ZP variable aliases");
    }

    #[test]
    fn test_compare_assembled_prg_size_mismatch_non_addressable_and_cancellation() {
        use crate::state::{AddressRegion, RegionId, RegionKind};

        let mut tmp_state = AppState::new();
        tmp_state
            .load_binary(Addr(0x1000), vec![0xEA; 5])
            .expect("load 5-byte binary");
        tmp_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 4,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add non-addressable region")
            .apply(&mut tmp_state);
        let amap = tmp_state.address_map.clone();

        // 1. Shorter assembled output with matching prefix -> no bogus "N of M" (N > M) message.
        let expected = [0xA9, 0x00, 0x60, 0xEA, 0xEA];
        let shorter = [0x00, 0x10, 0xA9, 0x00];
        let res_short =
            compare_assembled_prg(Addr(0x1000), &expected, &amap, &shorter, Assembler::Tass64);
        assert!(!res_short.success);
        assert!(
            res_short
                .message
                .contains("size mismatch: original=5 assembled=2")
        );
        assert!(
            !res_short.message.contains("of 2 bytes differ"),
            "identical prefix must not print byte-diff count: {}",
            res_short.message
        );
        assert_eq!(res_short.first_mismatch_offset, Some(2));
        // Offset 2 is NonAddressable, so first_mismatch_addr must be None (never fabricated $1002!).
        assert_eq!(res_short.first_mismatch_addr, None);

        // 2. Longer assembled output with matching prefix -> first_mismatch_offset must be None
        //    (never point to a matching byte!).
        let longer = [0x00, 0x10, 0xA9, 0x00, 0x60, 0xEA, 0xEA, 0xFF, 0xFF];
        let res_long =
            compare_assembled_prg(Addr(0x1000), &expected, &amap, &longer, Assembler::Acme);
        assert!(!res_long.success);
        assert_eq!(res_long.first_mismatch_offset, None);
        assert_eq!(res_long.first_mismatch_addr, None);

        // 3. Truncated PRG (< 2 bytes) inside NonAddressable offset 0 -> first_mismatch_addr is None.
        let trunc = [0x00];
        let res_trunc =
            compare_assembled_prg(Addr(0x1000), &expected, &amap, &trunc, Assembler::Kick);
        assert_eq!(res_trunc.first_mismatch_offset, Some(0));
        assert_eq!(res_trunc.first_mismatch_addr, None);

        // 4. Display uses `⊘` for skipped results, and pre-cancelled `run_verify_job_cancellable`
        //    aborts immediately without spawning any assembler.
        let skipped = VerifyResult {
            assembler: Assembler::Kick,
            success: false,
            skipped: true,
            message: "not found".to_string(),
            diff_count: 0,
            total_bytes: 5,
            first_mismatch_offset: None,
            first_mismatch_addr: None,
        };
        assert!(skipped.to_string().contains('⊘'));

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0x60])
            .expect("load 1-byte binary");
        let job = prepare_verify_job(&state);
        let cancelled = AtomicBool::new(true);
        assert!(run_verify_job_cancellable(&job, &cancelled).is_none());
    }
}
