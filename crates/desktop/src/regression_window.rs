use gpui::div;
use gpui::prelude::BorrowAppContext;
use gpui::prelude::Context;
use gpui::prelude::Element;
use gpui::prelude::FluentBuilder;
use gpui::prelude::InteractiveElement;
use gpui::prelude::IntoElement;
use gpui::prelude::ParentElement;
use gpui::prelude::Refineable;
use gpui::prelude::Render;
use gpui::prelude::RenderOnce;
use gpui::prelude::StatefulInteractiveElement;
use gpui::prelude::Styled;
use gpui::prelude::StyledImage;
use gpui::prelude::VisualContext;
use gpui::px;
use gpui::size;
use gpui::App;
use gpui::AppContext as _;
use gpui::Bounds;
use gpui::TaskExt as _;
use gpui::Window;
use gpui::WindowHandle;
use lotus_runner::assertions::AssertionResult;
use lotus_runner::assessment::Status;
use lotus_runner::history;
use lotus_runner::history::Comparison;
use lotus_runner::history::Detail;
use lotus_runner::history::Entry;
use silvestris::controls::Button;
use std::io;
use std::path::PathBuf;

struct Opened(WindowHandle<RegressionWindow>);
impl gpui::Global for Opened {}

pub fn open(cx: &mut App, root: PathBuf) {
    if let Some(handle) = cx.try_global::<Opened>().map(|opened| opened.0) {
        if handle
            .update(cx, |view, window, cx| {
                view.refresh(cx);
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(880.), px(570.)), cx);
    let mut options = silvestris::window_role::role_options(
        silvestris::window_role::WindowRole::Document,
        "Regression History",
        bounds,
        cx,
    );
    options.window_min_size = Some(size(px(600.), px(390.)));
    match silvestris::chrome::open_window(options, cx, |_, cx| {
        cx.new(|cx| {
            let mut view = RegressionWindow {
                root,
                entries: Vec::new(),
                selected: None,
                baseline: None,
                comparison: None,
                busy: false,
                error: None,
            };
            view.refresh(cx);
            view
        })
    }) {
        Ok(handle) => cx.set_global(Opened(handle)),
        Err(error) => tracing::warn!(%error, "cannot open regression history"),
    }
}

pub fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<Opened>().map(|opened| opened.0) {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

struct RegressionWindow {
    root: PathBuf,
    entries: Vec<Entry>,
    selected: Option<Detail>,
    baseline: Option<String>,
    comparison: Option<Comparison>,
    busy: bool,
    error: Option<String>,
}

impl RegressionWindow {
    fn read<T: Send + 'static>(
        &mut self,
        cx: &mut Context<'_, Self>,
        work: impl FnOnce(PathBuf) -> io::Result<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let root = self.root.clone();
        let task = cx.background_executor().spawn(async move { work(root) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(value) => apply(view, value),
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<'_, Self>) {
        self.read(
            cx,
            |root| history::list(&root),
            |view, rows| view.entries = rows,
        );
    }

    fn select(&mut self, id: String, cx: &mut Context<'_, Self>) {
        self.read(
            cx,
            move |root| history::detail(&root, &id),
            |view, detail| {
                view.selected = Some(detail);
                view.comparison = None;
            },
        );
    }

    fn compare(&mut self, cx: &mut Context<'_, Self>) {
        let (Some(baseline), Some(selected)) = (&self.baseline, &self.selected) else {
            return;
        };
        let baseline = baseline.clone();
        let candidate = selected.suite.id.clone();
        self.read(
            cx,
            move |root| history::compare(&root, &baseline, &candidate),
            |view, diff| {
                view.comparison = Some(diff);
            },
        );
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Pass => "PASS",
        Status::Fail => "FAIL",
        Status::Incomplete => "INCOMPLETE",
        Status::Flaky => "FLAKY",
    }
}

fn short(value: &str) -> &str {
    value.get(..12).unwrap_or(value)
}

fn failure(assertion: &AssertionResult) -> String {
    format!(
        "Assertion {} ({}) expected {}, observed {}",
        assertion.index + 1,
        assertion.kind,
        assertion.expected,
        assertion.actual
    )
}

impl Render for RegressionWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = crate::theme::palette(cx);
        let selected = self.selected.as_ref().map(|detail| &detail.suite.id);
        let list = self.record_list(selected, cx);
        let can_compare =
            selected.is_some() && self.baseline.is_some() && selected != self.baseline.as_ref();
        let mut details = div()
            .id("regression-details")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_2()
            .overflow_y_scroll()
            .child(self.controls(selected, can_compare, cx));
        if let Some(baseline) = &self.baseline {
            details = details.child(format!("Baseline suite {}", short(baseline)));
        }
        if let Some(detail) = &self.selected {
            details = details.child(format!(
                "{} · revision {} · worker {}",
                status(detail.suite.status),
                short(&detail.suite.declared_revision),
                short(&detail.suite.worker_sha256)
            ));
        }
        if let Some(comparison) = &self.comparison {
            details = comparison_details(details, comparison);
        } else if let Some(detail) = &self.selected {
            details = selected_details(details, detail);
        }
        if let Some(error) = &self.error {
            details = details.child(error.clone());
        } else if self.busy {
            details = details.child("Reading suite reports…");
        } else if self.entries.is_empty() {
            details = details.child("No completed regression suites in this host's history.");
        }
        self.body(theme, list, details, cx)
    }
}

impl RegressionWindow {
    /// One button per retained suite, selected when it is shown.
    fn record_list(
        &self,
        selected: Option<&String>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut list = div()
            .id("regression-list")
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll();
        for entry in &self.entries {
            let id = entry.id.clone();
            list = list.child(
                Button::new(
                    id.clone(),
                    format!(
                        "{} · {} · {}",
                        status(entry.status),
                        short(&entry.declared_revision),
                        short(&id)
                    ),
                )
                .selected(selected == Some(&id))
                .disabled(self.busy)
                .on_click(cx.listener(move |view, _, _, cx| view.select(id.clone(), cx))),
            );
        }
        list
    }

    /// Baseline and comparison buttons.
    fn controls(
        &self,
        selected: Option<&String>,
        can_compare: bool,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("use-baseline", "Set as baseline")
                    .disabled(self.busy || selected.is_none())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.baseline =
                            view.selected.as_ref().map(|detail| detail.suite.id.clone());
                        view.comparison = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("compare-suites", "Compare with baseline")
                    .disabled(self.busy || !can_compare)
                    .on_click(cx.listener(|view, _, _, cx| view.compare(cx))),
            )
    }

    /// The window chrome and its two columns.
    fn body(
        &self,
        theme: crate::theme::Palette,
        list: gpui::Stateful<gpui::Div>,
        details: gpui::Stateful<gpui::Div>,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        silvestris::chrome::WindowFrame::new("Regression History")
            .role(silvestris::window_role::WindowRole::Document)
            .child(
                div()
                    .size_full()
                    // The document surface under the window chrome.
                    .bg(theme.content)
                    .text_color(theme.text)
                    .flex()
                    .gap_4()
                    .p_4()
                    .child(
                        div()
                            .w(crate::ui_scale::ui_px(255., cx))
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                Button::new("regression-refresh", "Refresh")
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
                            )
                            .child(list),
                    )
                    .child(details),
            )
    }
}

/// One line per compared case with its checkpoint and assertion changes.
fn comparison_details(
    mut details: gpui::Stateful<gpui::Div>,
    comparison: &Comparison,
) -> gpui::Stateful<gpui::Div> {
    for case in &comparison.cases {
        let old = case.baseline.map(status).unwrap_or("Absent");
        let new = case.candidate.map(status).unwrap_or("Absent");
        let observation = match case.observation {
            "compared" => "",
            "scenario_changed" => " · Scenario definition changed",
            "inconclusive" => " · Comparable evidence unavailable",
            "added" => " · Added",
            "removed" => " · Removed",
            _ => "",
        };
        details = details.child(format!(
            "{} · {old} → {new}{observation}",
            case.scenario.display()
        ));
        if let Some(change) = &case.checkpoint {
            let before = change
                .baseline_sha256
                .as_deref()
                .map(short)
                .unwrap_or("Absent");
            let after = change
                .candidate_sha256
                .as_deref()
                .map(short)
                .unwrap_or("Absent");
            details = details.child(format!(
                "{} screen at frame {} · {before} → {after}",
                change.screen, change.frame
            ));
        }
        if let Some(change) = &case.assertion_change {
            details = details.child(format!(
                "Assertion {} ({}) observed {} → {}",
                change.candidate.index + 1,
                change.candidate.kind,
                change.baseline.actual,
                change.candidate.actual
            ));
        }
        if let Some(assertion) = &case.first_failure {
            details = details.child(failure(assertion));
        }
    }
    details
}

/// Every case of one suite with its failure and error.
fn selected_details(
    mut details: gpui::Stateful<gpui::Div>,
    detail: &Detail,
) -> gpui::Stateful<gpui::Div> {
    for case in &detail.cases {
        details = details.child(format!(
            "{} · {}",
            status(case.status),
            case.scenario.display()
        ));
        if let Some(assertion) = &case.first_failure {
            details = details.child(failure(assertion));
        }
        if let Some(error) = &case.error {
            details = details.child(error.clone());
        }
    }
    details
}
