//! Profile and renderer settings: bootstrap profile, Vulkan admission and the
//! software fallback, plus the observed boot settings.

use std::fs;
use std::io;

use super::BTreeMap;
use super::Method;
use super::NativeSession;
use super::SessionState;
use super::Value;

/// Hash of the worker profile last read.
pub fn profile_hash(session: &NativeSession) -> &str {
    &session.profile_hash
}
/// JSON identity and profile metadata for replies.
pub fn metadata(session: &NativeSession) -> Value {
    serde_json::json!({"identity":session.identity,"profile_hash":session.profile_hash,"epoch":session.epoch(),
            "renderer":session.identity["renderer"],"renderer_fallback":session.renderer_fallback,
            "paused":session.state()!=SessionState::Running,
            "safe_point":true,"rasterizer_cache_flush":false})
}
/// Add this session's metadata to a reply.
pub fn decorate(session: &NativeSession, result: &mut Value) {
    if let (Some(result), Some(metadata)) = (result.as_object_mut(), metadata(session).as_object())
    {
        for (key, value) in metadata {
            result.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
}

/// Startup owns the worker exclusively; hash once after applying the complete profile.
pub async fn apply_profile(
    session: &mut NativeSession,
    profile: &BTreeMap<String, lotus_protocol::debug::SettingValue>,
) -> io::Result<()> {
    for (name, value) in profile {
        let command = lotus_protocol::debug::DebugCommand::SettingsSet {
            name: name.clone(),
            value: value.clone(),
        };
        command.validate().map_err(io::Error::other)?;
        session
            .operation(
                Method::Debug,
                serde_json::to_value(command).map_err(io::Error::other)?,
            )
            .await?;
        session.applied.insert(name.clone(), value.clone());
    }
    if !profile.is_empty() {
        refresh_profile(session).await?;
    }
    Ok(())
}

/// Worker branch from `hello.backend_name`; `None` for other workers (the mock).
#[must_use]
pub fn branch(session: &NativeSession) -> Option<lotus_settings::Branch> {
    lotus_settings::Branch::from_flavor(backend_name(session))
}

#[must_use]
pub(crate) fn backend_name(session: &NativeSession) -> &str {
    session.identity["backend"].as_str().unwrap_or_default()
}

#[must_use]
/// Whether the worker exposes the settings API.
pub fn has_settings(session: &NativeSession) -> bool {
    session.settings_api
}

/// Select Vulkan (`Settings::GraphicsAPI::Vulkan` = 2) for an interactive session whose
/// profile names no renderer. If the worker then refuses a load as `unsupported` (typed
/// Vulkan instance/device failure, see tools/vulkan_acceptance.py), [`NativeSession::load`]
/// switches to software and records the reason instead of failing the session.
pub async fn prefer_vulkan(session: &mut NativeSession) -> io::Result<()> {
    apply_profile(
        session,
        &BTreeMap::from([(
            "graphics_api".to_string(),
            lotus_protocol::debug::SettingValue::Integer(2),
        )]),
    )
    .await?;
    session.vulkan_fallback_armed = true;
    Ok(())
}

/// Select software (`Settings::GraphicsAPI::Software` = 0) for a session that would have
/// preferred Vulkan, recording `reason` as the renderer fallback (GPU admission, lotus#46).
pub async fn start_on_software(session: &mut NativeSession, reason: String) -> io::Result<()> {
    apply_profile(
        session,
        &BTreeMap::from([(
            "graphics_api".to_string(),
            lotus_protocol::debug::SettingValue::Integer(0),
        )]),
    )
    .await?;
    session.vulkan_fallback_armed = false;
    session.renderer_fallback = Some(reason);
    Ok(())
}
pub(crate) fn needs_vulkan_admission_for_load(session: &NativeSession) -> bool {
    session.state() == SessionState::Idle && session.identity["renderer"] == 2
}
pub(crate) async fn apply_vulkan_refusal(
    session: &mut NativeSession,
    reason: String,
) -> io::Result<()> {
    if session.vulkan_fallback_armed {
        start_on_software(session, reason).await
    } else {
        Err(io::Error::new(io::ErrorKind::OutOfMemory, reason))
    }
}
pub(crate) async fn read_settings(
    session: &mut NativeSession,
) -> io::Result<BTreeMap<String, Value>> {
    let mut values = BTreeMap::new();
    let mut offset = 0u32;
    loop {
        let schema = session
            .operation(
                Method::Debug,
                serde_json::json!({"operation": "settings_list", "offset": offset, "limit": 32}),
            )
            .await?;
        for setting in schema["settings"]
            .as_array()
            .ok_or_else(|| io::Error::other("invalid settings schema"))?
        {
            let name = setting["name"]
                .as_str()
                .ok_or_else(|| io::Error::other("invalid setting name"))?;
            values.insert(name.to_string(), setting["value"].clone());
        }
        match schema["next"].as_u64() {
            Some(next) if next > u64::from(offset) && next <= 512 => offset = next as u32,
            None => break,
            _ => return Err(io::Error::other("invalid settings cursor")),
        }
    }
    Ok(values)
}
pub(crate) fn settings_values(session: &NativeSession) -> &BTreeMap<String, Value> {
    &session.settings_values
}
pub(crate) fn startup_defaults(session: &NativeSession) -> &BTreeMap<String, Value> {
    &session.startup_defaults
}
pub(crate) async fn refresh_profile(session: &mut NativeSession) -> io::Result<()> {
    use sha2::{Digest, Sha256};
    let values = read_settings(session).await?;
    session.profile_hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&values).map_err(io::Error::other)?)
    );
    session.identity["renderer"] = values.get("graphics_api").cloned().unwrap_or(Value::Null);
    let path = session.root.join("native-manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
    manifest["profile_hash"] = session.profile_hash.clone().into();
    manifest["settings"] = serde_json::to_value(&values).map_err(io::Error::other)?;
    manifest["identity"] = session.identity.clone();
    // Registry drift (lotus#50): worker settings the registry does not describe, or
    // registry settings the worker no longer binds. Branch from `hello.backend_name`
    // (scripts/build-azahar.ps1 sets AZAHAR/CITnLO); other workers are not compared.
    manifest["settings_drift"] = match session.identity["backend"]
        .as_str()
        .and_then(lotus_settings::Branch::from_flavor)
    {
        Some(branch) => {
            let drift = lotus_settings::Registry::builtin()
                .drift(branch, values.keys().map(String::as_str));
            if !drift.is_empty() {
                eprintln!(
                    "lotus: settings drift in {}: {} unknown to the registry, {} missing \
                         from the worker (settings_drift in native-manifest.json)",
                    session.root.display(),
                    drift.unknown_to_registry.len(),
                    drift.missing_from_worker.len()
                );
            }
            serde_json::to_value(drift).map_err(io::Error::other)?
        }
        None => Value::Null,
    };
    session.settings_values = values;
    fs::write(
        path,
        serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?,
    )?;
    Ok(())
}

/// Collect boot-time changes, including CFG, without changing the checkpoint profile hash.
pub(crate) async fn observe_boot_settings(session: &mut NativeSession) {
    if session.settings_api {
        match read_settings(session).await {
            Ok(values) => session.settings_values = values,
            Err(error) => {
                session.settings_values.clear();
                eprintln!("lotus: could not read settings after boot: {error}");
            }
        }
    }
}
