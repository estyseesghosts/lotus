//! The descriptor inventory with lookup by key.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

use super::azahar;
use super::descriptor::{Availability, Branch, Descriptor, Group, Owner, Presentation, Scope};
use super::drift::Drift;
use super::lotus;
use super::setting_error::SettingError;

/// Descriptor inventory with lookup by key.
#[derive(Debug)]
pub struct Registry {
    descriptors: Vec<Descriptor>,
    index: BTreeMap<String, usize>,
    /// Worker identity the Azahar half was generated from (`azahar-inventory.json`).
    pub generated_from: Value,
}

impl Registry {
    /// The registry built into this binary.
    #[must_use]
    pub fn builtin() -> &'static Registry {
        static REGISTRY: OnceLock<Registry> = OnceLock::new();
        REGISTRY.get_or_init(|| {
            let (mut descriptors, generated_from) = azahar::descriptors();
            descriptors.extend(lotus::descriptors());
            let index = descriptors
                .iter()
                .enumerate()
                .map(|(i, d)| (d.key.clone(), i))
                .collect();
            Registry {
                descriptors,
                index,
                generated_from,
            }
        })
    }

    #[must_use]
    /// Every registered descriptor.
    pub fn descriptors(&self) -> &[Descriptor] {
        &self.descriptors
    }

    #[must_use]
    /// One descriptor by key.
    pub fn get(&self, key: &str) -> Option<&Descriptor> {
        self.index.get(key).map(|&i| &self.descriptors[i])
    }

    /// Descriptors settable at `scope`, in group order.
    pub fn for_scope(&self, scope: Scope) -> impl Iterator<Item = &Descriptor> {
        self.descriptors
            .iter()
            .filter(move |d| d.scopes.allows(scope))
    }

    /// Validate a value for `key` at `scope` on a worker of `branch` (`None`: branch unknown,
    /// so branch-only Azahar settings are refused).
    pub fn validate(
        &self,
        key: &str,
        value: &Value,
        scope: Scope,
        branch: Option<Branch>,
    ) -> Result<&Descriptor, SettingError> {
        let descriptor = self.get(key).ok_or_else(|| SettingError::Unknown {
            key: key.to_string(),
        })?;
        descriptor
            .available_on(branch)
            .map_err(|reason| SettingError::Unavailable { reason })?;
        if !descriptor.scopes.allows(scope) {
            return Err(SettingError::Scope {
                key: key.to_string(),
                scope,
            });
        }
        descriptor.validate(value)?;
        Ok(descriptor)
    }

    /// Compare the names a worker's `settings_list` reported with the Azahar descriptors for
    /// its branch.
    #[must_use]
    pub fn drift<'a>(&self, branch: Branch, worker: impl IntoIterator<Item = &'a str>) -> Drift {
        let reported: BTreeSet<&str> = worker.into_iter().collect();
        let expected: BTreeSet<&str> = self
            .descriptors
            .iter()
            .filter(|d| d.owner == Owner::Azahar)
            .filter(|d| match d.availability {
                Availability::BranchOnly { branch: only } => only == branch,
                _ => true,
            })
            .map(|d| d.key.as_str())
            .collect();
        Drift {
            unknown_to_registry: reported
                .difference(&expected)
                .map(|s| s.to_string())
                .collect(),
            missing_from_worker: expected
                .difference(&reported)
                .map(|s| s.to_string())
                .collect(),
        }
    }

    /// Schema for discovery (CLI, MCP, UI): every descriptor, grouped.
    #[must_use]
    pub fn schema(&self, scope: Option<Scope>) -> Value {
        #[derive(Serialize)]
        struct Entry<'a> {
            #[serde(flatten)]
            descriptor: &'a Descriptor,
            presentation: Presentation,
        }

        let groups: Vec<Value> = Group::ALL
            .iter()
            .map(|group| {
                let settings: Vec<_> = self
                    .descriptors
                    .iter()
                    .filter(|d| d.group == *group)
                    .filter(|d| scope.is_none_or(|s| d.scopes.allows(s)))
                    .map(|descriptor| Entry {
                        descriptor,
                        presentation: descriptor.presentation(),
                    })
                    .collect();
                serde_json::json!({"group": group, "label": group.label(), "settings": settings})
            })
            .collect();
        serde_json::json!({
            "version": 1,
            "generated_from": self.generated_from,
            "groups": groups,
        })
    }
}
