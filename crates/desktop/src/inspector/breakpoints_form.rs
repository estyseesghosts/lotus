//! Breakpoint form state and command building.

use lotus_protocol::debug::{BreakpointKind, Condition, DebugCommand};

use super::breakpoints_panel::Input;
use crate::inspection::BreakpointList;

pub(crate) enum Form {
    Add {
        kind: BreakpointKind,
        address: Input,
        length: Input,
    },
    Edit(Box<Edit>),
    Remove {
        id: u64,
    },
}

pub(crate) struct Edit {
    pub(crate) id: u64,
    pub(crate) condition_kind: usize,
    pub(crate) process: Input,
    pub(crate) hit_after: Input,
    pub(crate) reference: Input,
    pub(crate) value: Input,
    pub(crate) mask_or_width: Input,
    pub(crate) log: Input,
}

impl Form {
    pub(crate) fn command(
        &self,
        list: &BreakpointList,
        cx: &gpui::App,
    ) -> Result<DebugCommand, String> {
        let command = match self {
            Self::Add {
                kind,
                address,
                length,
            } => Self::add_command(*kind, address, length, list, cx)?,
            Self::Edit(edit) => Self::edit_command(edit, cx)?,
            Self::Remove { id } => DebugCommand::BreakpointRemove { id: *id },
        };
        if let DebugCommand::BreakpointConfigure { id, .. }
        | DebugCommand::BreakpointRemove { id } = &command
        {
            if !list.breakpoints.iter().any(|entry| entry.id == *id) {
                return Err("This breakpoint is no longer listed".into());
            }
        }
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }

    fn add_command(
        kind: BreakpointKind,
        address: &Input,
        length: &Input,
        list: &BreakpointList,
        cx: &gpui::App,
    ) -> Result<DebugCommand, String> {
        if kind != BreakpointKind::Execute && list.watchpoints.is_none() {
            return Err("The worker does not report watchpoint support".into());
        }
        if list
            .maximum
            .is_some_and(|max| list.breakpoints.len() >= max)
        {
            return Err("The worker's breakpoint list is full".into());
        }
        let address: u32 = address.number("Address", cx)?;
        let length = length.number("Length", cx)?;
        if kind == BreakpointKind::Execute {
            if !matches!(length, 2 | 4) || !address.is_multiple_of(length) {
                return Err(
                    "Use a 2-byte aligned Thumb address or a 4-byte aligned ARM address".into(),
                );
            }
        } else if u64::from(address) + u64::from(length) >= 1 << 32 {
            return Err("Watchpoint crosses the guest address boundary".into());
        }
        Ok(DebugCommand::BreakpointSet {
            address,
            kind,
            length,
        })
    }

    fn edit_command(edit: &Edit, cx: &gpui::App) -> Result<DebugCommand, String> {
        let condition = match edit.condition_kind {
            0 => None,
            1 => Some(Condition::RegisterEquals {
                register: edit.reference.number("Register", cx)?,
                value: edit.value.number("Value", cx)?,
                mask: if edit.mask_or_width.text(cx).trim().is_empty() {
                    u32::MAX
                } else {
                    edit.mask_or_width.number("Mask", cx)?
                },
            }),
            _ => {
                let width: u32 = edit.mask_or_width.number("Width", cx)?;
                let value: u64 = edit.value.number("Value", cx)?;
                if matches!(width, 1 | 2 | 4) && value >= (1_u64 << (8 * width)) {
                    return Err("Value does not fit the selected width".into());
                }
                Some(Condition::MemoryEquals {
                    address: edit.reference.number("Memory address", cx)?,
                    width,
                    value,
                })
            }
        };
        let log = edit.log.text(cx);
        if log.len() > 512 {
            return Err("Log text exceeds 512 bytes".into());
        }
        Ok(DebugCommand::BreakpointConfigure {
            id: edit.id,
            process: (!edit.process.text(cx).trim().is_empty())
                .then(|| edit.process.number("Process ID", cx))
                .transpose()?,
            hit_after: edit.hit_after.number("Hit threshold", cx)?,
            condition,
            log: (!log.is_empty()).then(|| log.to_owned()),
        })
    }
}
