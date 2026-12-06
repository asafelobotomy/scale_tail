//! Becoming Tailscale's operator. Without it, tailscaled refuses every change from this account
//! ("Access denied: prefs write access denied"). When that happens, scale_tail asks once for an
//! admin password (run0, or pkexec where run0 is missing; the desktop's polkit agent shows the
//! prompt), runs `tailscale set --operator=<this account>` as root, and tries the change again.
//! After that Tailscale takes changes from this account without asking.

use super::*;

/// How long the password prompt may stay open. Without an answer, polkit's helper gives up
/// after about 25 s and some agents start it again, so this is the limit that ends the wait.
const PROMPT_LIMIT: Duration = Duration::from_secs(120);

/// What to run by hand when the prompt can't be shown or was cancelled.
pub(crate) const MANUAL: &str = "To do it by hand, run once in a terminal: sudo tailscale set --operator=$USER";

/// Whether Tailscale refused a change because this account isn't its operator.
pub(crate) fn access_denied(error: &str) -> bool {
    error.to_ascii_lowercase().contains("access denied")
}

/// Runs a `tailscale` command that changes something. When Tailscale refuses it because this
/// account isn't its operator, makes this account the operator (one password prompt) and runs
/// the command again.
pub(crate) async fn ts_change(args: &[&str]) -> Result<String, String> {
    match ts(args).await {
        Err(e) if access_denied(&e) => {
            become_operator().await?;
            ts(args).await
        }
        other => other,
    }
}

/// The login name of the account running scale_tail.
async fn whoami() -> Result<String, String> {
    let out = Command::new("id").arg("-un").stdin(Stdio::null()).output().await.map_err(|e| format!("cannot run id: {e}"))?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let fine = !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-@$".contains(c));
    if out.status.success() && fine { Ok(name) } else { Err("couldn't tell which account this is".into()) }
}

/// The `tailscale` binary as an absolute path: run0 starts it in a clean root environment.
fn tailscale_path() -> String {
    std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|d| d.join("tailscale")).find(|f| f.is_file()))
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/usr/bin/tailscale".into())
}

/// Makes this account Tailscale's operator, asking for an admin password once.
pub(crate) async fn become_operator() -> Result<(), String> {
    let user = whoami().await?;
    let tailscale = tailscale_path();
    let operator = format!("--operator={user}");
    let mut last = String::new();
    let mut asked = false;
    for helper in ["run0", "pkexec"] {
        let child = Command::new(helper)
            .args([tailscale.as_str(), "set", operator.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let child = match child {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Tailscale needs you to be its operator, and {helper} couldn't start: {e}. {MANUAL}")),
        };
        asked = true;
        let out = match tokio::time::timeout(PROMPT_LIMIT, child.wait_with_output()).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(format!("Tailscale needs you to be its operator, and {helper} failed: {e}. {MANUAL}")),
            Err(_) => return Err(format!("Tailscale needs you to be its operator, and the password prompt got no answer. {MANUAL}")),
        };
        if out.status.success() {
            return Ok(());
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
        break;
    }
    if !asked {
        return Err(format!("Tailscale needs you to be its operator, and neither run0 nor pkexec is installed to ask for the password. {MANUAL}"));
    }
    if last.is_empty() {
        last = "the password prompt was cancelled".into();
    }
    Err(format!("Tailscale needs you to be its operator, and that wasn't allowed ({last}). {MANUAL}"))
}
