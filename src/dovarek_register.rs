//! Dovarek Remote Support device registration (Decision 12, Dec 16, 2026).
//!
//! The branded client registers itself with Dovarek's own device registry
//! (`https://dovarek.com/remote-register.php`) so the registry — not the
//! Backup agent — is the source of truth for Remote Support devices.
//!
//! Design rules (fixed contract: remote-registry-contract.md §4):
//! - One POST after the first successful register-peer response of a service
//!   run, then at most once per 6 hours of continuous run.
//! - `--register` performs one registration synchronously and exits.
//! - The per-device token issued by the first registration is persisted in
//!   `DovarekRemoteSupport.token` in the config directory (0600 on unix) and
//!   presented on every later write. The token is never logged.
//! - Enrollment code: env var `DOVAREK_ENROLLMENT_CODE`, else the first
//!   line of `dovarek-enrollment-code.txt` in the config directory, else
//!   the same file beside the executable — the MSI's enrollment step
//!   stores the code entered in the wizard there at install time, so a
//!   fresh install enrolls at first service start with nobody present.
//!   First registration consults it only while no token file exists; the
//!   `--register` path also presents it for already-registered devices
//!   via the registry's bind mode, so a code presented after an
//!   unassigned self-registration still files the device.
//! - Enrollment gate: an install counts as enrolled when it holds a
//!   device token AND carries the enrolled marker (see `is_enrolled`).
//!   Tokens issued before the gate existed are grandfathered. The
//!   rendezvous mediator and rendezvous-mediated client connections
//!   hold while an install is unenrolled; `--register` stays reachable
//!   so the code can be presented.
//! - ALL errors are swallowed (logged at info/warn). Registration must never
//!   delay or break rendezvous/service function.
//! - The registration payload NEVER carries a device password (Decision 13).
//!   The only password handling here is local: the `--register` enrollment
//!   path generates a permanent password on the device itself when none is
//!   set, and hands it to the caller to surface exactly once.

use hbb_common::{config::Config, log};
use std::{
    io::Write,
    sync::atomic::{AtomicI64, Ordering},
    time::Duration,
};

const REGISTER_URL: &str = "https://dovarek.com/remote-register.php";
const TOKEN_FILE_NAME: &str = "DovarekRemoteSupport.token";
const ENROLLED_FILE_NAME: &str = "DovarekRemoteSupport.enrolled";
const GATE_FILE_NAME: &str = "DovarekRemoteSupport.gate";
const RESULT_FILE_NAME: &str = "DovarekRemoteSupport-register-result.txt";
const ENROLLMENT_FILE_NAME: &str = "dovarek-enrollment-code.txt";
const ENROLLMENT_ENV_VAR: &str = "DOVAREK_ENROLLMENT_CODE";
/// Re-register at most once per 6 hours of continuous run.
const RE_REGISTER_INTERVAL_SECS: i64 = 6 * 60 * 60;

static LAST_REGISTER_ATTEMPT: AtomicI64 = AtomicI64::new(0);

fn platform_name() -> &'static str {
    #[cfg(target_os = "windows")]
    return "windows";
    #[cfg(target_os = "linux")]
    return "linux";
    #[cfg(target_os = "macos")]
    return "macos";
    #[cfg(target_os = "android")]
    return "android";
    #[cfg(target_os = "ios")]
    return "ios";
    #[cfg(not(any(
        target_os = "windows",
        target_os = "linux",
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    return "unknown";
}

fn read_device_token() -> Option<String> {
    let path = Config::path(TOKEN_FILE_NAME);
    let token = std::fs::read_to_string(path).ok()?.trim().to_owned();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn write_device_token(token: &str) {
    let path = Config::path(TOKEN_FILE_NAME);
    let write = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(token.as_bytes())?;
            // mode() only applies at creation; tighten a pre-existing file too.
            std::fs::set_permissions(
                &path,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            )?;
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&path, token)?;
        }
        Ok(())
    })();
    if let Err(e) = write {
        log::warn!("dovarek register: could not persist device token: {}", e);
    }
}

/// Whether a device token is persisted in this process's config directory.
/// Used by the service (daemon) to answer the `dovarek-device-token-set` IPC
/// query without ever sending the token itself over IPC.
pub fn has_device_token() -> bool {
    read_device_token().is_some()
}

/// Persist a device token in this process's config directory and verify the
/// write by reading it back. Used by the service (daemon) when the elevated
/// `--register` CLI hands it a freshly issued token over IPC, so the token
/// lands in the service's configuration rather than the caller's profile.
pub fn store_device_token(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    write_device_token(token);
    read_device_token().as_deref() == Some(token)
}

fn marker_file_exists(name: &str) -> bool {
    Config::path(name).exists()
}

fn write_marker_file(name: &str) {
    let path = Config::path(name);
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&path, b"") {
        log::warn!("dovarek register: could not write {}: {}", name, e);
    }
}

/// Whether this config carries the enrolled marker. Presence-only check
/// (used over IPC); the full gate decision, including the pre-gate
/// migration, is `is_enrolled`.
pub fn has_enrolled_marker() -> bool {
    marker_file_exists(ENROLLED_FILE_NAME)
}

/// Record this config's enrollment state after a registration or bind
/// outcome. Used by the service when the elevated `--register` CLI hands
/// it the outcome over IPC. Stamps the gate era (so a token issued from
/// now on is never mistaken for a pre-gate one) and sets or clears the
/// enrolled marker to match. Returns whether the marker state now
/// matches `enrolled`.
pub fn store_enrollment_state(enrolled: bool) -> bool {
    write_marker_file(GATE_FILE_NAME);
    if enrolled {
        write_marker_file(ENROLLED_FILE_NAME);
    } else {
        let _ = std::fs::remove_file(Config::path(ENROLLED_FILE_NAME));
    }
    has_enrolled_marker() == enrolled
}

/// The enrollment gate decision for THIS process's config directory.
///
/// Enrolled means: a device token is held AND the enrolled marker is
/// present. A token with no marker and no gate-era stamp predates the
/// gate (issued by an older build — e.g. the machines enrolled before
/// the gate existed): it is grandfathered, the marker is written, and
/// the device keeps working untouched. A gate-era token without a
/// marker came from a registration the registry did not file (no code
/// presented, or a rejected code): the install is NOT enrolled.
pub fn is_enrolled() -> bool {
    if read_device_token().is_none() {
        // Stamp the gate era so a token issued later is never mistaken
        // for a pre-gate one.
        write_marker_file(GATE_FILE_NAME);
        return false;
    }
    if has_enrolled_marker() {
        return true;
    }
    if !marker_file_exists(GATE_FILE_NAME) {
        write_marker_file(GATE_FILE_NAME);
        write_marker_file(ENROLLED_FILE_NAME);
        log::info!(
            "dovarek register: pre-gate device token found; install treated as enrolled"
        );
        return true;
    }
    false
}

/// After a registration in THIS config produced or kept a token: stamp
/// the gate era, and mark enrolled when the registry filed the device
/// under a company (code accepted, or already assigned).
fn record_registration_enrollment(company_assigned: bool, enrollment: &str) {
    write_marker_file(GATE_FILE_NAME);
    if company_assigned || enrollment == "accepted" {
        write_marker_file(ENROLLED_FILE_NAME);
    }
}

fn code_from_file(path: &std::path::Path) -> Option<String> {
    let contents = std::fs::read_to_string(path).ok()?;
    let code = contents.lines().next()?.trim().to_owned();
    if code.is_empty() {
        None
    } else {
        Some(code)
    }
}

/// Where the MSI's enrollment step stores the code it collected: beside
/// the installed executable, the one location the installer can write
/// that the service (which runs from the same folder) can later read
/// and delete, whatever profile either side runs under.
fn install_dir_enrollment_code_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(|dir| dir.join(ENROLLMENT_FILE_NAME))
}

fn read_enrollment_code() -> Option<String> {
    if let Ok(code) = std::env::var(ENROLLMENT_ENV_VAR) {
        let code = code.trim().to_owned();
        if !code.is_empty() {
            return Some(code);
        }
    }
    if let Some(code) = code_from_file(&Config::path(ENROLLMENT_FILE_NAME)) {
        return Some(code);
    }
    if let Some(path) = install_dir_enrollment_code_path() {
        return code_from_file(&path);
    }
    None
}

fn delete_enrollment_code_file() {
    // Best effort: the code has done its job once the company is assigned.
    let _ = std::fs::remove_file(Config::path(ENROLLMENT_FILE_NAME));
    if let Some(path) = install_dir_enrollment_code_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// What one registration POST established. `summary` is the historical
/// one-line report; the remaining fields drive the enrollment gate and
/// the `--register` CLI's plain-language outcome lines.
pub struct RegistrationOutcome {
    pub summary: String,
    pub new_token: Option<String>,
    pub company_assigned: bool,
    pub company_name: Option<String>,
    pub enrollment: String,
}

fn parse_registration_body(
    body: &serde_json::Value,
    status: reqwest::StatusCode,
) -> Result<RegistrationOutcome, String> {
    if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return Err(format!("server refused registration (HTTP {}): {}", status, err));
    }
    let new_token = body
        .get("device_token")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_owned());
    let company_assigned =
        body.get("company_assigned").and_then(|v| v.as_bool()) == Some(true);
    let company_name = body
        .get("company_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_owned());
    let enrollment = body
        .get("enrollment")
        .and_then(|v| v.as_str())
        .unwrap_or("not_provided")
        .to_owned();
    Ok(RegistrationOutcome {
        summary: format!(
            "registered (company_assigned={}, enrollment={})",
            company_assigned, enrollment
        ),
        new_token,
        company_assigned,
        company_name,
        enrollment,
    })
}

fn post_registration(payload: &serde_json::Value) -> Result<RegistrationOutcome, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("http client: {}", e))?;
    let resp = client
        .post(REGISTER_URL)
        .json(payload)
        .send()
        .map_err(|e| format!("request: {}", e))?;
    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .map_err(|e| format!("response parse (HTTP {}): {}", status, e))?;
    parse_registration_body(&body, status)
}

/// Perform one registration POST. Returns a human-readable summary (never
/// containing the device token) for the `--register` CLI; the automatic path
/// ignores it. Never panics and never propagates an error.
pub fn register_once() -> String {
    match register_once_inner() {
        Ok(outcome) => outcome.summary,
        Err(e) => {
            log::warn!("dovarek register: {}", e);
            format!("registration failed: {}", e)
        }
    }
}

fn register_once_inner() -> Result<RegistrationOutcome, String> {
    let id = Config::get_id();
    if id.is_empty() {
        return Err("no device id available".to_owned());
    }
    let existing_token = read_device_token();
    let mut payload = serde_json::json!({
        "id": id,
        "hostname": crate::common::hostname(),
        "platform": platform_name(),
        "app_version": crate::VERSION,
    });
    if let Some(token) = &existing_token {
        payload["device_token"] = serde_json::Value::String(token.clone());
    } else if let Some(code) = read_enrollment_code() {
        payload["enrollment_code"] = serde_json::Value::String(code);
    }

    let mut outcome = match post_registration(&payload) {
        Ok(outcome) => outcome,
        Err(e)
            if existing_token.is_some()
                && e.contains("device_token_required_or_invalid") =>
        {
            // A stale token (rotated by a recovery, or left in this
            // profile while another profile recovered the device) must
            // not strand the install: when an enrollment code is waiting,
            // retry once with NO token and the code, which is exactly the
            // registry's narrow token-recovery case. Without a code the
            // 401 stands.
            match read_enrollment_code() {
                Some(code) => {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.remove("device_token");
                    }
                    payload["enrollment_code"] = serde_json::Value::String(code);
                    post_registration(&payload)?
                }
                None => return Err(e),
            }
        }
        Err(e) => return Err(e),
    };
    // A token is issued exactly once (first registration / claim). Persist it
    // without ever logging it.
    if let Some(token) = &outcome.new_token {
        write_device_token(token);
    }
    if outcome.company_assigned {
        delete_enrollment_code_file();
    }
    record_registration_enrollment(outcome.company_assigned, &outcome.enrollment);
    log::info!(
        "dovarek register: registered id {} (company_assigned={}, enrollment={})",
        id,
        outcome.company_assigned,
        outcome.enrollment
    );
    outcome.summary = format!(
        "registered id {} (company_assigned={}, enrollment={})",
        id, outcome.company_assigned, outcome.enrollment
    );
    Ok(outcome)
}

/// Enrollment step for the `--register` installer path only (Decision 13):
/// when the device has no permanent password yet, generate a strong one
/// locally with the client's own generator and set it as the permanent
/// password. Returns the generated password so the caller can surface it
/// ONCE for the customer/Jason to keep; it is never transmitted to any
/// server and never logged. Returns None when a password already exists,
/// when changing it is disabled, or when the set is refused. The automatic
/// service registration path never calls this.
pub fn generate_permanent_password_if_unset() -> Option<String> {
    if Config::has_permanent_password() || Config::is_disable_change_permanent_password() {
        return None;
    }
    let password = Config::get_auto_password(16);
    if Config::set_permanent_password(&password) {
        log::info!("dovarek register: generated a permanent password for this device");
        Some(password)
    } else {
        log::warn!("dovarek register: permanent password generation was refused");
        None
    }
}

/// Registration for the elevated `--register` CLI when an installed service
/// is present: registers the SERVICE's device id and returns the outcome,
/// WITHOUT persisting the issued token locally — the caller hands the token
/// (and the enrollment state) to the service over IPC so they are stored in
/// the service's configuration, not in the caller's user profile.
fn register_service_once(id: &str) -> Result<RegistrationOutcome, String> {
    if id.is_empty() {
        return Err("no device id available".to_owned());
    }
    let mut payload = serde_json::json!({
        "id": id,
        "hostname": crate::common::hostname(),
        "platform": platform_name(),
        "app_version": crate::VERSION,
    });
    if let Some(code) = read_enrollment_code() {
        payload["enrollment_code"] = serde_json::Value::String(code);
    }

    let mut outcome = post_registration(&payload)?;
    if outcome.company_assigned {
        delete_enrollment_code_file();
    }
    log::info!(
        "dovarek register: registered service id {} (company_assigned={}, enrollment={})",
        id,
        outcome.company_assigned,
        outcome.enrollment
    );
    outcome.summary = format!(
        "registered id {} (company_assigned={}, enrollment={})",
        id, outcome.company_assigned, outcome.enrollment
    );
    Ok(outcome)
}

/// Outcome of presenting an enrollment code for an already-registered
/// device (registry "bind" mode). Passwords are never involved: a bind
/// reads only this config's device token and the presented code, and it
/// never reads, sets, or moves a password (Decision 13).
pub enum BindOutcome {
    Bound {
        company_name: String,
    },
    AlreadyBoundSame {
        company_name: String,
    },
    RefusedDifferent {
        company_name: String,
        code_company_name: String,
    },
    CodeRejected {
        reason: String,
        /// The company the device is already filed under, when it is
        /// filed despite the rejected code.
        company_name: Option<String>,
    },
    Failed(String),
}

impl BindOutcome {
    /// Whether the device is filed under a company after this outcome
    /// (and so counts as enrolled).
    fn filed(&self) -> bool {
        match self {
            BindOutcome::Bound { .. }
            | BindOutcome::AlreadyBoundSame { .. }
            | BindOutcome::RefusedDifferent { .. } => true,
            BindOutcome::CodeRejected { company_name, .. } => company_name.is_some(),
            BindOutcome::Failed(_) => false,
        }
    }
}

/// Present an enrollment code to the registry's bind mode using THIS
/// config's device id and token. Records the gate-era stamp (and the
/// enrolled marker, when the device is filed) in this config.
pub fn bind_with_code(code: &str) -> BindOutcome {
    let outcome = bind_with_code_inner(code);
    write_marker_file(GATE_FILE_NAME);
    if outcome.filed() {
        write_marker_file(ENROLLED_FILE_NAME);
    }
    if matches!(
        outcome,
        BindOutcome::Bound { .. } | BindOutcome::AlreadyBoundSame { .. }
    ) {
        delete_enrollment_code_file();
    }
    outcome
}

fn bind_with_code_inner(code: &str) -> BindOutcome {
    let id = Config::get_id();
    if id.is_empty() {
        return BindOutcome::Failed("no device id available".to_owned());
    }
    let token = match read_device_token() {
        Some(t) => t,
        None => {
            return BindOutcome::Failed(
                "this device holds no device token; register it first".to_owned(),
            )
        }
    };
    let payload = serde_json::json!({
        "mode": "bind",
        "id": id,
        "device_token": token,
        "enrollment_code": code,
    });
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => return BindOutcome::Failed(format!("http client: {}", e)),
    };
    let resp = match client.post(REGISTER_URL).json(&payload).send() {
        Ok(r) => r,
        Err(e) => return BindOutcome::Failed(format!("request: {}", e)),
    };
    let status = resp.status();
    let body: serde_json::Value = match resp.json() {
        Ok(b) => b,
        Err(e) => {
            return BindOutcome::Failed(format!(
                "response parse (HTTP {}): {}",
                status, e
            ))
        }
    };
    if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return BindOutcome::Failed(format!(
            "server refused bind (HTTP {}): {}",
            status, err
        ));
    }
    let company_assigned =
        body.get("company_assigned").and_then(|v| v.as_bool()) == Some(true);
    let company_name = body
        .get("company_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_owned());
    match body.get("bind").and_then(|v| v.as_str()).unwrap_or("") {
        "bound" => BindOutcome::Bound {
            company_name: company_name.unwrap_or_else(|| "its company".to_owned()),
        },
        "already_bound_same" => BindOutcome::AlreadyBoundSame {
            company_name: company_name.unwrap_or_else(|| "its company".to_owned()),
        },
        "refused_different_company" => BindOutcome::RefusedDifferent {
            company_name: company_name.unwrap_or_else(|| "its company".to_owned()),
            code_company_name: body
                .get("code_company_name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_owned())
                .unwrap_or_else(|| "another company".to_owned()),
        },
        "code_rejected" => BindOutcome::CodeRejected {
            reason: body
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("not_found")
                .to_owned(),
            company_name: if company_assigned { company_name } else { None },
        },
        other => BindOutcome::Failed(format!("unexpected bind response: {}", other)),
    }
}

fn code_rejected_words(reason: &str) -> String {
    match reason {
        "revoked" => "the code has been revoked".to_owned(),
        "expired" => "the code has expired".to_owned(),
        "exhausted" => "the code has no uses left".to_owned(),
        _ => "the code was not recognized".to_owned(),
    }
}

/// The plain-language `--register` lines for a bind outcome.
pub fn bind_report_lines(outcome: &BindOutcome) -> Vec<String> {
    match outcome {
        BindOutcome::Bound { company_name } => vec![format!(
            "Enrollment code accepted: this device is now filed under {} in the Dovarek registry, and the app is enrolled.",
            company_name
        )],
        BindOutcome::AlreadyBoundSame { company_name } => vec![format!(
            "This device is already filed under {}; the enrollment code changed nothing and no use was consumed. The app is enrolled.",
            company_name
        )],
        BindOutcome::RefusedDifferent {
            company_name,
            code_company_name,
        } => vec![format!(
            "The enrollment code was refused: this device is already filed under {}, and a code cannot move a device to a different company (the code is for {}). If the device really changed companies, reassign it in the Dovarek Admin.",
            company_name, code_company_name
        )],
        BindOutcome::CodeRejected {
            reason,
            company_name: Some(name),
        } => vec![format!(
            "The enrollment code was rejected ({}) and changed nothing: this device stays filed under {}, and the app is enrolled.",
            code_rejected_words(reason),
            name
        )],
        BindOutcome::CodeRejected {
            reason,
            company_name: None,
        } => vec![format!(
            "Enrollment code rejected: {}. This install is still NOT enrolled — the app will not connect until a valid enrollment code is presented.",
            code_rejected_words(reason)
        )],
        BindOutcome::Failed(msg) => vec![format!(
            "Enrollment bind failed: {}. This install is still NOT enrolled — check the connection and try again.",
            msg
        )],
    }
}

/// Compact IPC encoding of a bind outcome (tab-separated; company names
/// are sanitized of tabs/newlines). The service encodes the outcome of
/// the bind it performed; the `--register` CLI decodes it and reports
/// with `bind_report_lines`.
pub fn encode_bind_outcome(outcome: &BindOutcome) -> String {
    fn clean(s: &str) -> String {
        s.chars()
            .map(|c| {
                if c == '\t' || c == '\n' || c == '\r' {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    }
    match outcome {
        BindOutcome::Bound { company_name } => format!("bound\t{}", clean(company_name)),
        BindOutcome::AlreadyBoundSame { company_name } => {
            format!("already_same\t{}", clean(company_name))
        }
        BindOutcome::RefusedDifferent {
            company_name,
            code_company_name,
        } => format!(
            "refused\t{}\t{}",
            clean(company_name),
            clean(code_company_name)
        ),
        BindOutcome::CodeRejected {
            reason,
            company_name,
        } => format!(
            "rejected\t{}\t{}",
            clean(reason),
            clean(company_name.as_deref().unwrap_or(""))
        ),
        BindOutcome::Failed(msg) => format!("failed\t{}", clean(msg)),
    }
}

pub fn decode_bind_outcome(s: &str) -> BindOutcome {
    let mut parts = s.split('\t');
    match parts.next().unwrap_or("") {
        "bound" => BindOutcome::Bound {
            company_name: parts
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or("its company")
                .to_owned(),
        },
        "already_same" => BindOutcome::AlreadyBoundSame {
            company_name: parts
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or("its company")
                .to_owned(),
        },
        "refused" => BindOutcome::RefusedDifferent {
            company_name: parts
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or("its company")
                .to_owned(),
            code_company_name: parts
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or("another company")
                .to_owned(),
        },
        "rejected" => BindOutcome::CodeRejected {
            reason: parts
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or("not_found")
                .to_owned(),
            company_name: parts.next().filter(|p| !p.is_empty()).map(|p| p.to_owned()),
        },
        _ => BindOutcome::Failed(s.to_owned()),
    }
}

/// The plain-language `--register` lines after a first registration:
/// enrolled (naming the company), code rejected, or waiting for
/// enrollment — never a silent middle state.
fn first_registration_lines(outcome: &RegistrationOutcome) -> Vec<String> {
    let mut lines = vec![format!(
        "Registered this device with Dovarek: {}",
        outcome.summary
    )];
    if outcome.company_assigned {
        let name = outcome.company_name.as_deref().unwrap_or("its company");
        lines.push(format!(
            "Enrolled: this device is filed under {} in the Dovarek registry, and the app will connect normally.",
            name
        ));
    } else if outcome.enrollment == "rejected" {
        lines.push(
            "Enrollment code rejected: the registry did not accept the code. This install is still NOT enrolled — it will not connect until a valid enrollment code is presented (set DOVAREK_ENROLLMENT_CODE and re-run --register)."
                .to_owned(),
        );
    } else {
        lines.push(
            "No enrollment code was provided, so this install is now waiting for enrollment: it will not connect until you run --register with a valid enrollment code (set DOVAREK_ENROLLMENT_CODE)."
                .to_owned(),
        );
    }
    lines
}

/// Belt-and-braces record of a `--register` run, written next to the config
/// so the outcome survives even when the on-screen output is missed. When a
/// password was generated the file contains it (like the screen, exactly
/// once) and says so, with an instruction to delete the file after saving
/// the password. Returns the path on success.
fn write_register_result(
    lines: &[String],
    includes_password: bool,
) -> Option<std::path::PathBuf> {
    let path = Config::path(RESULT_FILE_NAME);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut content = format!(
        "Dovarek Remote Support -- --register result (unix time {})\n\n",
        now
    );
    for line in lines {
        content.push_str(line);
        content.push('\n');
    }
    if includes_password {
        content.push_str("\nThis file contains the device's permanent password (above). Save it in a password manager, then DELETE this file.\n");
    }
    let write = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
        #[cfg(unix)]
        if includes_password {
            std::fs::set_permissions(
                &path,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            )?;
        }
        Ok(())
    })();
    match write {
        Ok(()) => Some(path),
        Err(e) => {
            log::warn!("dovarek register: could not write register result: {}", e);
            None
        }
    }
}

/// The `--register` CLI (Decision 12/13 enrollment path). All output goes
/// through `my_println!` — on Windows the exe is GUI-subsystem, so plain
/// `println!` is silently discarded; `my_println!` shows a message box
/// instead. Every case reports explicitly, including the no-ops.
///
/// With `service_mode` (installed service + elevated caller), registration
/// and the permanent password are routed through the service IPC so they
/// land in the SERVICE's configuration — the config the unattended service
/// actually runs with — instead of the caller's user profile. Without it,
/// the historical local-profile behavior runs, with a warning that it only
/// covers the current profile.
pub fn run_register_cli(service_mode: bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut generated_password: Option<String> = None;
    lines.push("Dovarek Remote Support - device registration".to_owned());

    if service_mode {
        lines.push(
            "Installed service found: registering the service's device, so unattended access uses this registration."
                .to_owned(),
        );
        let id = crate::ipc::get_id();
        if id.is_empty() {
            lines.push(
                "Could not read a device id from the service; registration was not attempted."
                    .to_owned(),
            );
        } else if crate::ipc::has_dovarek_device_token() {
            match read_enrollment_code() {
                Some(code) => {
                    // Already registered: a presented code goes through
                    // the registry's bind mode (performed by the service
                    // itself, so its token never leaves it).
                    let outcome = decode_bind_outcome(&crate::ipc::bind_via_service(code));
                    lines.extend(bind_report_lines(&outcome));
                }
                None => {
                    lines.push(format!(
                        "Nothing to do: this device is already registered with Dovarek (id {}). The service holds its device token and keeps it registered.",
                        id
                    ));
                    if crate::ipc::has_dovarek_enrolled() {
                        lines.push(
                            "This install is enrolled; the app connects normally.".to_owned(),
                        );
                    } else {
                        lines.push(
                            "This install is registered but NOT enrolled: present a valid enrollment code (set DOVAREK_ENROLLMENT_CODE and re-run --register) to enroll it. Until then the app will not connect."
                                .to_owned(),
                        );
                    }
                }
            }
        } else {
            match register_service_once(&id) {
                Ok(outcome) => {
                    lines.extend(first_registration_lines(&outcome));
                    let enrolled =
                        outcome.company_assigned || outcome.enrollment == "accepted";
                    if let Some(token) = outcome.new_token {
                        // The plaintext token exists only in this response.
                        // If the service IPC cannot confirm storing it
                        // (service restarting, another profile holding the
                        // main IPC), it must still be persisted HERE, in
                        // the caller's profile, rather than lost: a lost
                        // token plus the MAC-derived id meant every later
                        // registration was refused and the machine stayed
                        // dark (TimmysPC, Dec 17, 2026).
                        let mut stored = false;
                        for _ in 0..3 {
                            if crate::ipc::set_dovarek_device_token(token.clone()) {
                                stored = true;
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(500));
                        }
                        if stored {
                            lines.push(
                                "Device token stored in the service; it will present it on every later registration."
                                    .to_owned(),
                            );
                        } else if store_device_token(&token) {
                            store_enrollment_state(enrolled);
                            lines.push(
                                "WARNING: the service did not confirm storing the device token, so it was saved in this user profile instead of being lost. Restart the Dovarek Remote Support service, then re-run --register with the enrollment code so the service recovers it."
                                    .to_owned(),
                            );
                        } else {
                            lines.push(
                                "WARNING: the device token could not be stored in the service or this profile. Re-run --register with the enrollment code; the registry can recover the device."
                                    .to_owned(),
                            );
                        }
                    }
                    if !crate::ipc::set_dovarek_enrolled(enrolled) {
                        lines.push(
                            "WARNING: the service did not confirm storing the enrollment state. It rechecks the registry on its own while unenrolled."
                                .to_owned(),
                        );
                    }
                }
                Err(e) => {
                    lines.push(format!(
                        "Registration failed: {}. This install remains unenrolled and will keep retrying; nothing is broken.",
                        e
                    ));
                }
            }
        }
        if Config::is_disable_change_permanent_password() {
            lines.push(
                "Changing the permanent password is disabled by policy; no password was set."
                    .to_owned(),
            );
        } else if crate::ipc::is_permanent_password_set() {
            lines.push(
                "A permanent password is already set on the service; it was not changed."
                    .to_owned(),
            );
        } else {
            let password = Config::get_auto_password(16);
            match crate::ipc::set_permanent_password(password.clone()) {
                Ok(()) => {
                    lines.push(format!(
                        "Permanent password for this device (shown once - save it now): {}",
                        password
                    ));
                    generated_password = Some(password);
                }
                Err(e) => {
                    lines.push(format!(
                        "Could not set a permanent password on the service: {}",
                        e
                    ));
                }
            }
        }
    } else {
        lines.push(
            "WARNING: no installed service was used (not installed, or not run as administrator). Registering the current user profile only; for unattended access, install the service and re-run --register as administrator."
                .to_owned(),
        );
        if read_device_token().is_some() {
            match read_enrollment_code() {
                Some(code) => {
                    let outcome = bind_with_code(&code);
                    lines.extend(bind_report_lines(&outcome));
                }
                None => {
                    lines.push(register_once());
                    if is_enrolled() {
                        lines.push(
                            "This install is enrolled; the app connects normally.".to_owned(),
                        );
                    } else {
                        lines.push(
                            "This install is registered but NOT enrolled: present a valid enrollment code (set DOVAREK_ENROLLMENT_CODE and re-run --register) to enroll it. Until then the app will not connect."
                                .to_owned(),
                        );
                    }
                }
            }
        } else {
            match register_once_inner() {
                Ok(outcome) => lines.extend(first_registration_lines(&outcome)),
                Err(e) => lines.push(format!(
                    "Registration failed: {}. This install remains unenrolled and will keep retrying; nothing is broken.",
                    e
                )),
            }
        }
        if Config::has_permanent_password() {
            lines.push(
                "A permanent password is already set for this profile; it was not changed."
                    .to_owned(),
            );
        } else if Config::is_disable_change_permanent_password() {
            lines.push(
                "Changing the permanent password is disabled by policy; no password was set."
                    .to_owned(),
            );
        } else {
            match generate_permanent_password_if_unset() {
                Some(password) => {
                    lines.push(format!(
                        "Permanent password for this device (shown once - save it now): {}",
                        password
                    ));
                    generated_password = Some(password);
                }
                None => {
                    lines.push("Permanent password generation was refused.".to_owned());
                }
            }
        }
    }

    match write_register_result(&lines, generated_password.is_some()) {
        Some(path) => {
            lines.push(format!("This result was also saved to: {}", path.display()));
        }
        None => {
            lines.push("Note: the result file could not be written.".to_owned());
        }
    }
    crate::my_println!("{}", lines.join("\n"));
}

/// Called on every successful register-peer response. Spawns a background
/// thread for one registration if this run has not registered yet, or if the
/// last attempt was more than 6 hours ago. Never blocks the caller.
pub fn maybe_spawn_registration() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let last = LAST_REGISTER_ATTEMPT.load(Ordering::SeqCst);
    if last != 0 && now - last < RE_REGISTER_INTERVAL_SECS {
        return;
    }
    // Claim the slot before spawning so concurrent responses can't fan out.
    if LAST_REGISTER_ATTEMPT
        .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(|| {
        let _ = register_once();
    });
}

static LAST_ENROLL_ATTEMPT: AtomicI64 = AtomicI64::new(0);
/// While unenrolled, retry enrollment at most once every five minutes.
/// The registry allows 30 registration requests/hour/IP and several
/// machines can share one public IP, so a one-minute loop could rate-limit
/// the whole site before a fix ever landed.
const ENROLL_RETRY_INTERVAL_SECS: i64 = 300;

#[derive(Debug, PartialEq, Eq)]
enum EnrollmentAttempt {
    Register,
    Bind(String),
    None,
}

/// What an unenrolled install should try next. Every state that can heal
/// itself does: a token plus a waiting code binds (retained config under a
/// wizard reinstall), a token alone rechecks the registry (the device may
/// already be filed, with only the local marker missing), and no token
/// plus a code registers (fresh install, or the registry's token
/// recovery when the issued token never reached this profile). Only no
/// token and no code has nothing to present.
fn enrollment_attempt(has_token: bool, code: Option<String>) -> EnrollmentAttempt {
    match (has_token, code) {
        (true, Some(code)) => EnrollmentAttempt::Bind(code),
        (true, None) => EnrollmentAttempt::Register,
        (false, Some(_)) => EnrollmentAttempt::Register,
        (false, None) => EnrollmentAttempt::None,
    }
}

/// Called by the rendezvous mediator while the enrollment gate is
/// holding it. One background attempt runs per interval, so an install
/// whose registry was unreachable at first run, whose config was retained
/// across an uninstall, or whose token landed in another Windows profile
/// enrolls itself once the registry can answer. Never blocks the caller;
/// a failed attempt changes nothing.
pub fn maybe_spawn_enrollment_attempt() {
    let attempt = enrollment_attempt(read_device_token().is_some(), read_enrollment_code());
    if attempt == EnrollmentAttempt::None {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let last = LAST_ENROLL_ATTEMPT.load(Ordering::SeqCst);
    if last != 0 && now - last < ENROLL_RETRY_INTERVAL_SECS {
        return;
    }
    if LAST_ENROLL_ATTEMPT
        .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || match attempt {
        EnrollmentAttempt::Bind(code) => {
            if !bind_with_code(&code).filed() {
                // A stale token is refused by bind; registration then
                // takes the code-recovery retry. An unassigned device
                // with a rejected code simply stays unenrolled.
                let _ = register_once();
            }
        }
        EnrollmentAttempt::Register => {
            let _ = register_once();
        }
        EnrollmentAttempt::None => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_token_with_waiting_code_binds() {
        assert_eq!(
            enrollment_attempt(true, Some("DVK-TEST".to_owned())),
            EnrollmentAttempt::Bind("DVK-TEST".to_owned())
        );
    }

    #[test]
    fn token_alone_rechecks_and_code_alone_registers() {
        assert_eq!(enrollment_attempt(true, None), EnrollmentAttempt::Register);
        assert_eq!(
            enrollment_attempt(false, Some("DVK-TEST".to_owned())),
            EnrollmentAttempt::Register
        );
    }

    #[test]
    fn nothing_to_present_is_none() {
        assert_eq!(enrollment_attempt(false, None), EnrollmentAttempt::None);
    }
}
