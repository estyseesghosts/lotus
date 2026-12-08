//! Split geometry for two consoles.
//!
//! The policy is pure: it reads a viewport, a ratio and screen arrangements,
//! asks the model solver for candidate pane bounds, and predicts the guest
//! scale each console can show. It never creates a worker, a view entity or a
//! window. The mounted workspace's measured bounds remain the final authority
//! for placement and touch.

use silvestris_tiling_model::{
    solve, Extent, GeometryContext, LayoutMetrics, NodeSpec, Rect, SplitAxis, TilingPolicy,
    ViewInstanceId, ViewMinimums, Workspace, WorkspaceId,
};

use lotus_session::workspace::{self, Axis};

use crate::lotus_window::{fit_scale, gauge_edge, Metrics, ScreenLayout};

/// Outer size, screen arrangement and fit scale of one console.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TilePlan {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) screens: ScreenLayout,
    pub(crate) scale: f32,
}

/// What the split policy chose for both consoles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SplitPlan {
    /// First tile above the second rather than left of it.
    pub(crate) vertical: bool,
    pub(crate) tiles: [TilePlan; 2],
}

/// An `Auto` choice changes only once the alternative is this much larger, so
/// a resize or divider drag around the crossover does not flip back and forth.
pub(crate) const AUTO_HYSTERESIS: f32 = 0.05;

/// `candidate` replaces `held` only when its score beats `held`'s by
/// [`AUTO_HYSTERESIS`].
pub(crate) fn keep_held<T>(held: Option<(T, f32)>, best: (T, f32)) -> T {
    match held {
        Some((held, score)) if score * (1.0 + AUTO_HYSTERESIS) >= best.1 => held,
        _ => best.0,
    }
}

/// Pane content bounds from the model solver on one candidate axis. The
/// solver supplies the divider position and the ratio constraints; telemetry
/// and the console header are removed by [`tile_plan`]. Invalid geometry has
/// no candidate.
fn pane_bounds(
    vertical: bool,
    width: f32,
    height: f32,
    ratio: f32,
    metrics: Metrics,
) -> Option<[Rect; 2]> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let spec = NodeSpec::split(
        if vertical {
            SplitAxis::Rows
        } else {
            SplitAxis::Columns
        },
        ratio,
        NodeSpec::group([ViewInstanceId(1)]),
        NodeSpec::group([ViewInstanceId(2)]),
    );
    let workspace = Workspace::from_spec(WorkspaceId(1), spec).ok()?;
    let context = GeometryContext {
        viewport: Extent::new(width, height),
        metrics: LayoutMetrics {
            divider: metrics.tile_gap,
            hit: 0.0,
            strip: 0.0,
            padding: 0.0,
            scale: 1.0,
        },
        minimums: ViewMinimums::uniform(Extent::new(1.0, 1.0)),
    };
    let geometry = solve(&workspace, &TilingPolicy::two_pane(), &context).ok()?;
    Some([
        geometry.groups.first()?.content,
        geometry.groups.get(1)?.content,
    ])
}

/// Tile sizes for a split of `width` x `height` (lotus#69). `ratio` is the
/// first tile's share of the split axis. An explicit axis or screen
/// arrangement is kept. `Auto` takes the option with the larger screen scale
/// for the smaller console, preferring left/right and stacked screens on a
/// tie, and keeps `held` unless the other option is [`AUTO_HYSTERESIS`]
/// larger. An even split shows both consoles at one common scale; a moved
/// divider gives each tile its own fit. Sizes are never negative.
pub(crate) fn split_plan(
    width: f32,
    height: f32,
    axis: Axis,
    ratio: f32,
    screens: [workspace::ScreenLayout; 2],
    held: Option<SplitPlan>,
    metrics: Metrics,
) -> SplitPlan {
    let plan = |vertical: bool| {
        let held_screens = held
            .filter(|held| held.vertical == vertical)
            .map(|held| held.tiles.map(|tile| tile.screens));
        let panes = pane_bounds(vertical, width, height, ratio, metrics);
        let tiles = [0, 1].map(|index| {
            let Some(panes) = panes else {
                return TilePlan {
                    width: 0.0,
                    height: 0.0,
                    screens: ScreenLayout::Stacked,
                    scale: 0.0,
                };
            };
            // Each pane gives its outer edge to that console's gauges
            // (lotus#70). The model has already placed the divider.
            let (w, h) = if vertical {
                (
                    width,
                    (panes[index].height - gauge_edge(true, metrics)).max(0.0),
                )
            } else {
                (
                    (panes[index].width - gauge_edge(false, metrics)).max(0.0),
                    height,
                )
            };
            tile_plan(
                w,
                h,
                screens[index],
                held_screens.map(|held| held[index]),
                metrics,
            )
        });
        if !vertical {
            // Same height on both sides keeps the row aligned.
            let height = tiles[0].height.min(tiles[1].height);
            let mut aligned = tiles;
            aligned[0].height = height;
            aligned[1].height = height;
            return SplitPlan {
                vertical,
                tiles: aligned,
            };
        }
        SplitPlan { vertical, tiles }
    };
    let smaller = |plan: &SplitPlan| plan.tiles[0].scale.min(plan.tiles[1].scale);
    let plan = match axis {
        Axis::Horizontal => plan(false),
        Axis::Vertical => plan(true),
        Axis::Auto => {
            let (side, stacked) = (plan(false), plan(true));
            let best = if smaller(&stacked) > smaller(&side) {
                stacked
            } else {
                side
            };
            let held = held.map(|held| {
                let again = if held.vertical { stacked } else { side };
                (again, smaller(&again))
            });
            keep_held(held, (best, smaller(&best)))
        }
    };
    if (ratio - 0.5).abs() < 1e-3 {
        let common = plan.tiles[0].scale.min(plan.tiles[1].scale);
        SplitPlan {
            vertical: plan.vertical,
            tiles: plan.tiles.map(|tile| TilePlan {
                scale: common,
                ..tile
            }),
        }
    } else {
        plan
    }
}

fn tile_plan(
    width: f32,
    height: f32,
    screens: workspace::ScreenLayout,
    held: Option<ScreenLayout>,
    metrics: Metrics,
) -> TilePlan {
    let inner = (
        (width - 2.0 * metrics.screen_gap).max(0.0),
        (height - metrics.tile_header - 2.0 * metrics.screen_gap).max(0.0),
    );
    let fit = |layout| TilePlan {
        width,
        height,
        screens: layout,
        scale: fit_scale(layout, inner.0, inner.1, metrics),
    };
    match screens {
        workspace::ScreenLayout::Stacked => fit(ScreenLayout::Stacked),
        workspace::ScreenLayout::SideBySide => fit(ScreenLayout::SideBySide),
        workspace::ScreenLayout::Auto => {
            let (stacked, side) = (fit(ScreenLayout::Stacked), fit(ScreenLayout::SideBySide));
            let best = if side.scale > stacked.scale {
                side
            } else {
                stacked
            };
            let held = held.map(|layout| {
                let again = fit(layout);
                (again, again.scale)
            });
            keep_held(held, (best, best.scale))
        }
    }
}

/// Resolve one console's requested arrangement against the body it is drawn
/// in. `Auto` keeps `held` inside [`AUTO_HYSTERESIS`] of the better choice so a
/// resize near the crossover does not flip the arrangement. Returns the chosen
/// arrangement and its Fit scale; explicit Native/Double zoom is applied by the
/// caller on top of it.
pub(crate) fn screen_choice(
    screens: workspace::ScreenLayout,
    width: f32,
    height: f32,
    metrics: Metrics,
    held: Option<(workspace::ScreenLayout, f32)>,
) -> (workspace::ScreenLayout, f32) {
    let gui = |layout: workspace::ScreenLayout| match layout {
        workspace::ScreenLayout::SideBySide => ScreenLayout::SideBySide,
        workspace::ScreenLayout::Auto | workspace::ScreenLayout::Stacked => ScreenLayout::Stacked,
    };
    let tile = tile_plan(
        width,
        height,
        screens,
        held.map(|(layout, _)| gui(layout)),
        metrics,
    );
    let chosen = match tile.screens {
        ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
        ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
    };
    (chosen, tile.scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_bounds_use_the_candidate_axis() {
        let side = pane_bounds(false, 1200.0, 700.0, 0.5, Metrics::baseline()).unwrap();
        assert!(side[0].width < 600.0 && side[0].height == 700.0);
        assert!(side[1].x > side[0].x);
        let stacked = pane_bounds(true, 1200.0, 700.0, 0.5, Metrics::baseline()).unwrap();
        assert!(stacked[0].width == 1200.0 && stacked[0].height < 350.0);
        assert!(stacked[1].y > stacked[0].y);
        assert!(pane_bounds(true, 0.0, 700.0, 0.5, Metrics::baseline()).is_none());
    }

    #[test]
    fn pane_bounds_rejects_degenerate_viewports() {
        let metrics = Metrics::baseline();
        assert!(
            pane_bounds(false, 0.0, 0.0, 0.5, metrics).is_none(),
            "zero viewport has no candidate"
        );
        assert!(
            pane_bounds(false, -5.0, 700.0, 0.5, metrics).is_none(),
            "negative width has no candidate"
        );
        assert!(
            pane_bounds(false, 1200.0, f32::NAN, 0.5, metrics).is_none(),
            "NaN height has no candidate"
        );
        assert!(
            pane_bounds(false, f32::INFINITY, 700.0, 0.5, metrics).is_none(),
            "infinite width has no candidate"
        );
        assert!(
            pane_bounds(false, 0.0, 700.0, 0.5, metrics).is_none(),
            "zero width alone has no candidate"
        );
        assert!(
            pane_bounds(false, 1200.0, 0.0, 0.5, metrics).is_none(),
            "zero height alone has no candidate"
        );
        assert!(
            pane_bounds(false, 1200.0, -1.0, 0.5, metrics).is_none(),
            "negative height alone has no candidate"
        );
    }

    #[test]
    fn held_axis_mismatch_is_ignored_in_auto_screen_choice() {
        let held = SplitPlan {
            vertical: false,
            tiles: [TilePlan {
                width: 0.0,
                height: 0.0,
                screens: ScreenLayout::Stacked,
                scale: 0.0,
            }; 2],
        };
        let plan = split_plan(
            800.0,
            1250.0,
            Axis::Vertical,
            0.5,
            [workspace::ScreenLayout::Auto, workspace::ScreenLayout::Auto],
            Some(held),
            Metrics::baseline(),
        );
        assert!(plan.vertical, "explicit vertical axis kept");
        assert_eq!(
            plan.tiles[0].screens,
            ScreenLayout::SideBySide,
            "held horizontal screens ignored for a vertical split"
        );
    }

    #[test]
    fn auto_axis_tie_prefers_side_by_side() {
        // Both orientations floor every tile scale to zero, an exact tie:
        // the side-by-side plan must win, not the stacked one.
        let plan = split_plan(
            100.0,
            100.0,
            Axis::Auto,
            0.5,
            [workspace::ScreenLayout::Auto, workspace::ScreenLayout::Auto],
            None,
            Metrics::baseline(),
        );
        assert!(!plan.vertical, "tied smaller scales prefer side-by-side");
    }

    #[test]
    fn tile_plan_inner_height_subtracts_header_and_gaps() {
        let metrics = Metrics::baseline();
        let tile = tile_plan(
            200.0,
            200.0,
            workspace::ScreenLayout::Stacked,
            None,
            metrics,
        );
        assert_eq!(
            tile.scale,
            fit_scale(ScreenLayout::Stacked, 176.0, 148.0, metrics),
            "inner size subtracts header and screen gaps"
        );
    }

    #[test]
    fn tile_plan_auto_tie_prefers_stacked() {
        // Inner 720x484: stacked scale (484-12)/480 and side-by-side scale
        // (720-12)/720 are both 59/60, an exact tie.
        let tile = tile_plan(
            744.0,
            536.0,
            workspace::ScreenLayout::Auto,
            None,
            Metrics::baseline(),
        );
        assert_eq!(
            tile.screens,
            ScreenLayout::Stacked,
            "tied fit scales prefer stacked"
        );
    }
}
