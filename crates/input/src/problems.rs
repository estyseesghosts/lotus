//! Problems reported by preset loading and resolution.

use serde_json::Value;

use crate::layout::Action;

/// Something a load or resolve could not use; reported, never fatal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// An action ID this build does not know; its bindings were ignored.
    UnknownAction(String),
    /// A binding this build cannot parse (unknown device, button or axis); ignored.
    InvalidBinding {
        /// The action it belongs to.
        action: Action,
        /// The value that did not parse.
        binding: Value,
    },
    /// An action the file does not list; it took the builtin bindings.
    MissingAction(Action),
    /// A selected preset that is not in the library; the builtin was used instead.
    MissingPreset(String),
    /// A stored binding value that is not a list; ignored, so the layer below applies.
    NotAList {
        /// The action.
        action: Action,
        /// The stored value.
        value: Value,
    },
    /// A keyboard key the desktop never delivers to a session (`reserved_key`); ignored.
    ReservedKey {
        /// The action.
        action: Action,
        /// The reserved key.
        key: String,
        /// Why it is reserved.
        reason: &'static str,
    },
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::UnknownAction(id) => write!(f, "unknown action '{id}' ignored"),
            Problem::InvalidBinding { action, binding } => {
                write!(f, "{}: unreadable binding {binding} ignored", action.id())
            }
            Problem::MissingAction(action) => {
                write!(f, "{}: not listed, builtin bindings used", action.id())
            }
            Problem::MissingPreset(name) => write!(f, "preset '{name}' not found, builtin used"),
            Problem::NotAList { action, value } => {
                write!(
                    f,
                    "{}: {value} is not a list of bindings, ignored",
                    action.id()
                )
            }
            Problem::ReservedKey {
                action,
                key,
                reason,
            } => {
                write!(
                    f,
                    "{}: key '{key}' is reserved ({reason}), ignored",
                    action.id()
                )
            }
        }
    }
}
