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

/// Registration for the elevated `--register` CLI when an installed service
/// is present: registers the SERVICE's device id and returns any token the
/// server issued, WITHOUT persisting it locally — the caller hands the token
/// to the service over IPC so it is stored in the service's configuration,
/// not in the caller's user profile. Mirrors `register_once_inner` for this
/// one caller instead of reshaping it: the automatic path keeps its proven
/// behavior. Returns (summary, newly issued token) on success.
fn register_service_once(id: &str) -> Result<(String, Option<String>), String> {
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
        return Err(format!(
            "server refused registration (HTTP {}): {}",
            status, err
        ));
    }

    let new_token = body
        .get("device_token")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_owned());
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
        "dovarek register: registered service id {} (company_assigned={}, enrollment={})",
        id,
        company_assigned,
        enrollment
    );
    Ok((
        format!(
            "registered id {} (company_assigned={}, enrollment={})",
            id, company_assigned, enrollment
        ),
        new_token,
    ))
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
            lines.push(format!(
                "Nothing to do: this device is already registered with Dovarek (id {}). The service holds its device token and keeps it registered.",
                id
            ));
        } else {
            match register_service_once(&id) {
                Ok((summary, new_token)) => {
                    lines.push(format!("Registered this device with Dovarek: {}", summary));
                    if let Some(token) = new_token {
                        if crate::ipc::set_dovarek_device_token(token) {
                            lines.push(
                                "Device token stored in the service; it will present it on every later registration."
                                    .to_owned(),
                            );
                        } else {
                            lines.push(
                                "WARNING: the service did not confirm storing the device token. The service's automatic registration may be rejected until this is resolved."
                                    .to_owned(),
                            );
                        }
                    }
                }
                Err(e) => {
                    lines.push(format!("Registration failed: {}", e));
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
        lines.push(register_once());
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
