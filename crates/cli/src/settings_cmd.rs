//! The `settings` command's change operations for `ctr-cli`.

use anyhow::{bail, Context, Result};

pub(super) const SETTINGS_USAGE: &str =
    "usage: ctr-cli settings show|set|unset|reset <host-config> \
                                 global|card:<name> [key] [json-value]";

/// Apply one CLI settings operation; `show` only reads, so returns no changes.
pub(super) async fn apply_settings_change(
    service: &lotus_session::supervisor::SettingsService,
    sessions: &lotus_session::supervisor::SessionRegistry,
    operation: &str,
    target: &lotus_session::supervisor::SettingsTarget,
    key: Option<&String>,
    value_arg: Option<&String>,
) -> Result<Option<Vec<lotus_session::supervisor::SettingChange>>> {
    use lotus_session::telemetry::Actor;
    let changes = match operation {
        "show" => None,
        "set" => {
            let value: serde_json::Value = serde_json::from_str(value_arg.context(SETTINGS_USAGE)?)
                .context("the value must be JSON, e.g. 100, true or \"text\"")?;
            Some(
                service
                    .set_setting(
                        target,
                        key.context(SETTINGS_USAGE)?,
                        Some(value),
                        Actor::Host,
                        sessions,
                    )
                    .await?,
            )
        }
        "unset" => Some(
            service
                .set_setting(
                    target,
                    key.context(SETTINGS_USAGE)?,
                    None,
                    Actor::Host,
                    sessions,
                )
                .await?,
        ),
        "reset" => Some(
            service
                .reset_settings(target, Actor::Host, sessions)
                .await?,
        ),
        _ => bail!("{SETTINGS_USAGE}"),
    };
    Ok(changes)
}
