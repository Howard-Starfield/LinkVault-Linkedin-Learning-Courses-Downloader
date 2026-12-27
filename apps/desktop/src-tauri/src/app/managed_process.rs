//! App-owned managed process port for bundled external helpers.
//!
//! Provider code can select only a typed helper kind and typed arguments. It
//! cannot submit an executable path, shell string, or generic command. Helper
//! paths are resolved from packaged resources and verified against the embedded
//! lock. Windows launches are suspended, assigned to a kill-on-close Job Object,
//! connected to bounded readers, and only then resumed.

mod control;
pub use control::*;
#[cfg(any(windows, test))]
mod stdout_lines;

#[cfg(windows)]
use crate::app::safe_output_filesystem::{
    HelperTempCapability, HelperTempCleanupRecovery, SafeOutputError,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::Duration;
use thiserror::Error;

const EMBEDDED_HELPER_LOCK: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/third-party/youtube-helpers-lock.json"
));

// Internal Y0-Y3 execution is admitted only after the ready lock, identity-held
// delegated-helper verification, exact output reuse, FFprobe validation, and
// the complete hostile-process/native shutdown suite have passed review.
// Public packaging remains governed by the separate Y-PUBLIC-REVIEW decision.
const EXECUTION_HARDENING_COMPLETE: bool = true;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperKind {
    YouTubeYtDlp,
    YouTubeFfmpeg,
}

/// Runtime-owned cancellation and cleanup-registration boundary for one
/// managed helper invocation.  Provider code cannot accidentally provide a
/// run control and an unrelated discovery cancellation flag together.
#[derive(Clone, Copy)]
pub enum ManagedProcessContext<'a> {
    Run(&'a TransientRunControl),
    Discovery(&'a DiscoveryOperation),
}

#[cfg(windows)]
impl ManagedProcessContext<'_> {
    fn control(&self) -> Option<&TransientRunControl> {
        match self {
            Self::Run(control) => Some(control),
            Self::Discovery(_) => None,
        }
    }

    fn discovery_cancel(&self) -> Option<Arc<AtomicBool>> {
        match self {
            Self::Run(_) => None,
            Self::Discovery(operation) => operation.cancellation_flag(),
        }
    }

    fn register_cleanup_verifier(
        &self,
        verifier: Arc<dyn TransientCleanupVerifier>,
    ) -> Result<(), TransientRuntimeError> {
        match self {
            Self::Run(control) => control.register_cleanup_verifier(verifier),
            Self::Discovery(operation) => operation.register_cleanup_verifier(verifier),
        }
    }

    fn reserve_cleanup(&self) -> Result<control::CleanupSlot<'_>, ManagedProcessError> {
        let registry = match self {
            Self::Run(control) => &control.cleanup,
            Self::Discovery(operation) => &operation.cleanup,
        };
        registry.reserve().ok_or_else(|| {
            self.fail_closed_discovery();
            ManagedProcessError::HelperTemp(
                "Previous helper workspaces could not be cleaned. Close other apps and try again."
                    .into(),
            )
        })
    }

    fn fail_closed_discovery(&self) {
        if let Self::Discovery(operation) = self {
            operation.request_cancel();
        }
    }
}

/// Receives each complete stdout line (terminator removed) on the calling
/// thread while the helper is still running.
type StdoutLineObserver<'a> = &'a mut dyn FnMut(&str);

#[derive(Clone, Debug)]
pub struct ManagedProcessSpec {
    helper: HelperKind,
    pub args: Vec<OsString>,
    pub stdout_limit: usize,
    pub stderr_limit: usize,
    pub timeout: Duration,
}

impl ManagedProcessSpec {
    pub fn youtube_ytdlp(
        args: Vec<OsString>,
        stdout_limit: usize,
        stderr_limit: usize,
        timeout: Duration,
    ) -> Self {
        Self {
            helper: HelperKind::YouTubeYtDlp,
            args,
            stdout_limit,
            stderr_limit,
            timeout,
        }
    }

    pub fn youtube_ffmpeg(
        args: Vec<OsString>,
        stdout_limit: usize,
        stderr_limit: usize,
        timeout: Duration,
    ) -> Self {
        Self {
            helper: HelperKind::YouTubeFfmpeg,
            args,
            stdout_limit,
            stderr_limit,
            timeout,
        }
    }

    #[cfg(feature = "youtube-process-test")]
    pub fn for_test(
        executable: PathBuf,
        args: Vec<OsString>,
        stdout_limit: usize,
        stderr_limit: usize,
        timeout: Duration,
    ) -> TestManagedProcessSpec {
        TestManagedProcessSpec {
            executable,
            spec: Self::youtube_ytdlp(args, stdout_limit, stderr_limit, timeout),
            fault: TestManagedProcessFault::None,
        }
    }
}

#[cfg(feature = "youtube-process-test")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestManagedProcessFault {
    None,
    BeforeJobAssignment,
    ReaderStartup,
    Resume,
    CreationAfterRoot,
    CreationBeforeRoot,
    CleanupAfterSupervisor,
}

#[cfg(feature = "youtube-process-test")]
#[derive(Clone, Debug)]
pub struct TestManagedProcessSpec {
    pub executable: PathBuf,
    pub spec: ManagedProcessSpec,
    pub fault: TestManagedProcessFault,
}

#[cfg(feature = "youtube-process-test")]
impl TestManagedProcessSpec {
    pub fn with_fault(mut self, fault: TestManagedProcessFault) -> Self {
        self.fault = fault;
        self
    }
}

#[cfg(feature = "youtube-process-test")]
pub struct TestVerifiedExecutable {
    _verified: VerifiedExecutable,
}

#[cfg(feature = "youtube-process-test")]
pub fn lock_test_executable(
    executable: PathBuf,
    expected_digest: &str,
) -> Result<TestVerifiedExecutable, ManagedProcessError> {
    let expected_size = fs::metadata(&executable)
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?
        .len();
    let verified =
        open_pinned_executable(executable, expected_digest, expected_digest, expected_size)?;
    verified.verify_contents()?;
    Ok(TestVerifiedExecutable {
        _verified: verified,
    })
}

#[derive(Debug)]
pub struct ManagedProcessOutput {
    pub status: std::process::ExitStatus,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ManagedProcessError {
    #[error("helper integrity validation failed: {0}")]
    Integrity(String),
    #[error("helper process containment failed: {0}")]
    ProcessContainment(String),
    #[error("failed to start trusted helper: {0}")]
    Start(String),
    #[error("helper output was not valid UTF-8")]
    InvalidUtf8,
    #[error("helper output reader failed: {0}")]
    Reader(String),
    #[error("helper process wait failed: {0}")]
    Wait(String),
    #[error("helper temporary workspace validation or cleanup failed: {0}")]
    HelperTemp(String),
    #[error("managed helper execution is unsupported on this platform")]
    UnsupportedPlatform,
}

#[derive(Clone, Debug)]
pub struct HelperIdentity {
    pub digest: String,
}

/// A helper executable pinned by an open, write-denying handle.
///
/// Opening it checks the file's type, size, and PE header and records the
/// approved SHA-256 it must have, but does not read its contents.  The
/// contents are hashed by [`VerifiedExecutable::verify_contents`], which each
/// launch (before the process is created) and `helper_identity` call exactly
/// once on this same handle.
pub(super) struct VerifiedExecutable {
    path: PathBuf,
    _file: File,
    /// Approved SHA-256 (lowercase) from the signed manifest or reviewed lock.
    digest: String,
    lock_digest: String,
    size: u64,
    #[cfg(windows)]
    volume_serial_number: u32,
    #[cfg(windows)]
    file_index: u64,
}

impl VerifiedExecutable {
    /// Re-checks the pinned handle's type, size, and file identity and hashes
    /// its contents once against the approved digest.  This is the only content
    /// pass a launch makes per helper file.  It runs on the exact handle that
    /// is held open against writes, after the temp workspace is validated and
    /// BEFORE any process is created, so corrupt bytes are never handed to
    /// `CreateProcessW`.
    pub(super) fn verify_contents(&self) -> Result<(), ManagedProcessError> {
        self.check_identity()?;
        let mut recheck = self
            ._file
            .try_clone()
            .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
        let digest = digest_reader(&mut recheck)
            .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
        if digest != self.digest {
            return Err(ManagedProcessError::Integrity(
                "helper digest does not match the approved helper lock".to_string(),
            ));
        }
        Ok(())
    }

    /// Cheap re-check, without reading contents, that the pinned handle still
    /// names the same regular file of the same size.  A launch repeats it after
    /// the process is assigned to its job, as the write-denying handle makes a
    /// content change impossible once `verify_contents` has passed.
    pub(super) fn check_identity(&self) -> Result<(), ManagedProcessError> {
        let metadata = self
            ._file
            .metadata()
            .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
        if metadata_is_reparse(&metadata) || !metadata.is_file() || metadata.len() != self.size {
            return Err(ManagedProcessError::Integrity(
                "verified helper identity changed before launch".to_string(),
            ));
        }
        #[cfg(windows)]
        {
            let (volume_serial_number, file_index) = windows_file_identity(&self._file)?;
            if volume_serial_number != self.volume_serial_number || file_index != self.file_index {
                return Err(ManagedProcessError::Integrity(
                    "verified helper file identity changed before launch".to_string(),
                ));
            }
        }
        Ok(())
    }
}

struct VerifiedHelperSet {
    ytdlp: VerifiedExecutable,
    deno: VerifiedExecutable,
    ffmpeg: VerifiedExecutable,
}

impl VerifiedHelperSet {
    fn lock_digest(&self) -> &str {
        &self.ytdlp.lock_digest
    }

    fn identities(&self) -> [&VerifiedExecutable; 3] {
        [&self.ytdlp, &self.deno, &self.ffmpeg]
    }

    fn executable(&self, kind: HelperKind) -> &VerifiedExecutable {
        match kind {
            HelperKind::YouTubeYtDlp => &self.ytdlp,
            HelperKind::YouTubeFfmpeg => &self.ffmpeg,
        }
    }

    fn apply_controlled_args(&self, kind: HelperKind, spec: &mut ManagedProcessSpec) {
        if !matches!(kind, HelperKind::YouTubeYtDlp) {
            return;
        }
        let ffmpeg_directory = self
            .ffmpeg
            .path
            .parent()
            .expect("packaged FFmpeg has an install directory");
        let controlled = [
            OsString::from("--js-runtimes"),
            OsString::from(format!("deno:{}", self.deno.path.display())),
            OsString::from("--ffmpeg-location"),
            ffmpeg_directory.as_os_str().to_os_string(),
        ];
        spec.args.splice(0..0, controlled);
    }
}

/// Resolves the helper set and proves its contents match the approved digests,
/// reading each helper file exactly once.
pub fn helper_identity(kind: HelperKind) -> Result<HelperIdentity, ManagedProcessError> {
    ensure_execution_hardened()?;
    let verified = resolve_helpers(kind)?;
    identity_of(&verified)
}

fn identity_of(helpers: &VerifiedHelperSet) -> Result<HelperIdentity, ManagedProcessError> {
    for executable in helpers.identities() {
        executable.verify_contents()?;
    }
    Ok(HelperIdentity {
        digest: helpers.lock_digest().to_string(),
    })
}

pub fn run(
    spec: ManagedProcessSpec,
    context: ManagedProcessContext<'_>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    run_observed(spec, context, None)
}

/// Like [`run`], but also hands every complete stdout line to `on_line` while
/// the helper runs, so a caller can report live progress.
///
/// Lines are delivered in order on the calling thread, at most one supervisor
/// poll interval after the helper wrote them. Delivery is best effort and
/// bounded: lines longer than 4 KiB are dropped, and if the caller falls far
/// behind the newest lines are dropped rather than buffered. The captured
/// [`ManagedProcessOutput::stdout`] and its size limit are unchanged, and lines
/// keep flowing after that limit is reached.
pub fn run_with_stdout_lines(
    spec: ManagedProcessSpec,
    context: ManagedProcessContext<'_>,
    on_line: &mut dyn FnMut(&str),
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    run_observed(spec, context, Some(on_line))
}

fn run_observed(
    mut spec: ManagedProcessSpec,
    context: ManagedProcessContext<'_>,
    observer: Option<StdoutLineObserver<'_>>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    ensure_execution_hardened()?;
    let kind = spec.helper;
    // Resolving pins the helper files but does not read them: the supervisor
    // hashes each pinned handle once, right before it creates the process.
    let verified = resolve_helpers(kind)?;
    verified.apply_controlled_args(kind, &mut spec);
    let executable = verified.executable(kind).path.clone();
    let identities = verified.identities();
    run_resolved(
        executable,
        &identities,
        spec,
        Some(context),
        TestFaultSelection::None,
        observer,
    )
}

fn ensure_execution_hardened() -> Result<(), ManagedProcessError> {
    if EXECUTION_HARDENING_COMPLETE {
        return Ok(());
    }
    Err(ManagedProcessError::Integrity(
        "managed helper execution is disabled until identity-held verification, delegated-helper pinning, and native shutdown tests pass review"
            .to_string(),
    ))
}

#[cfg(feature = "youtube-process-test")]
pub fn run_test(
    test_spec: TestManagedProcessSpec,
    context: Option<ManagedProcessContext<'_>>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    let fault = match test_spec.fault {
        TestManagedProcessFault::None => TestFaultSelection::None,
        TestManagedProcessFault::BeforeJobAssignment => TestFaultSelection::BeforeJobAssignment,
        TestManagedProcessFault::ReaderStartup => TestFaultSelection::ReaderStartup,
        TestManagedProcessFault::Resume => TestFaultSelection::Resume,
        TestManagedProcessFault::CreationAfterRoot => TestFaultSelection::CreationAfterRoot,
        TestManagedProcessFault::CreationBeforeRoot => TestFaultSelection::CreationBeforeRoot,
        TestManagedProcessFault::CleanupAfterSupervisor => {
            TestFaultSelection::CleanupAfterSupervisor
        }
    };
    require_cleanup_context(fault, context.as_ref())?;
    if matches!(
        fault,
        TestFaultSelection::CreationAfterRoot | TestFaultSelection::CreationBeforeRoot
    ) {
        return Err(ManagedProcessError::Integrity(
            "creation cleanup test faults require run_test_in_parent".to_string(),
        ));
    }
    run_resolved(
        test_spec.executable,
        &[],
        test_spec.spec,
        context,
        fault,
        None,
    )
}

/// Test twin of [`run_with_stdout_lines`] for a fixture executable.
#[cfg(feature = "youtube-process-test")]
pub fn run_test_with_stdout_lines(
    test_spec: TestManagedProcessSpec,
    context: Option<ManagedProcessContext<'_>>,
    on_line: &mut dyn FnMut(&str),
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    run_resolved(
        test_spec.executable,
        &[],
        test_spec.spec,
        context,
        TestFaultSelection::None,
        Some(on_line),
    )
}

#[cfg(feature = "youtube-process-test")]
pub fn run_test_in_parent(
    test_spec: TestManagedProcessSpec,
    parent: &Path,
    context: Option<ManagedProcessContext<'_>>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    let fault = match test_spec.fault {
        TestManagedProcessFault::None => TestFaultSelection::None,
        TestManagedProcessFault::BeforeJobAssignment => TestFaultSelection::BeforeJobAssignment,
        TestManagedProcessFault::ReaderStartup => TestFaultSelection::ReaderStartup,
        TestManagedProcessFault::Resume => TestFaultSelection::Resume,
        TestManagedProcessFault::CreationAfterRoot => TestFaultSelection::CreationAfterRoot,
        TestManagedProcessFault::CreationBeforeRoot => TestFaultSelection::CreationBeforeRoot,
        TestManagedProcessFault::CleanupAfterSupervisor => {
            TestFaultSelection::CleanupAfterSupervisor
        }
    };
    require_cleanup_context(fault, context.as_ref())?;
    #[cfg(windows)]
    {
        let _slot = context
            .as_ref()
            .map(ManagedProcessContext::reserve_cleanup)
            .transpose()?;
        let capability = match fault {
            TestFaultSelection::CreationAfterRoot => {
                HelperTempCapability::create_for_test_creation_failure(parent, true)
            }
            TestFaultSelection::CreationBeforeRoot => {
                HelperTempCapability::create_for_test_creation_failure(parent, false)
            }
            _ => HelperTempCapability::create_for_test(parent),
        }
        .map_err(|error| map_helper_temp_error(error, context.as_ref()))?;
        run_with_capability(
            test_spec.executable,
            &[],
            test_spec.spec,
            capability,
            context,
            fault,
            None,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (test_spec, parent, context, fault);
        Err(ManagedProcessError::UnsupportedPlatform)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestFaultSelection {
    None,
    #[cfg(any(windows, feature = "youtube-process-test"))]
    BeforeJobAssignment,
    #[cfg(any(windows, feature = "youtube-process-test"))]
    ReaderStartup,
    #[cfg(any(windows, feature = "youtube-process-test"))]
    Resume,
    #[cfg(feature = "youtube-process-test")]
    CreationAfterRoot,
    #[cfg(feature = "youtube-process-test")]
    CreationBeforeRoot,
    #[cfg(feature = "youtube-process-test")]
    CleanupAfterSupervisor,
}

#[cfg(feature = "youtube-process-test")]
impl TestFaultSelection {
    fn requires_cleanup_context(self) -> bool {
        matches!(
            self,
            Self::CreationAfterRoot | Self::CreationBeforeRoot | Self::CleanupAfterSupervisor
        )
    }
}

#[cfg(feature = "youtube-process-test")]
fn require_cleanup_context(
    fault: TestFaultSelection,
    context: Option<&ManagedProcessContext<'_>>,
) -> Result<(), ManagedProcessError> {
    if fault.requires_cleanup_context() && context.is_none() {
        return Err(ManagedProcessError::Integrity(
            "cleanup test faults require a Run or Discovery context".to_string(),
        ));
    }
    Ok(())
}

fn run_resolved(
    executable: PathBuf,
    verified: &[&VerifiedExecutable],
    spec: ManagedProcessSpec,
    context: Option<ManagedProcessContext<'_>>,
    fault: TestFaultSelection,
    observer: Option<StdoutLineObserver<'_>>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    #[cfg(windows)]
    {
        let _slot = context
            .as_ref()
            .map(ManagedProcessContext::reserve_cleanup)
            .transpose()?;
        let capability = HelperTempCapability::create()
            .map_err(|error| map_helper_temp_error(error, context.as_ref()))?;
        run_with_capability(
            executable, verified, spec, capability, context, fault, observer,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (executable, verified, spec, context, fault, observer);
        Err(ManagedProcessError::UnsupportedPlatform)
    }
}

#[cfg(windows)]
fn run_with_capability(
    executable: PathBuf,
    verified: &[&VerifiedExecutable],
    spec: ManagedProcessSpec,
    capability: HelperTempCapability,
    context: Option<ManagedProcessContext<'_>>,
    fault: TestFaultSelection,
    observer: Option<StdoutLineObserver<'_>>,
) -> Result<ManagedProcessOutput, ManagedProcessError> {
    #[cfg(feature = "youtube-process-test")]
    let mut capability = capability;
    #[cfg(feature = "youtube-process-test")]
    if fault == TestFaultSelection::CleanupAfterSupervisor {
        capability.set_cleanup_fault_after(0);
    }
    let control = context.as_ref().and_then(ManagedProcessContext::control);
    let discovery_cancel = context
        .as_ref()
        .and_then(ManagedProcessContext::discovery_cancel);
    let result = windows_supervisor::run(
        executable,
        verified,
        spec,
        &capability,
        windows_supervisor::SupervisorHooks {
            control,
            discovery_cancel: discovery_cancel.as_deref(),
            observer,
        },
        fault,
    );
    if context.is_none() {
        // The optional context is restricted to the test-only process seam;
        // there is no runtime owner to retain recovery for this path.
        return match capability.cleanup() {
            Ok(()) => result,
            Err(error) => Err(ManagedProcessError::HelperTemp(public_helper_temp_reason(
                &error,
            ))),
        };
    }
    let mut recovery = capability.cleanup_recovery();
    match recovery.verify_cleanup() {
        Ok(()) => result,
        Err(error) => {
            // Discovery stdout is already complete.  Keep the identity-held
            // cleanup verifier for retry, but do not discard a successful scan
            // because Windows could not yet prove the temp tree was gone.
            let keep_discovery = matches!(context, Some(ManagedProcessContext::Discovery(_)))
                && result.as_ref().is_ok_and(|output| {
                    output.status.success() && !output.cancelled && !output.timed_out
                });
            let mapped =
                register_helper_temp_recovery(recovery, context.as_ref(), &error, !keep_discovery);
            if keep_discovery {
                result
            } else {
                Err(mapped)
            }
        }
    }
}

#[cfg(windows)]
fn map_helper_temp_error(
    error: SafeOutputError,
    context: Option<&ManagedProcessContext<'_>>,
) -> ManagedProcessError {
    register_helper_temp_error(error, context)
}

#[cfg(windows)]
fn public_helper_temp_reason(error: &SafeOutputError) -> String {
    match error {
        SafeOutputError::HelperTemp { reason } => reason.clone(),
        SafeOutputError::HelperTempCleanupUnproven { reason, .. } => reason.clone(),
        SafeOutputError::HelperTempCleanupUnprovenNoRecovery { reason } => reason.clone(),
        _ => "the helper temporary workspace could not be validated or cleaned".to_string(),
    }
}

#[cfg(windows)]
pub(super) fn helper_temp_from_safe(error: SafeOutputError) -> ManagedProcessError {
    ManagedProcessError::HelperTemp(public_helper_temp_reason(&error))
}

#[cfg(windows)]
fn register_helper_temp_error(
    error: SafeOutputError,
    context: Option<&ManagedProcessContext<'_>>,
) -> ManagedProcessError {
    let public_reason = public_helper_temp_reason(&error);
    let verifier = match error {
        SafeOutputError::HelperTempCleanupUnproven { recovery, .. } => {
            Some(Arc::new(HelperTempCleanupVerifier::recoverable(*recovery))
                as Arc<dyn TransientCleanupVerifier>)
        }
        SafeOutputError::HelperTempCleanupUnprovenNoRecovery { .. } => {
            Some(Arc::new(HelperTempCleanupVerifier::permanent())
                as Arc<dyn TransientCleanupVerifier>)
        }
        _ => None,
    };
    if let (Some(context), Some(verifier)) = (context, verifier) {
        if context.register_cleanup_verifier(verifier).is_err() {
            eprintln!("YouTube workspace cleanup registration exceeded its reservation");
        }
        context.fail_closed_discovery();
    }
    // Do not include the app-owned absolute path at the command boundary.
    ManagedProcessError::HelperTemp(public_reason)
}

#[cfg(windows)]
fn register_helper_temp_recovery(
    recovery: HelperTempCleanupRecovery,
    context: Option<&ManagedProcessContext<'_>>,
    error: &SafeOutputError,
    fail_closed: bool,
) -> ManagedProcessError {
    if let Some(context) = context {
        let verifier = Arc::new(HelperTempCleanupVerifier::recoverable(recovery))
            as Arc<dyn TransientCleanupVerifier>;
        // Cleanup recovery is identity-held and must be registered before the
        // error leaves this boundary.  The verifier owns the same recovery
        // object even when a later retry fails.
        if context.register_cleanup_verifier(verifier).is_err() {
            context.fail_closed_discovery();
            eprintln!("YouTube workspace cleanup registration exceeded its reservation");
        }
        if fail_closed {
            context.fail_closed_discovery();
        }
    }
    ManagedProcessError::HelperTemp(public_helper_temp_reason(error))
}

#[cfg(windows)]
struct HelperTempCleanupVerifier {
    state: Mutex<HelperTempCleanupVerifierState>,
}

#[cfg(windows)]
enum HelperTempCleanupVerifierState {
    Recoverable(Box<HelperTempCleanupRecovery>),
    PermanentUnproven,
    Verifying,
    Settled,
}

#[cfg(windows)]
impl HelperTempCleanupVerifier {
    fn recoverable(recovery: HelperTempCleanupRecovery) -> Self {
        Self {
            state: Mutex::new(HelperTempCleanupVerifierState::Recoverable(Box::new(recovery))),
        }
    }

    fn permanent() -> Self {
        Self {
            state: Mutex::new(HelperTempCleanupVerifierState::PermanentUnproven),
        }
    }
}

#[cfg(windows)]
impl TransientCleanupVerifier for HelperTempCleanupVerifier {
    fn verify_cleanup(&self) -> Result<(), TransientCleanupVerificationError> {
        let mut recovery = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if matches!(&*state, HelperTempCleanupVerifierState::Recoverable(_)) {
                match std::mem::replace(&mut *state, HelperTempCleanupVerifierState::Verifying) {
                    HelperTempCleanupVerifierState::Recoverable(recovery) => recovery,
                    previous => {
                        *state = previous;
                        return Err(TransientCleanupVerificationError::Unproven);
                    }
                }
            } else if matches!(&*state, HelperTempCleanupVerifierState::PermanentUnproven) {
                return Err(TransientCleanupVerificationError::NoRecovery);
            } else if matches!(&*state, HelperTempCleanupVerifierState::Settled) {
                return Ok(());
            } else {
                return Err(TransientCleanupVerificationError::Unproven);
            }
        };

        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recovery.verify_cleanup())) {
            Ok(Ok(())) => {
                *self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    HelperTempCleanupVerifierState::Settled;
                Ok(())
            }
            Ok(Err(_)) | Err(_) => {
                *self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    HelperTempCleanupVerifierState::Recoverable(recovery);
                Err(TransientCleanupVerificationError::Unproven)
            }
        }
    }
}

/// Locates the helper set and pins each file (see [`VerifiedExecutable`]).
/// Content hashing is deliberately left to the caller's single
/// [`VerifiedExecutable::verify_contents`] pass.
fn resolve_helpers(kind: HelperKind) -> Result<VerifiedHelperSet, ManagedProcessError> {
    if !matches!(kind, HelperKind::YouTubeYtDlp | HelperKind::YouTubeFfmpeg) {
        return Err(ManagedProcessError::Integrity(
            "unsupported helper set".to_string(),
        ));
    }
    if let Some(set) = resolve_from_media_toolchain()? {
        return Ok(set);
    }
    let mut locked = locked_helpers().ok_or_else(|| {
        ManagedProcessError::Integrity(
            "the helper lock is absent and no verified media-toolchain install is active; install YouTube helpers or use an internal helper-packaged build"
                .to_string(),
        )
    })?;
    let install_dir = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .ok_or_else(|| {
            ManagedProcessError::Integrity(
                "the packaged helper directory is unavailable".to_string(),
            )
        })?;
    let lock_digest = locked.lock_digest.clone();
    let mut open = |name: &str| {
        let expected = locked.components.remove(name).ok_or_else(|| {
            ManagedProcessError::Integrity(format!("the {name} lock entry is unavailable"))
        })?;
        open_pinned_executable(
            install_dir.join(format!("{name}.exe")),
            &expected.asset_digest,
            &lock_digest,
            expected.size_bytes,
        )
    };
    Ok(VerifiedHelperSet {
        ytdlp: open("yt-dlp")?,
        deno: open("deno")?,
        ffmpeg: open("ffmpeg")?,
    })
}

fn resolve_from_media_toolchain() -> Result<Option<VerifiedHelperSet>, ManagedProcessError> {
    let paths = match crate::app::media_toolchain::active_component_paths() {
        Ok(paths) => paths,
        Err(error) => {
            return Err(ManagedProcessError::Integrity(error.to_string()));
        }
    };
    let Some(paths) = paths else {
        return Ok(None);
    };
    let lock_digest = media_toolchain_lock_digest(&paths);
    let size_or = |size: Option<u64>, path: &Path| -> Result<u64, ManagedProcessError> {
        if let Some(size) = size {
            return Ok(size);
        }
        Ok(fs::symlink_metadata(path)
            .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?
            .len())
    };
    Ok(Some(VerifiedHelperSet {
        ytdlp: open_pinned_executable(
            paths.yt_dlp.clone(),
            &paths.yt_dlp_sha256,
            &lock_digest,
            size_or(paths.yt_dlp_size_bytes, &paths.yt_dlp)?,
        )?,
        deno: open_pinned_executable(
            paths.deno.clone(),
            &paths.deno_sha256,
            &lock_digest,
            size_or(paths.deno_size_bytes, &paths.deno)?,
        )?,
        ffmpeg: open_pinned_executable(
            paths.ffmpeg.clone(),
            &paths.ffmpeg_sha256,
            &lock_digest,
            size_or(paths.ffmpeg_size_bytes, &paths.ffmpeg)?,
        )?,
    }))
}

/// Derives the helper identity digest for a verified media-toolchain install.
///
/// The result must satisfy the manifest contract (64 lowercase hex chars), so
/// it is a SHA-256 over a length-prefixed, domain-separated encoding of the
/// install version and each component's verified SHA-256 and size.
pub(crate) fn media_toolchain_lock_digest(
    paths: &crate::app::media_toolchain::ActiveToolchainPaths,
) -> String {
    fn field(hasher: &mut Sha256, value: &[u8]) {
        hasher.update((value.len() as u64).to_le_bytes());
        hasher.update(value);
    }
    let mut hasher = Sha256::new();
    field(&mut hasher, b"linkvault-media-toolchain-v1");
    field(&mut hasher, paths.version.as_bytes());
    let components = [
        ("yt-dlp", &paths.yt_dlp_sha256, paths.yt_dlp_size_bytes),
        ("deno", &paths.deno_sha256, paths.deno_size_bytes),
        ("ffmpeg", &paths.ffmpeg_sha256, paths.ffmpeg_size_bytes),
    ];
    for (name, sha256, size_bytes) in components {
        field(&mut hasher, name.as_bytes());
        field(&mut hasher, sha256.to_ascii_lowercase().as_bytes());
        match size_bytes {
            Some(size) => {
                field(&mut hasher, b"size");
                field(&mut hasher, &size.to_le_bytes());
            }
            None => field(&mut hasher, b"no-size"),
        }
    }
    format!("{:x}", hasher.finalize())
}

struct LockedHelperDigest {
    asset_digest: String,
    size_bytes: u64,
}

struct LockedHelpers {
    lock_digest: String,
    components: HashMap<String, LockedHelperDigest>,
}

fn locked_helpers() -> Option<LockedHelpers> {
    let value = serde_json::from_slice::<Value>(EMBEDDED_HELPER_LOCK).ok()?;
    parse_locked_helpers(&value)
}

fn parse_locked_helpers(value: &Value) -> Option<LockedHelpers> {
    if value.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || value.get("targetTriple").and_then(Value::as_str) != Some("x86_64-pc-windows-msvc")
        || value.get("status").and_then(Value::as_str) != Some("ready")
    {
        return None;
    }
    let lock_digest = value.get("lockDigest").and_then(Value::as_str)?;
    if lock_digest.len() != 64
        || lock_digest != lock_digest.to_ascii_lowercase()
        || !lock_digest
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        return None;
    }
    let mut without_digest = value.clone();
    without_digest.as_object_mut()?.remove("lockDigest");
    let canonical = canonical_json(&without_digest)?;
    let mut lock_hasher = Sha256::new();
    lock_hasher.update(canonical);
    if !format!("{:x}", lock_hasher.finalize()).eq_ignore_ascii_case(lock_digest) {
        return None;
    }
    let components = value.get("components").and_then(Value::as_array)?;
    if components.len() != 3 {
        return None;
    }
    let required = ["yt-dlp", "deno", "ffmpeg"];
    if !required.iter().all(|required_name| {
        components
            .iter()
            .filter(|component| {
                component.get("name").and_then(Value::as_str) == Some(*required_name)
            })
            .count()
            == 1
    }) {
        return None;
    }
    let mut locked = HashMap::new();
    for name in required {
        let component = components
            .iter()
            .find(|component| component.get("name").and_then(Value::as_str) == Some(name))?;
        let expected_filename = format!("{name}-x86_64-pc-windows-msvc.exe");
        if component.get("filename").and_then(Value::as_str) != Some(expected_filename.as_str()) {
            return None;
        }
        // This V1 runtime supports only the four static/standalone executable
        // records it opens and holds below. A future lock that introduces a
        // separately loaded DLL, script, or component must add an equivalent
        // identity-held runtime implementation before it can execute.
        if !component
            .get("loadedAssets")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            return None;
        }
        let asset_digest = component.get("sha256").and_then(Value::as_str)?;
        if asset_digest.len() != 64
            || asset_digest != asset_digest.to_ascii_lowercase()
            || !asset_digest
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        {
            return None;
        }
        let size_bytes = component.get("sizeBytes").and_then(Value::as_u64)?;
        if size_bytes == 0 {
            return None;
        }
        locked.insert(
            name.to_string(),
            LockedHelperDigest {
                asset_digest: asset_digest.to_string(),
                size_bytes,
            },
        );
    }
    Some(LockedHelpers {
        lock_digest: lock_digest.to_string(),
        components: locked,
    })
}

fn canonical_json(value: &Value) -> Option<Vec<u8>> {
    fn write(value: &Value, output: &mut String) -> Option<()> {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                output.push_str(&serde_json::to_string(value).ok()?);
            }
            Value::Array(values) => {
                output.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        output.push(',');
                    }
                    write(value, output)?;
                }
                output.push(']');
            }
            Value::Object(values) => {
                output.push('{');
                let mut keys = values.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        output.push(',');
                    }
                    output.push_str(&serde_json::to_string(key).ok()?);
                    output.push(':');
                    write(values.get(key)?, output)?;
                }
                output.push('}');
            }
        }
        Some(())
    }

    let mut output = String::new();
    write(value, &mut output)?;
    Some(output.into_bytes())
}

/// Opens a helper with a write-denying handle and checks what can be checked
/// without reading it: regular non-reparse file, approved size, stable path,
/// x86_64 PE header, and file identity.  The content hash is checked by
/// [`VerifiedExecutable::verify_contents`].
fn open_pinned_executable(
    path: PathBuf,
    expected_digest: &str,
    lock_digest: &str,
    expected_size: u64,
) -> Result<VerifiedExecutable, ManagedProcessError> {
    if !path.is_absolute() {
        return Err(ManagedProcessError::Integrity(
            "helper path is not absolute".to_string(),
        ));
    }
    let path_metadata = fs::symlink_metadata(&path)
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    if metadata_is_reparse(&path_metadata) || !path_metadata.file_type().is_file() {
        return Err(ManagedProcessError::Integrity(
            "helper is not a trusted regular file".to_string(),
        ));
    }
    let canonical_path = path
        .canonicalize()
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN);
    }
    let mut file = options
        .open(&path)
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    if metadata_is_reparse(&metadata) || !metadata.is_file() || metadata.len() != expected_size {
        return Err(ManagedProcessError::Integrity(
            "helper handle size does not match the approved helper lock".to_string(),
        ));
    }
    let post_open_path = path
        .canonicalize()
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    if post_open_path != canonical_path {
        return Err(ManagedProcessError::Integrity(
            "helper path identity changed while it was opened".to_string(),
        ));
    }
    verify_pe_x86_64(&mut file)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    #[cfg(windows)]
    let (volume_serial_number, file_index) = windows_file_identity(&file)?;
    Ok(VerifiedExecutable {
        path: canonical_path,
        _file: file,
        digest: expected_digest.to_ascii_lowercase(),
        lock_digest: lock_digest.to_string(),
        size: metadata.len(),
        #[cfg(windows)]
        volume_serial_number,
        #[cfg(windows)]
        file_index,
    })
}

fn metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn windows_file_identity(file: &File) -> Result<(u32, u64), ManagedProcessError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe {
        GetFileInformationByHandle(
            file.as_raw_handle().cast(),
            &mut information as *mut BY_HANDLE_FILE_INFORMATION,
        )
    } == 0
    {
        return Err(ManagedProcessError::Integrity(
            "helper file identity is unavailable".to_string(),
        ));
    }
    let file_index = ((information.nFileIndexHigh as u64) << 32) | information.nFileIndexLow as u64;
    Ok((information.dwVolumeSerialNumber, file_index))
}

fn verify_pe_x86_64(file: &mut File) -> Result<(), ManagedProcessError> {
    let mut dos_header = [0u8; 64];
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.read_exact(&mut dos_header))
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    if &dos_header[..2] != b"MZ" {
        return Err(ManagedProcessError::Integrity(
            "helper is not a Windows PE executable".to_string(),
        ));
    }
    let pe_offset = u32::from_le_bytes(
        dos_header[0x3c..0x40]
            .try_into()
            .expect("fixed DOS header slice"),
    ) as u64;
    let mut pe_header = [0u8; 6];
    file.seek(SeekFrom::Start(pe_offset))
        .and_then(|_| file.read_exact(&mut pe_header))
        .map_err(|error| ManagedProcessError::Integrity(error.to_string()))?;
    if &pe_header[..4] != b"PE\0\0" || u16::from_le_bytes([pe_header[4], pe_header[5]]) != 0x8664 {
        return Err(ManagedProcessError::Integrity(
            "helper architecture is not x86_64 PE".to_string(),
        ));
    }
    Ok(())
}

// Counts whole-file content passes made on the current thread, so tests can
// prove a code path reads each helper the intended number of times.
#[cfg(test)]
thread_local! {
    static CONTENT_HASH_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Test-only record of when the supervisor reaches CreateProcessW, so tests can
// prove helper contents are hashed before any process exists.
#[cfg(all(test, windows))]
mod launch_probe {
    use std::cell::Cell;

    thread_local! {
        static CREATIONS: Cell<usize> = const { Cell::new(0) };
        static HASH_PASSES_AT_CREATION: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record_creation() {
        CREATIONS.with(|count| count.set(count.get() + 1));
        HASH_PASSES_AT_CREATION
            .with(|passes| passes.set(super::CONTENT_HASH_PASSES.with(Cell::get)));
    }

    pub(super) fn creations() -> usize {
        CREATIONS.with(Cell::get)
    }

    pub(super) fn hash_passes_at_last_creation() -> usize {
        HASH_PASSES_AT_CREATION.with(Cell::get)
    }
}

fn digest_reader(file: &mut File) -> std::io::Result<String> {
    #[cfg(test)]
    CONTENT_HASH_PASSES.with(|passes| passes.set(passes.get() + 1));
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(windows)]
fn read_bounded<R: Read>(reader: R, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    read_bounded_with(reader, limit, &mut |_| {})
}

/// Like `read_bounded`, but shows every chunk it reads, including those past
/// `limit`, to `on_chunk` before the cap is applied.
#[cfg(any(windows, test))]
fn read_bounded_with<R: Read>(
    mut reader: R,
    limit: usize,
    on_chunk: &mut dyn FnMut(&[u8]),
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        on_chunk(&buffer[..read]);
        if bytes.len() < limit {
            let keep = (limit - bytes.len()).min(read);
            bytes.extend_from_slice(&buffer[..keep]);
            if keep < read {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((bytes, truncated))
}

#[cfg(test)]
mod tests {
    use super::{canonical_json, media_toolchain_lock_digest, parse_locked_helpers};
    use crate::app::media_toolchain::ActiveToolchainPaths;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    #[test]
    fn integrity_error_display_keeps_the_prefix_the_ui_relies_on() {
        // apps/desktop/src/lib/youtube/helperRecovery.ts matches this prefix as a
        // fallback to classify integrity failures that arrive as HELPER_FAILED.
        assert!(super::ManagedProcessError::Integrity("x".into())
            .to_string()
            .starts_with("helper integrity validation failed"));
    }

    fn toolchain_paths() -> ActiveToolchainPaths {
        ActiveToolchainPaths {
            root: PathBuf::from("toolchain"),
            version: "2026.10.1".to_string(),
            yt_dlp: PathBuf::from("toolchain/yt-dlp.exe"),
            ffmpeg: PathBuf::from("toolchain/ffmpeg.exe"),
            deno: PathBuf::from("toolchain/deno.exe"),
            yt_dlp_sha256: "a".repeat(64),
            ffmpeg_sha256: "b".repeat(64),
            deno_sha256: "c".repeat(64),
            yt_dlp_size_bytes: Some(10),
            ffmpeg_size_bytes: Some(20),
            deno_size_bytes: Some(30),
        }
    }

    #[test]
    fn media_toolchain_lock_digest_is_lowercase_sha256_hex() {
        let digest = media_toolchain_lock_digest(&toolchain_paths());
        assert_eq!(digest.len(), 64);
        assert!(digest
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
        assert_eq!(digest, media_toolchain_lock_digest(&toolchain_paths()));
    }

    #[test]
    fn media_toolchain_lock_digest_changes_with_every_identity_input() {
        let base = media_toolchain_lock_digest(&toolchain_paths());
        let mut variants = Vec::new();
        let mut paths = toolchain_paths();
        paths.version = "2026.10.2".to_string();
        variants.push(paths);
        let mut paths = toolchain_paths();
        paths.yt_dlp_sha256 = "d".repeat(64);
        variants.push(paths);
        let mut paths = toolchain_paths();
        paths.deno_sha256 = "d".repeat(64);
        variants.push(paths);
        let mut paths = toolchain_paths();
        paths.ffmpeg_sha256 = "d".repeat(64);
        variants.push(paths);
        let mut paths = toolchain_paths();
        paths.ffmpeg_size_bytes = None;
        variants.push(paths);
        let mut paths = toolchain_paths();
        paths.yt_dlp_size_bytes = Some(11);
        variants.push(paths);
        for variant in variants {
            assert_ne!(base, media_toolchain_lock_digest(&variant));
        }
    }

    fn seal_lock(value: &mut serde_json::Value) {
        let mut without_digest = value.clone();
        without_digest.as_object_mut().unwrap().remove("lockDigest");
        value["lockDigest"] = serde_json::Value::String(format!(
            "{:x}",
            Sha256::digest(canonical_json(&without_digest).unwrap())
        ));
    }

    #[test]
    fn canonical_lock_json_sorts_nested_object_keys() {
        let value = serde_json::json!({
            "z": [{ "b": 2, "a": 1 }],
            "a": "value"
        });
        assert_eq!(
            canonical_json(&value).unwrap(),
            br#"{"a":"value","z":[{"a":1,"b":2}]}"#
        );
    }

    #[test]
    fn ready_lock_requires_all_exact_sidecar_source_names() {
        let components = ["yt-dlp", "deno", "ffmpeg"]
            .into_iter()
            .map(|name| {
                serde_json::json!({
                    "name": name,
                    "filename": format!("{name}-x86_64-pc-windows-msvc.exe"),
                    "sha256": "a".repeat(64),
                    "sizeBytes": 1,
                    "loadedAssets": []
                })
            })
            .collect::<Vec<_>>();
        let mut value = serde_json::json!({
            "schemaVersion": 1,
            "targetTriple": "x86_64-pc-windows-msvc",
            "status": "ready",
            "lockDigest": null,
            "components": components
        });
        seal_lock(&mut value);
        let locked = parse_locked_helpers(&value).expect("valid ready lock");
        assert_eq!(locked.components.len(), 3);

        value["components"][0]["filename"] = serde_json::json!("yt-dlp.exe");
        seal_lock(&mut value);
        assert!(parse_locked_helpers(&value).is_none());

        value["components"][0]["filename"] = serde_json::json!("yt-dlp-x86_64-pc-windows-msvc.exe");
        value["components"][0]["loadedAssets"] = serde_json::json!([{
            "filename": "unheld.dll",
            "sha256": "b".repeat(64),
            "sizeBytes": 1
        }]);
        seal_lock(&mut value);
        assert!(parse_locked_helpers(&value).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn delegated_helper_paths_are_app_owned_and_deterministic() {
        use super::{open_pinned_executable, ManagedProcessSpec, VerifiedHelperSet};
        use std::ffi::OsString;
        use std::fs;
        use std::time::Duration;
        use tempfile::tempdir;

        let temp = tempdir().unwrap();
        let source = std::env::current_exe().unwrap();
        let bytes = fs::read(&source).unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let open = |name: &str| {
            let path = temp.path().join(format!("{name}.exe"));
            fs::write(&path, &bytes).unwrap();
            open_pinned_executable(path, &digest, &"b".repeat(64), bytes.len() as u64).unwrap()
        };
        let helpers = VerifiedHelperSet {
            ytdlp: open("yt-dlp"),
            deno: open("deno"),
            ffmpeg: open("ffmpeg"),
        };
        let mut spec = ManagedProcessSpec::youtube_ytdlp(
            vec![OsString::from("--ignore-config")],
            1024,
            1024,
            Duration::from_secs(1),
        );
        helpers.apply_controlled_args(super::HelperKind::YouTubeYtDlp, &mut spec);
        assert_eq!(spec.args[0], "--js-runtimes");
        assert!(spec.args[1].to_string_lossy().starts_with("deno:"));
        assert_eq!(spec.args[2], "--ffmpeg-location");
        assert_eq!(spec.args[4], "--ignore-config");
    }

    #[cfg(windows)]
    #[test]
    fn helper_capacity_is_reserved_before_launch_and_reclaimed_without_losing_roots() {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct Retry(AtomicUsize);
        impl TransientCleanupVerifier for Retry {
            fn verify_cleanup(&self) -> Result<(), TransientCleanupVerificationError> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(TransientCleanupVerificationError::Unproven)
                } else {
                    Ok(())
                }
            }
        }

        let control = TransientRunControl::default();
        let context = ManagedProcessContext::Run(&control);
        let mut roots = Vec::new();
        for _ in 0..MAX_RETAINED_CLEANUP_VERIFIERS {
            let _slot = context.reserve_cleanup().unwrap();
            let root = Arc::new(Retry::default());
            context.register_cleanup_verifier(root.clone()).unwrap();
            roots.push(root);
        }
        // The first attempt to make room fails. No new workspace gets created.
        assert!(context.reserve_cleanup().is_err());
        let last = Arc::new(Retry::default());
        {
            let _slot = context.reserve_cleanup().expect("second retry succeeds");
            context.register_cleanup_verifier(last.clone()).unwrap();
        }
        roots.push(last);
        assert!(!control.retry_cleanup_verifiers());
        assert!(control.retry_cleanup_verifiers());
        assert!(roots.iter().all(|v| v.0.load(Ordering::SeqCst) == 2));

        // An unrecoverable error stays unproven but has no identity to retain.
        for _ in 0..MAX_RETAINED_CLEANUP_VERIFIERS {
            context
                .register_cleanup_verifier(Arc::new(HelperTempCleanupVerifier::permanent()))
                .unwrap();
        }
        let _slot = context
            .reserve_cleanup()
            .expect("permanent errors release capacity");
        drop(_slot);
        assert!(!control.retry_cleanup_verifiers());
    }

    #[cfg(windows)]
    #[test]
    fn typed_recoverable_cleanup_registers_and_reuses_identity_held_recovery() {
        use super::{register_helper_temp_error, ManagedProcessContext, ManagedProcessError};
        use crate::app::managed_process::TransientRunControl;
        use crate::app::safe_output_filesystem::{HelperTempCapability, SafeOutputError};
        use tempfile::tempdir;

        let temp = tempdir().unwrap();
        let capability = HelperTempCapability::create_for_test(temp.path()).unwrap();
        let root = capability.root_path().to_path_buf();
        let recovery = capability.cleanup_recovery();
        let error = SafeOutputError::HelperTempCleanupUnproven {
            reason: "test cleanup uncertainty".to_string(),
            recovery: Box::new(recovery),
        };
        let control = TransientRunControl::default();
        let context = ManagedProcessContext::Run(&control);

        assert_eq!(
            register_helper_temp_error(error, Some(&context)),
            ManagedProcessError::HelperTemp("test cleanup uncertainty".to_string())
        );
        let verifier = control
            .take_cleanup_verifier()
            .expect("typed recovery must be registered before returning");
        assert!(verifier.verify_cleanup().is_ok());
        assert!(!root.exists(), "the retained recovery must remove its root");
    }

    #[cfg(windows)]
    #[test]
    fn typed_no_recovery_cleanup_uncertainty_never_authorizes_cleanup() {
        use super::{register_helper_temp_error, ManagedProcessContext, ManagedProcessError};
        use crate::app::managed_process::TransientRunControl;
        use crate::app::safe_output_filesystem::SafeOutputError;

        let control = TransientRunControl::default();
        let context = ManagedProcessContext::Run(&control);
        assert_eq!(
            register_helper_temp_error(
                SafeOutputError::HelperTempCleanupUnprovenNoRecovery {
                    reason: "test missing recovery".to_string(),
                },
                Some(&context),
            ),
            ManagedProcessError::HelperTemp("test missing recovery".to_string()),
        );
        let verifier = control
            .take_cleanup_verifier()
            .expect("permanent uncertainty must be registered before returning");
        assert!(verifier.verify_cleanup().is_err());
    }

    /// Content-pass accounting for helper verification: every launch and every
    /// `helper_identity` must read each helper file exactly once.
    #[cfg(windows)]
    mod content_passes {
        use super::super::{
            identity_of, open_pinned_executable, run_with_capability, ManagedProcessError,
            ManagedProcessSpec, TestFaultSelection, VerifiedExecutable, VerifiedHelperSet,
            launch_probe, CONTENT_HASH_PASSES,
        };
        use crate::app::safe_output_filesystem::HelperTempCapability;
        use sha2::{Digest, Sha256};
        use std::ffi::OsString;
        use std::fs;
        use std::path::Path;
        use std::time::Duration;

        fn passes() -> usize {
            CONTENT_HASH_PASSES.with(std::cell::Cell::get)
        }

        /// Smallest file the pin step accepts: an x86_64 PE header.
        fn fake_pe(tag: u8) -> Vec<u8> {
            let mut bytes = vec![0u8; 256];
            bytes[..2].copy_from_slice(b"MZ");
            bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
            bytes[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
            bytes[200] = tag;
            bytes
        }

        fn sha256(bytes: &[u8]) -> String {
            format!("{:x}", Sha256::digest(bytes))
        }

        fn pin(dir: &Path, name: &str, approved: &[u8], on_disk: &[u8]) -> VerifiedExecutable {
            let path = dir.join(format!("{name}.exe"));
            fs::write(&path, on_disk).unwrap();
            open_pinned_executable(
                path,
                &sha256(approved),
                &"b".repeat(64),
                approved.len() as u64,
            )
            .unwrap()
        }

        fn helper_set(dir: &Path, corrupt: Option<&str>) -> VerifiedHelperSet {
            let pin_named = |name: &str, tag: u8| {
                let approved = fake_pe(tag);
                let on_disk = if corrupt == Some(name) {
                    fake_pe(tag.wrapping_add(1))
                } else {
                    approved.clone()
                };
                pin(dir, name, &approved, &on_disk)
            };
            VerifiedHelperSet {
                ytdlp: pin_named("yt-dlp", 1),
                deno: pin_named("deno", 2),
                ffmpeg: pin_named("ffmpeg", 3),
            }
        }

        #[test]
        fn pinning_the_helper_set_reads_no_contents() {
            let temp = tempfile::tempdir().unwrap();
            let before = passes();
            let _set = helper_set(temp.path(), None);
            assert_eq!(passes() - before, 0);
        }

        #[test]
        fn helper_identity_reads_each_helper_file_exactly_once() {
            let temp = tempfile::tempdir().unwrap();
            let set = helper_set(temp.path(), None);
            let before = passes();
            let identity = identity_of(&set).unwrap();
            assert_eq!(passes() - before, 3);
            assert_eq!(identity.digest, "b".repeat(64));
        }

        #[test]
        fn helper_identity_detects_a_helper_that_does_not_match_its_approved_digest() {
            for corrupt in ["yt-dlp", "deno", "ffmpeg"] {
                let temp = tempfile::tempdir().unwrap();
                let set = helper_set(temp.path(), Some(corrupt));
                assert!(
                    matches!(identity_of(&set), Err(ManagedProcessError::Integrity(_))),
                    "{corrupt} was corrupted but identity succeeded"
                );
            }
        }

        #[test]
        fn pinning_still_rejects_the_wrong_size_without_reading_contents() {
            let temp = tempfile::tempdir().unwrap();
            let bytes = fake_pe(1);
            let path = temp.path().join("yt-dlp.exe");
            fs::write(&path, &bytes).unwrap();
            let before = passes();
            let result = open_pinned_executable(
                path,
                &sha256(&bytes),
                &"b".repeat(64),
                bytes.len() as u64 + 1,
            );
            assert!(matches!(result, Err(ManagedProcessError::Integrity(_))));
            assert_eq!(passes() - before, 0);
        }

        fn launch(set: &VerifiedHelperSet) -> Result<(), ManagedProcessError> {
            let parent = tempfile::tempdir().unwrap();
            let capability = HelperTempCapability::create_for_test(parent.path()).unwrap();
            // Any real executable works: the supervisor revalidates the pinned
            // helpers and launches the path it is given.
            let spec = ManagedProcessSpec::youtube_ytdlp(
                vec![OsString::from("--list")],
                1024 * 1024,
                1024 * 1024,
                Duration::from_secs(60),
            );
            run_with_capability(
                std::env::current_exe().unwrap(),
                &set.identities(),
                spec,
                capability,
                None,
                TestFaultSelection::None,
                None,
            )
            .map(|output| assert!(output.status.success()))
        }

        #[test]
        fn a_launch_reads_each_helper_file_exactly_once_before_the_process_is_created() {
            let temp = tempfile::tempdir().unwrap();
            let set = helper_set(temp.path(), None);
            let before = passes();
            let creations_before = launch_probe::creations();
            launch(&set).unwrap();
            assert_eq!(passes() - before, 3);
            assert_eq!(launch_probe::creations() - creations_before, 1);
            // All three hashes had already happened when the process was created.
            assert_eq!(launch_probe::hash_passes_at_last_creation() - before, 3);
        }

        #[test]
        fn a_launch_refuses_a_corrupted_helper_before_any_process_is_created() {
            for corrupt in ["yt-dlp", "deno", "ffmpeg"] {
                let temp = tempfile::tempdir().unwrap();
                let set = helper_set(temp.path(), Some(corrupt));
                let before = passes();
                let creations_before = launch_probe::creations();
                // An integrity failure, not a start error from handing corrupt
                // bytes to CreateProcessW...
                assert!(
                    matches!(launch(&set), Err(ManagedProcessError::Integrity(_))),
                    "{corrupt} was corrupted but the launch did not fail as an integrity error"
                );
                // ...and the child never existed, so it cannot have run.
                assert_eq!(
                    launch_probe::creations(),
                    creations_before,
                    "{corrupt} was corrupted but a process was created"
                );
                assert!(passes() - before <= 3, "at most one pass per helper file");
            }
        }
    }
}

#[cfg(windows)]
mod windows_supervisor;
