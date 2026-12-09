//! Pushing one window update into the ten inspector panels.

use gpui::Context;

use super::inspector_pane::InspectorPane;
use crate::desktop_controller::Update;
use crate::inspection::{CpuQuery, Panel};

pub(super) fn push_to_children(pane: &mut InspectorPane, cx: &mut Context<'_, InspectorPane>) {
    push_builds_gdb_snapshots(pane, cx);
    push_kernel_timeline_memory(pane, cx);
    push_gpu_breakpoints_cpu_palette(pane, cx);
}

fn push_builds_gdb_snapshots(pane: &mut InspectorPane, cx: &mut Context<'_, InspectorPane>) {
    let input = pane.panel_input();
    let summary = pane
        .input
        .target
        .as_ref()
        .and_then(|target| target.resolve(&pane.input.sessions).cloned());
    let snapshot_for = |panel: Panel| {
        pane.inspection
            .as_ref()
            .filter(|snapshot| snapshot.panel == panel)
            .cloned()
    };
    let builds_data =
        snapshot_for(Panel::Builds).and_then(|snapshot| snapshot.view.data.as_deref().cloned());
    pane.panels.builds.update(cx, |panel, cx| {
        panel.set_input(input.clone(), cx);
        panel.set_data(builds_data, cx);
    });
    let gdb_update = Update {
        gdb_status: pane.input.gdb_status.clone(),
        gdb_feedback: pane.input.gdb_feedback.clone(),
        ..Update::default()
    };
    pane.panels.gdb.update(cx, |panel, cx| {
        panel.set_input(input.clone(), cx);
        panel.refresh(&gdb_update, cx);
    });
    let states_snapshot = snapshot_for(Panel::States);
    let states_data = states_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.view.data.as_deref().cloned());
    let states_error = states_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.view.error.as_ref())
        .map(|error| error.message.clone());
    let defaults = pane
        .input
        .controller
        .as_ref()
        .and_then(|controller| {
            pane.input.target.as_ref().and_then(|target| {
                match controller
                    .host()
                    .settings_service()
                    .debug_defaults(&target.id, controller.host().session_registry())
                {
                    Ok(defaults) => Some(defaults),
                    Err(error) => {
                        tracing::debug!(%error, session = %target.id, "no debug defaults");
                        None
                    }
                }
            })
        })
        .unwrap_or_default();
    pane.panels.snapshots.update(cx, |panel, cx| {
        panel.set_defaults(defaults);
        panel.set_snapshot(
            input.clone(),
            summary.as_ref(),
            states_data.as_ref(),
            states_error,
            cx,
        );
    });
}

fn push_kernel_timeline_memory(pane: &mut InspectorPane, cx: &mut Context<'_, InspectorPane>) {
    let input = pane.panel_input();
    let summary = pane
        .input
        .target
        .as_ref()
        .and_then(|target| target.resolve(&pane.input.sessions).cloned());
    let snapshot_for = |panel: Panel| {
        pane.inspection
            .as_ref()
            .filter(|snapshot| snapshot.panel == panel)
            .cloned()
    };
    pane.panels.kernel.update(cx, |panel, cx| {
        panel.set_snapshot(&input, summary.as_ref(), &snapshot_for(Panel::Threads), cx);
    });
    let history: Vec<_> = pane.input.history.iter().cloned().collect();
    pane.panels.timeline.update(cx, |panel, cx| {
        panel.set_snapshot(
            input.clone(),
            pane.tab,
            snapshot_for(pane.tab),
            summary.as_ref(),
            history,
            cx,
        );
    });
    let memory_offset = pane.input.target.as_ref().map_or(0, |target| {
        pane.inspection_offset(Some(target), Panel::Memory)
    });
    pane.panels.memory.update(cx, |panel, cx| {
        panel.set_snapshot(
            input.clone(),
            snapshot_for(Panel::Memory),
            memory_offset,
            cx,
        );
    });
}

fn push_gpu_breakpoints_cpu_palette(pane: &mut InspectorPane, cx: &mut Context<'_, InspectorPane>) {
    let input = pane.panel_input();
    let snapshot_for = |panel: Panel| {
        pane.inspection
            .as_ref()
            .filter(|snapshot| snapshot.panel == panel)
            .cloned()
    };
    let gpu_update = Update {
        inspection: snapshot_for(Panel::Gpu),
        debug_requests: pane.input.history.clone(),
        inspected: pane.input.inspected.clone(),
        sessions: std::sync::Arc::new(pane.input.sessions.to_vec()),
        ..Update::default()
    };
    pane.panels.gpu.update(cx, |panel, cx| {
        panel.refresh(&gpu_update, input.clone(), cx)
    });
    let bp_snapshot = snapshot_for(Panel::Breakpoints);
    let bp_list = bp_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.view.breakpoints.as_deref().cloned());
    let bp_error = bp_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.view.error.as_ref())
        .map(|error| error.message.clone());
    pane.panels.breakpoints.update(cx, |panel, cx| {
        panel.set_snapshot(input.clone(), bp_list, bp_error, cx);
    });
    let query = pane
        .input
        .target
        .as_ref()
        .map_or_else(CpuQuery::default, |target| pane.cpu_query(target));
    let cpu_offset = pane
        .input
        .target
        .as_ref()
        .map_or(0, |target| pane.inspection_offset(Some(target), Panel::Cpu));
    pane.panels.cpu.update(cx, |panel, cx| {
        panel.set_snapshot(
            input.clone(),
            snapshot_for(Panel::Cpu),
            query,
            cpu_offset,
            cx,
        );
    });
    let assets = pane.input.assets.clone();
    pane.panels.palette.update(cx, |panel, cx| {
        panel.set_input_with_assets(input, assets, cx);
    });
}
