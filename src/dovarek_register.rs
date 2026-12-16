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
//! - Enrollment code (only consulted while no token file exists): env var
//!   `DOVAREK_ENROLLMENT_CODE`, else the first line of
//!   `dovarek-enrollment-code.txt` in the config directory.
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

fn read_enrollment_code() -> Option<String> {
    if let Ok(code) = std::env::var(ENROLLMENT_ENV_VAR) {
        let code = code.trim().to_owned();
        if !code.is_empty() {
            return Some(code);
        }
    }
    let path = Config::path(ENROLLMENT_FILE_NAME);
    let contents = std::fs::read_to_string(path).ok()?;
    let code = contents.lines().next()?.trim().to_owned();
    if code.is_empty() {
        None
    } else {
        Some(code)
    }
}

fn delete_enrollment_code_file() {
    // Best effort: the code has done its job once the company is assigned.
    let path = Config::path(ENROLLMENT_FILE_NAME);
    let _ = std::fs::remove_file(path);
}

/// Perform one registration POST. Returns a human-readable summary (never
/// containing the device token) for the `--register` CLI; the automatic path
/// ignores it. Never panics and never propagates an error.
pub fn register_once() -> String {
    match register_once_inner() {
        Ok(summary) => summary,
        Err(e) => {
            log::warn!("dovarek register: {}", e);
            format!("registration failed: {}", e)
        }
    }
}

fn register_once_inner() -> Result<String, String> {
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

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("http client: {}", e))?;
    let resp = client
        .post(REGISTER_URL)
        .json(&payload)
        .send()
        .map_err(|e| format!("request: {}", e))?;
    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .map_err(|e| format!("response parse (HTTP {}): {}", status, e))?;
    if body.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return Err(format!("server refused registration (HTTP {}): {}", status, err));
    }

    // A token is issued exactly once (first registration / claim). Persist it
    // without ever logging it.
    if let Some(token) = body.get("device_token").and_then(|v| v.as_str()) {
        if !token.is_empty() {
            write_device_token(token);
        }
    }
    let company_assigned =
        body.get("company_assigned").and_then(|v| v.as_bool()) == Some(true);
    if company_assigned {
        delete_enrollment_code_file();
    }
    let enrollment = body
        .get("enrollment")
        .and_then(|v| v.as_str())
        .unwrap_or("not_provided");
    log::info!(
        "dovarek register: registered id {} (company_assigned={}, enrollment={})",
        id,
        company_assigned,
        enrollment
    );
    Ok(format!(
        "registered id {} (company_assigned={}, enrollment={})",
        id, company_assigned, enrollment
    ))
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
