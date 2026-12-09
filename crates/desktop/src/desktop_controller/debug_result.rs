//! Turn a worker debug reply into an inspection, loading captures it names.

use std::io;

use serde_json::Value;

use super::command_executor::CommandExecutor;
use super::DebugAction;
use super::DebugCancellation;
use super::DebugImage;
use super::Inspection;
use super::Panel;
use super::SessionTarget;

/// Format the worker reply into an inspection, loading any capture or surface it names.
pub(super) fn debug_result(
    executor: &CommandExecutor,
    target: &SessionTarget,
    action: &DebugAction,
    value: Value,
    cancellation: &DebugCancellation,
) -> io::Result<(Inspection, Option<DebugImage>)> {
    match action {
        DebugAction::Native(command)
        | DebugAction::PatchMemory(command, _)
        | DebugAction::ScanAt(command, _)
        | DebugAction::KernelAt(command, _, _) => {
            executor.format_debug(target, command, value, cancellation)
        }
        DebugAction::CompareGpuDraws { a, b } => {
            if &a.target != target || &b.target != target || a.draw == b.draw {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose two different snapshots from this guest",
                ));
            }
            let first = executor.load_draw_capture(a, cancellation).map_err(|err| {
                io::Error::new(err.kind(), format!("Draw A ({}) · {err}", a.draw))
            })?;
            let second = executor.load_draw_capture(b, cancellation).map_err(|err| {
                io::Error::new(err.kind(), format!("Draw B ({}) · {err}", b.draw))
            })?;
            let view = Inspection::compare_draws(&first, &second, target.epoch);
            cancellation.check()?;
            Ok((view, None))
        }
        DebugAction::PreviewGpuTexture { draw, resource } => {
            let capture = executor.load_draw_capture(draw, cancellation)?;
            let texture = &capture["resources"][*resource];
            let layout = crate::pica_texture::Layout::from_resource(texture)?;
            let pixels = layout.decode(texture, cancellation)?;
            let mut view =
                Inspection::from_value(&serde_json::json!({"capture": capture}), Panel::Result);
            view.source = format!(
                "Saved texture {} · draw {} · epoch {}",
                resource, draw.draw, target.epoch
            );
            view.draw_artifact = Some(draw.clone());
            cancellation.check()?;
            Ok((view, Some(DebugImage::new(target, pixels))))
        }
    }
}
