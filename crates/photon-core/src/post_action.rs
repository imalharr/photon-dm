//! Post-completion action execution for queues.

use tokio::process::Command;
use tracing::{info, warn};

use crate::models::{PostAction, Settings};

/// Abstraction for executing queue post-completion actions (injectable for tests).
pub trait PostActionExecutor: Send + Sync + std::fmt::Debug {
    /// Executes `action` for `queue_name`, respecting `settings.allow_power_actions`.
    fn execute(&self, queue_name: &str, action: &PostAction, settings: &Settings);
}

/// System executor that invokes shell commands, `notify-send`, and `systemctl`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemPostActionExecutor;

impl PostActionExecutor for SystemPostActionExecutor {
    fn execute(&self, queue_name: &str, action: &PostAction, settings: &Settings) {
        match action {
            PostAction::None => {}
            PostAction::RunCommand { command } => {
                let cmd = command.clone();
                let qname = queue_name.to_owned();
                tokio::spawn(async move {
                    info!(queue = %qname, command = %cmd, "running queue post-completion command");
                    match Command::new("sh").arg("-c").arg(&cmd).status().await {
                        Ok(status) if status.success() => {
                            info!(queue = %qname, "post-completion command exited cleanly");
                        }
                        Ok(status) => {
                            warn!(queue = %qname, ?status, "post-completion command exited with error");
                        }
                        Err(err) => {
                            warn!(queue = %qname, %err, "failed to run post-completion command");
                        }
                    }
                });
            }
            PostAction::Notify => {
                let qname = queue_name.to_owned();
                tokio::spawn(async move {
                    let body = format!("Queue '{qname}' finished all downloads.");
                    match Command::new("notify-send")
                        .arg("Photon")
                        .arg(body)
                        .status()
                        .await
                    {
                        Ok(status) if status.success() => {}
                        Ok(status) => {
                            warn!(queue = %qname, ?status, "notify-send returned non-zero status");
                        }
                        Err(err) => {
                            warn!(queue = %qname, %err, "failed to invoke notify-send");
                        }
                    }
                });
            }
            PostAction::Suspend => {
                if !settings.allow_power_actions {
                    warn!(
                        queue = %queue_name,
                        "skipping systemctl suspend because settings.allow_power_actions is false"
                    );
                    return;
                }
                let qname = queue_name.to_owned();
                tokio::spawn(async move {
                    info!(queue = %qname, "executing systemctl suspend after queue completion");
                    if let Err(err) = Command::new("systemctl").arg("suspend").status().await {
                        warn!(queue = %qname, %err, "failed to invoke systemctl suspend");
                    }
                });
            }
            PostAction::PowerOff => {
                if !settings.allow_power_actions {
                    warn!(
                        queue = %queue_name,
                        "skipping systemctl poweroff because settings.allow_power_actions is false"
                    );
                    return;
                }
                let qname = queue_name.to_owned();
                tokio::spawn(async move {
                    info!(queue = %qname, "executing systemctl poweroff after queue completion");
                    if let Err(err) = Command::new("systemctl").arg("poweroff").status().await {
                        warn!(queue = %qname, %err, "failed to invoke systemctl poweroff");
                    }
                });
            }
        }
    }
}
