//! #138: Settings as a System Preferences-style window (HIG pp. 243-244,
//! 347-350; silvestris docs/preferences.md). Overview of category icons,
//! one pane per registry Group, registry subgroups as the pane's tabs.
//! The toolbar holds the scope pop-up and a search field for its settings registry.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use super::{
    display, Descriptor, Group, Kind, Opened, Owner, RootInputs, RootStatus, SettingsEvent,
    SettingsWindow, Target, Value,
};
use crate::theme;
use gpui::prelude::FluentBuilder;
use gpui::AppContext as _;
use gpui::{
    div, px, AnyElement, Bounds, Context, Entity, ImageFormat, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, Window,
};
use silvestris::controls::{Segment, TextField};
use silvestris::preferences::{
    self as prefs, Form, FormRow, FormRowLayout, PreferenceCategory, PreferencesHost,
    PreferencesSizing, TabView,
};
use silvestris::ActiveTheme;

/// Register `settings.close` (Escape, keymap-spec R8) in the application
/// registry, once. The handler runs inside this window's dispatch, so it
/// must work through its `&mut Window` parameter: a nested
/// `WindowHandle::update` on the same window fails because gpui has the
/// window taken out while dispatching.
pub(crate) fn register_close_command(
    registry: &Entity<silvestris::command::CommandRegistry>,
    cx: &mut gpui::App,
) {
    let id = silvestris::core::command::CommandId::new("settings.close");
    if registry.read(cx).descriptors().get(&id).is_some() {
        return;
    }
    registry.update(cx, |registry, cx| {
        registry
            .register(
                silvestris::core::command::CommandDescriptor::action(
                    "settings.close",
                    "Close Settings",
                )
                .shortcut("escape"),
                |_, window, cx| {
                    if let Some(Some(view)) = window.root::<SettingsWindow>() {
                        let preferences = view.read(cx).preferences.clone();
                        closing(&preferences, window, cx);
                        view.update(cx, |_, cx| cx.emit(SettingsEvent::Closed));
                        window.remove_window();
                    }
                },
                cx,
            )
            .expect("unique settings.close command");
    });
}

/// Reload on any settings change in this process (the window's own edits, MCP,
/// presets: `Supervisor::settings_revision`, checked at the router's 250 ms) and
/// on activation, which picks up edits another process saved meanwhile.
pub(super) fn spawn_host_watcher(
    host: Option<Arc<lotus_session::supervisor::Supervisor>>,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) {
    if let Some(host) = host {
        cx.spawn(async move |this, cx| {
            let mut seen = host.settings_service().settings_revision();
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let now = host.settings_service().settings_revision();
                let changed = now != seen;
                seen = now;
                let assets = host.asset_service().assets();
                if this
                    .update(cx, |view, cx| {
                        if changed {
                            view.refresh(cx);
                        }
                        if view.assets.seen != assets {
                            view.assets.seen = assets;
                            cx.notify();
                        }
                        crate::settings_window::controllers::refresh_controllers(view, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    cx.observe_window_activation(window, |view, window, cx| {
        if window.is_window_active() {
            view.refresh(cx);
        } else {
            crate::settings_window::bindings::binding_window_deactivated(view, cx);
        }
    })
    .detach();
}

/// Window options for the Settings window: fixed preferences size, saved origin.
pub(super) fn settings_options(
    saved: Option<Bounds<gpui::Pixels>>,
    cx: &mut gpui::App,
) -> gpui::WindowOptions {
    let size = gpui::size(px(silvestris::preferences::WINDOW_WIDTH), px(480.0));
    let bounds = saved
        .map(|b| Bounds::new(b.origin, size))
        .unwrap_or_else(|| Bounds::centered(None, size, cx));
    silvestris::window_role::role_options(
        silvestris::window_role::WindowRole::Preferences,
        OVERVIEW_TITLE,
        bounds,
        cx,
    )
}

/// Build the Settings window entity and its close hook.
pub(super) fn build_settings_window(
    window: &mut Window,
    cx: &mut gpui::App,
    preferences: &Entity<crate::desktop_preferences::DesktopPreferences>,
    host: Option<Arc<lotus_session::supervisor::Supervisor>>,
    control: bool,
    inputs: RootInputs,
    target: Target,
) -> Entity<SettingsWindow> {
    cx.new(|cx| {
        let view = SettingsWindow::new(
            preferences.clone(),
            host,
            control,
            inputs,
            target,
            window,
            cx,
        );
        let remember = preferences.clone();
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            closing(&remember, window, cx);
            drop(this.update(cx, |_, cx| cx.emit(SettingsEvent::Closed)));
            true
        });
        view
    })
}

/// Push the root's current status snapshots into the open Settings window.
pub(crate) fn update_open_status(status: RootStatus, cx: &mut gpui::App) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        drop(handle.update(cx, |view, _, cx| {
            view.set_mcp_status(status.mcp_status, cx);
            if view.root_status.presence_status != status.presence_status {
                view.root_status.presence_status = status.presence_status;
                cx.notify();
            }
        }));
    }
}

/// Close the Settings window; the main window calls this when it closes.
pub(crate) fn close(cx: &mut gpui::App) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        drop(handle.update(cx, |view, window, cx| {
            closing(&view.preferences, window, cx);
            cx.emit(SettingsEvent::Closed);
            window.remove_window();
        }));
    }
}

/// Every way the window closes (title bar, Esc, the main window closing) saves
/// its bounds and forgets the handle. `remove_window` skips
/// `on_window_should_close`, so the Esc and main-window paths call this
/// themselves.
pub(super) fn closing(
    preferences: &Entity<crate::desktop_preferences::DesktopPreferences>,
    window: &Window,
    cx: &mut gpui::App,
) {
    // "how a window should be opened after it has been closed" (gpui window.rs
    // `window_bounds`); `bounds()` drifts by the title bar on Windows.
    let bounds = window.window_bounds().get_bounds();
    let origin = bounds.origin;
    let size = bounds.size;
    preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| {
            store.values.settings_bounds = Some([
                f32::from(origin.x),
                f32::from(origin.y),
                f32::from(size.width),
                f32::from(size.height),
            ]);
        });
    });
    cx.remove_global::<Opened>();
}

/// Overview title (the 10.6 overview window is titled with the app's name).
pub(super) const OVERVIEW_TITLE: &str = "Lotus Settings";
pub(super) const LABEL_WIDTH: f32 = 200.0;
/// More subgroups than this become headings instead of tabs (a 668 px window
/// fits about five 10.6 tabs).
pub(super) const MAX_TABS: usize = 5;

macro_rules! icon {
    ($name:literal) => {{
        static IMAGE: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
            Arc::new(gpui::Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!(concat!("../../assets/prefs/", $name, ".svg")).to_vec(),
            ))
        });
        IMAGE.clone()
    }};
}

pub(super) fn group_id(group: Group) -> &'static str {
    match group {
        Group::General => "general",
        Group::SessionsStorage => "sessions",
        Group::Emulation => "emulation",
        Group::GraphicsDisplay => "graphics",
        Group::AudioDevices => "audio",
        Group::Controls => "controls",
        Group::DebuggingTracing => "debugging",
        Group::McpAutomation => "automation",
        Group::Discord => "presence",
        Group::Advanced => "advanced",
    }
}

pub(super) fn group_from(id: &str) -> Option<Group> {
    Group::ALL.into_iter().find(|g| group_id(*g) == id)
}

pub(super) fn group_icon(group: Group) -> Arc<gpui::Image> {
    match group {
        Group::General => icon!("general"),
        Group::SessionsStorage => icon!("sessions"),
        Group::Emulation => icon!("emulation"),
        Group::GraphicsDisplay => icon!("graphics"),
        Group::AudioDevices => icon!("audio"),
        Group::Controls => icon!("controls"),
        Group::DebuggingTracing => icon!("debugging"),
        Group::McpAutomation => icon!("automation"),
        Group::Discord => icon!("presence"),
        Group::Advanced => icon!("advanced"),
    }
}

/// Settings category artwork. Generic roles come from Silvestris: the full
/// colour Aqua pictorial in Aqua and the monochrome Geist pictogram in Geist.
/// A Lotus silhouette is kept only where neither family names the domain
/// honestly (saved sessions and debugger tracing).
pub(super) fn category_artwork(group: Group, cx: &gpui::App) -> AnyElement {
    use silvestris::icons::{GeistPictogram, PictorialImage, PictorialState};
    use silvestris::{ActiveTheme, ThemeFamily};

    let theme = cx.theme().clone();
    let state = PictorialState::normal();
    let slot = crate::ui_scale::ui_px(prefs::ICON_SIZE, cx);
    let geist = |pictogram: GeistPictogram| {
        div()
            .size(slot)
            .flex()
            .items_center()
            .justify_center()
            .child(pictogram.themed_element(crate::ui_scale::ui_length(16.0, cx), state, &theme))
            .into_any_element()
    };
    match group {
        Group::General => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Settings)
            } else {
                PictorialImage::Preferences.element(state)
            }
        }
        Group::Emulation | Group::Controls => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Gamepad2)
            } else if group == Group::Emulation {
                PictorialImage::HandheldConsole.element(state)
            } else {
                PictorialImage::GameController.element(state)
            }
        }
        Group::GraphicsDisplay => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Monitor)
            } else {
                PictorialImage::Display.element(state)
            }
        }
        Group::AudioDevices => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Volume2)
            } else {
                PictorialImage::Speaker.element(state)
            }
        }
        Group::McpAutomation => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Bot)
            } else {
                PictorialImage::Automation.element(state)
            }
        }
        Group::Discord => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::MessageSquare)
            } else {
                PictorialImage::ChatBubbles.element(state)
            }
        }
        Group::Advanced => {
            if theme.id.family == ThemeFamily::Geist {
                geist(GeistPictogram::Wrench)
            } else {
                PictorialImage::Wrench.element(state)
            }
        }
        // No honest framework role for saved sessions or debugger tracing.
        Group::SessionsStorage | Group::DebuggingTracing => gpui::img(group_icon(group).clone())
            .size(slot)
            .into_any_element(),
    }
}

/// Overview bands, like System Preferences' Personal/Hardware/… rows.
pub(super) const BANDS: [(&str, &[Group]); 3] = [
    (
        "Lotus",
        &[Group::General, Group::SessionsStorage, Group::Discord],
    ),
    (
        "Emulation",
        &[
            Group::Emulation,
            Group::GraphicsDisplay,
            Group::AudioDevices,
            Group::Controls,
        ],
    ),
    (
        "Development",
        &[
            Group::DebuggingTracing,
            Group::McpAutomation,
            Group::Advanced,
        ],
    ),
];

#[derive(Default)]
pub(super) struct PreferencesState {
    pub(super) tabs: HashMap<Group, &'static str>,
    pub(super) fields: HashMap<String, Entity<TextField>>,
    pub(super) field_errors: HashMap<String, String>,
    /// Fields whose text changed but has not been submitted. Quit commits
    /// these before the preferences writer flushes.
    pub(super) dirty: std::collections::HashSet<String>,
    pub(super) search: Option<Entity<TextField>>,
    pub(super) reset_card: Option<Target>,
    /// Last local-approval failure, shown with the asset list.
    pub(super) asset_error: Option<String>,
    pub(super) pane_scroll: gpui::ScrollHandle,
    pub(super) reveal: Option<&'static Descriptor>,
}

/// Build the single host that owns outer Settings navigation, measurement and
/// scroll state. The pane callback delegates to Lotus's one content builder.
pub(super) fn make_preferences_host(
    owner: gpui::WeakEntity<SettingsWindow>,
    categories: Vec<PreferenceCategory>,
    chrome_height: f32,
) -> PreferencesHost {
    PreferencesHost::new(
        OVERVIEW_TITLE,
        categories,
        PreferencesSizing::new(prefs::WINDOW_WIDTH, chrome_height),
        move |id, window, cx| {
            owner
                .update(cx, |view, cx| pane_content(view, id, window, cx))
                .unwrap_or_else(|_| div().into_any_element())
        },
    )
}

/// One pane's visible rows and how they are grouped.
struct PaneRows {
    tabbed: bool,
    tab: &'static str,
    grouped: bool,
    rows: Vec<&'static Descriptor>,
}

pub(super) fn render_preferences(
    view: &mut SettingsWindow,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let search = crate::settings_window::catalog::search_field(view, window, cx);
    let query = search.read(cx).text().trim().to_lowercase();
    let host = view.preferences_host.clone();
    host.update(cx, |host, cx| {
        host.retain(window, cx);
    });
    crate::settings_window::catalog::sync_selected_group(view, cx);
    let title = host.read(cx).title();
    window.set_window_title(&title);
    // Search and scope are Lotus application behaviour. They are a plain
    // header inside the content area, not a second navigation toolbar.
    let header = div()
        .flex()
        .items_center()
        .gap(crate::ui_scale::ui_px(12.0, cx))
        .px(crate::ui_scale::ui_px(12.0, cx))
        .py(crate::ui_scale::ui_px(6.0, cx))
        .child(crate::settings_window::scope::scope_popup(view, cx))
        .child(
            div()
                .w(crate::ui_scale::ui_px(166.0, cx))
                .child(search.clone()),
        );
    let content = if query.is_empty() {
        host.clone().into_any_element()
    } else {
        crate::settings_window::catalog::render_search(view, &query, cx)
    };
    let root = div()
        .id("settings-root")
        .debug_selector(|| "settings-root".into())
        .track_focus(&view.focus)
        .key_context(crate::keymap::SETTINGS)
        .size_full()
        .flex()
        .flex_col()
        .when(matches!(view.target, Target::Card(_)), |root| {
            root.child(
                div()
                    .px(crate::ui_scale::ui_px(16.0, cx))
                    .py(crate::ui_scale::ui_px(8.0, cx))
                    .child(crate::settings_window::editors::card_reset_control(
                        view, cx,
                    )),
            )
        })
        .child(header)
        .child(content);
    silvestris::chrome::WindowFrame::new(title)
        .role(silvestris::window_role::WindowRole::Preferences)
        .child(super::bindings::release_captured_on_key_up(root, cx))
        .into_any_element()
}

/// Lotus's one pane-content builder, called by `PreferencesHost` with the
/// selected pane id. Unknown ids get a safe pane rather than a panic.
fn pane_content(
    view: &mut SettingsWindow,
    id: &SharedString,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let Some(group) = group_from(id) else {
        return div().child("Unknown settings pane").into_any_element();
    };
    view.group = group;
    render_pane(view, group, window, cx)
}

fn render_pane(
    view: &mut SettingsWindow,
    group: Group,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let subgroups = crate::settings_window::catalog::subgroups(view, group);
    let rows = pane_rows(view, group);
    let body = pane_body(view, group, &rows, window, cx);
    let mut view = TabView::new(SharedString::from(format!("pane-{}", group_id(group))))
        // The preferences host measures the pane to fit the window. An
        // intrinsic tab view reports its natural height instead of the
        // fill height, and sizes its box to the pane width.
        .size_mode(silvestris::controls::TabSizeMode::Intrinsic)
        .scroll_handle(view.prefs.pane_scroll.clone());
    if rows.tabbed {
        let this = cx.entity().downgrade();
        let tabs = subgroups
            .iter()
            .map(|s| Segment::new(*s, subgroup_label(s)))
            .collect();
        view = view.tabs(tabs, rows.tab).on_select(move |id, _, cx| {
            let id = id.clone();
            this.update(cx, |view, cx| {
                if let Some(s) = crate::settings_window::catalog::subgroups(view, group)
                    .into_iter()
                    .find(|s| *s == id.as_ref())
                {
                    crate::settings_window::bindings::cancel_binding_capture(view, cx);
                    view.prefs.tabs.insert(group, s);
                    view.prefs.pane_scroll = gpui::ScrollHandle::new();
                    cx.notify();
                }
            })
            .ok();
        });
    }
    view.child(body).into_any_element()
}

pub(super) fn reveal_binding(
    window: &mut SettingsWindow,
    setting: &'static Descriptor,
    cx: &mut Context<'_, SettingsWindow>,
) {
    crate::settings_window::bindings::cancel_binding_capture(window, cx);
    window.prefs.reveal = Some(setting);
    cx.notify();
}

pub(super) fn binding_preview_visible(window: &SettingsWindow, cx: &gpui::App) -> bool {
    window
        .preferences_host
        .read_with(cx, |host, _| host.current().cloned())
        .and_then(|id| group_from(&id))
        == Some(Group::Controls)
        && window.prefs.tabs.get(&Group::Controls) == Some(&"Bindings")
}

#[cfg(all(test, debug_assertions))]
pub(super) fn show_bindings(
    view: &mut SettingsWindow,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) {
    crate::settings_window::catalog::show_group(view, Group::Controls, window, cx);
    view.prefs.tabs.insert(Group::Controls, "Bindings");
}

pub(super) fn field_text(descriptor: &Descriptor, value: &Value) -> String {
    // Host rows are read-only: show paths as text and handle maps as `handle = path`.
    if descriptor.owner == Owner::Host && matches!(descriptor.kind, Kind::Json { .. }) {
        let path = |value: &Value| {
            value
                .as_str()
                .or_else(|| value["path"].as_str())
                .map_or_else(|| value.to_string(), str::to_owned)
        };
        return match value {
            Value::Object(map) if map.is_empty() => "None".into(),
            Value::Object(map) => map
                .iter()
                .map(|(handle, value)| format!("{handle} = {}", path(value)))
                .collect::<Vec<_>>()
                .join("; "),
            other => path(other),
        };
    }
    match &descriptor.kind {
        Kind::Integer { nullable: true, .. } if value.is_null() => String::new(),
        Kind::String { .. } => value.as_str().unwrap_or_default().to_owned(),
        Kind::Json { .. } | Kind::Bindings { .. } => value.to_string(),
        _ => display(value),
    }
}

pub(super) fn parse_field(descriptor: &Descriptor, text: &str) -> Result<Value, String> {
    let value = match &descriptor.kind {
        Kind::String { .. } => Value::String(text.to_owned()),
        Kind::Json { .. } | Kind::Bindings { .. } => {
            serde_json::from_str(text).map_err(|error| format!("{}: {error}", descriptor.label))?
        }
        Kind::Integer { nullable: true, .. } if text.trim().is_empty() => Value::Null,
        Kind::Integer { .. } => Value::from(
            text.trim()
                .parse::<i64>()
                .map_err(|_| format!("{} requires a whole number.", descriptor.label))?,
        ),
        Kind::Float { .. } => Value::from(
            text.trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .ok_or_else(|| format!("{} requires a finite number.", descriptor.label))?,
        ),
        _ => return Err("Unsupported editor".into()),
    };
    descriptor
        .validate(&value)
        .map_err(|error| error.to_string())?;
    Ok(value)
}

pub(super) fn subgroup_label(subgroup: &str) -> String {
    // Registry subgroups are short identifiers ("cpu", "audio_input"…).
    subgroup
        .split(['_', '-'])
        .filter(|w| !w.is_empty())
        .enumerate()
        .map(|(i, w)| {
            let mut chars = w.chars();
            match chars.next() {
                Some(f) if i == 0 => format!("{}{}", f.to_uppercase(), chars.as_str()),
                _ => w.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn bounds_from(value: &Value) -> Option<Bounds<gpui::Pixels>> {
    let list = value.as_array()?;
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| list.get(i).and_then(Value::as_f64));
    let (x, y, w, h) = (x? as f32, y? as f32, w? as f32, h? as f32);
    if ![x, y, w, h].into_iter().all(f32::is_finite) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    // The fixed Settings window restores only its origin; pane sizing can
    // legitimately produce bounds smaller than the legacy window minimum.
    Some(Bounds::new(
        gpui::point(px(x), px(y)),
        gpui::size(px(w), px(h)),
    ))
}

/// The descriptors shown in a pane, filtered to the selected tab when tabbed.
fn pane_rows(view: &mut SettingsWindow, group: Group) -> PaneRows {
    let subgroups = crate::settings_window::catalog::subgroups(view, group);
    let tabbed = (2..=MAX_TABS).contains(&subgroups.len());
    let tab = view
        .prefs
        .tabs
        .get(&group)
        .copied()
        .filter(|t| subgroups.contains(t))
        .or_else(|| subgroups.first().copied())
        .unwrap_or("");
    let rows: Vec<&'static Descriptor> = view
        .rows(group)
        .into_iter()
        .filter(|d| !tabbed || d.subgroup == tab)
        .collect();
    PaneRows {
        tabbed,
        tab,
        grouped: !tabbed && subgroups.len() > 1,
        rows,
    }
}

/// Group-specific sections followed by the form rows, one form per subgroup.
fn pane_body(
    view: &mut SettingsWindow,
    group: Group,
    rows: &PaneRows,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let mut body = div()
        .flex()
        .flex_col()
        .gap(crate::ui_scale::ui_px(12.0, cx))
        .children(crate::settings_window::editors::status_notes(
            view, group, cx,
        ));
    if group == Group::General && view.target == Target::Global {
        body = body.child(Form::new(LABEL_WIDTH).rows(
            crate::settings_window::appearance::appearance_rows(view, cx),
        ));
        // Interface and text scale is application-wide; a card or live
        // secondary scope must never change it.
        body = body.child(
            Form::new(LABEL_WIDTH).separators(true).row(
                FormRow::new("Interface and Text Size", view.scale_section.clone())
                    .layout(FormRowLayout::Stacked),
            ),
        );
    }
    if group == Group::SessionsStorage {
        if let Some(section) = crate::settings_window::assets::assets_section(view, cx) {
            body = body.child(section);
        }
    }
    if group == Group::Controls {
        if rows.tab == "Bindings" {
            body = body.child(crate::settings_window::bindings::render_binding_preview(
                view, cx,
            ));
        } else {
            body = body.child(crate::settings_window::controllers::render_controllers(
                view, cx,
            ));
        }
    }
    let mut current: Option<&'static str> = None;
    let mut form_rows = Vec::new();
    for &descriptor in &rows.rows {
        if rows.grouped && current != Some(descriptor.subgroup) {
            if !form_rows.is_empty() {
                body = body.child(Form::new(LABEL_WIDTH).rows(std::mem::take(&mut form_rows)));
            }
            current = Some(descriptor.subgroup);
            body = body.child(
                div()
                    .pt(crate::ui_scale::ui_px(4.0, cx))
                    .font_weight(theme::palette(cx).heading_weight)
                    .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                    .child(subgroup_label(descriptor.subgroup)),
            );
        }
        form_rows.push(crate::settings_window::editors::form_row(
            view, descriptor, window, cx,
        ));
    }
    if !form_rows.is_empty() {
        body = body.child(Form::new(LABEL_WIDTH).rows(form_rows));
    }
    body.into_any_element()
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::lotus_window::test_preview;
    use gpui::Render;
    use gpui::{Focusable, TestAppContext};
    use lotus_session::supervisor::{SettingsTarget, Supervisor};
    use lotus_session::telemetry::Actor;
    use lotus_settings::Registry;

    /// Containment is the contract. Fractional scaling rounds the two right
    /// edges independently, so allow half a logical pixel of slack.
    fn assert_stays_inside(error: Bounds<gpui::Pixels>, row: Bounds<gpui::Pixels>) {
        let slack = px(0.5);
        assert!(
            error.left() >= row.left() - slack,
            "error {error:?} leaves row {row:?}"
        );
        assert!(
            error.right() <= row.right() + slack,
            "error {error:?} leaves row {row:?}"
        );
    }

    #[test]
    fn every_category_artwork_paints_in_every_theme() {
        struct Matrix;
        impl Render for Matrix {
            fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
                div().flex().children(
                    Group::ALL
                        .into_iter()
                        .map(|group| category_artwork(group, cx)),
                )
            }
        }
        for theme in silvestris::ThemeId::ALL {
            let mut app = TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (_, cx) = app.add_window_view(|_, _| Matrix);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    #[test]
    fn host_locations_read_as_paths_and_handles() {
        let registry = Registry::builtin();
        let text = |key: &str, value: Value| field_text(registry.get(key).unwrap(), &value);
        assert_eq!(
            text("lotus.host.storage_root", Value::from(r"D:\lotus\data")),
            r"D:\lotus\data"
        );
        assert_eq!(text("lotus.host.assets", serde_json::json!({})), "None");
        assert_eq!(
            text(
                "lotus.host.source_roots",
                serde_json::json!({"game": {"path": "C:/src", "from": "/opt/build"},
                    "lib": {"path": "C:/lib", "from": null}})
            ),
            "game = C:/src; lib = C:/lib"
        );
    }

    #[test]
    fn scalar_and_structured_editors_use_registry_validation() {
        let string = Registry::builtin()
            .descriptors()
            .iter()
            .find(|descriptor| {
                matches!(
                    descriptor.kind,
                    Kind::String {
                        choices: None,
                        hex: false,
                        exact_len: None,
                        ..
                    }
                )
            })
            .expect("string setting");
        assert_eq!(
            parse_field(string, "test").unwrap(),
            Value::String("test".into())
        );
        let bindings = Registry::builtin()
            .descriptors()
            .iter()
            .find(|descriptor| matches!(descriptor.kind, Kind::Bindings { .. }))
            .expect("input binding setting");
        assert_eq!(
            parse_field(bindings, "[]").unwrap(),
            Value::Array(Vec::new())
        );
        assert!(parse_field(bindings, "{}").is_err());
        assert!(parse_field(bindings, "[").is_err());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn invalid_text_stays_beside_the_control_until_corrected() {
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            let mut view = SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                None,
                false,
                RootInputs::new(None, RootStatus::default()),
                Target::Global,
                window,
                cx,
            );
            crate::settings_window::catalog::show_group(&mut view, Group::Discord, window, cx);
            view
        });
        let key = "lotus.desktop.discord_application_id";
        let invalid = "invalid-lotus.desktop.discord_application_id";
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        };
        cx.simulate_resize(gpui::size(px(668.), px(480.)));
        cx.simulate_scale_factor_change(1.75);
        draw(cx);
        cx.update(|window, cx| {
            let field = settings.read(cx).prefs.fields[key].clone();
            window.focus(&field.focus_handle(cx), cx);
        });
        let too_long = "1234567890".repeat(4);
        cx.simulate_input(&too_long);
        cx.simulate_keystrokes("enter");
        draw(cx);
        let error = cx.debug_bounds(invalid).unwrap();
        let row = cx
            .debug_bounds("row-lotus.desktop.discord_application_id")
            .unwrap();
        assert_stays_inside(error, row);
        cx.update(|_, cx| {
            let view = settings.read(cx);
            assert_eq!(view.prefs.fields[key].read(cx).text(), too_long);
            assert_eq!(
                crate::lotus_window::preferences_of(&main, cx)
                    .read(cx)
                    .value(key)
                    .unwrap_or_default(),
                Value::Null
            );
            assert!(view.error.is_none());
        });
        // A rejected draft is local to its row and survives a window resize.
        cx.simulate_resize(gpui::size(px(1024.), px(640.)));
        draw(cx);
        let error = cx.debug_bounds(invalid).unwrap();
        let row = cx
            .debug_bounds("row-lotus.desktop.discord_application_id")
            .unwrap();
        assert_stays_inside(error, row);
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("123456789012345678");
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(cx.debug_bounds(invalid).is_none());
        assert_eq!(
            cx.update(|_, cx| crate::lotus_window::preferences_of(&main, cx)
                .read(cx)
                .value(key)
                .unwrap_or_default()),
            Value::from("123456789012345678")
        );
    }

    #[test]
    fn typing_and_escape_filter_settings_without_changing_the_pane() {
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                None,
                false,
                RootInputs::new(None, RootStatus::default()),
                Target::Global,
                window,
                cx,
            )
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let search = settings.read(cx).prefs.search.as_ref().unwrap().clone();
            window.focus(&search.read(cx).focus_handle(cx), cx);
        });
        cx.simulate_keystrokes("d i s c o r d");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = settings.read(cx);
            assert_eq!(
                view.prefs.search.as_ref().unwrap().read(cx).text(),
                "discord"
            );
            assert!(view.preferences_host.read(cx).current().is_none());
        });
        assert!(cx.debug_bounds("settings-search-results").is_some());
        assert!(cx.debug_bounds("preference-pane-general").is_none());
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("settings-search-results").is_none());
        assert!(cx.debug_bounds("preference-pane-general").is_some());
        let key = "use_hw_shader";
        let descriptor = Registry::builtin().get(key).unwrap();
        cx.update(|window, cx| {
            let search = settings.read(cx).prefs.search.as_ref().unwrap().clone();
            search.update(cx, |field, cx| field.set_text(key, cx));
            window.draw(cx).clear(cx);
        });
        assert!(cx.debug_bounds("toggle-use_hw_shader").is_none());
        let found = cx.debug_bounds("find-use_hw_shader").unwrap();
        cx.simulate_click(found.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = settings.read(cx);
            assert_eq!(view.group, descriptor.group);
            assert_eq!(view.target, Target::Global);
            assert_eq!(
                view.prefs.tabs.get(&descriptor.group),
                Some(&descriptor.subgroup)
            );
        });
        assert!(cx.debug_bounds("settings-search-results").is_none());
        let row = cx.debug_bounds("row-use_hw_shader").unwrap();
        let viewport = cx.debug_bounds("tab-view-box").unwrap();
        assert!(row.top() >= viewport.top() && row.top() < viewport.bottom());
    }

    /// D6 trap (R1): Escape inside a text field goes to the field and
    /// leaves the window open; Escape at the window root closes it via
    /// the `settings.close` command.
    #[test]
    fn escape_in_a_field_keeps_settings_open_escape_at_root_closes() {
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                None,
                true,
                RootInputs::new(None, RootStatus::default()),
                Target::Global,
                window,
                cx,
            )
        });
        // Mirror open(): closing() removes the Opened global it expects.
        cx.update(|window, cx| {
            let handle = window
                .window_handle()
                .downcast::<SettingsWindow>()
                .expect("settings window handle");
            cx.set_global(Opened(handle));
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        cx.update(|window, cx| {
            settings.update(cx, |view, cx| view.focus_search_for_test(window, cx));
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(
            cx.debug_bounds("settings-root").is_some(),
            "escape in a text field must not close Settings (R1)"
        );
        cx.update(|window, cx| {
            settings.update(cx, |view, cx| {
                let focus = view.focus.clone();
                window.focus(&focus, cx);
            });
        });
        let handle = cx.update(|window, _| window.window_handle());
        cx.simulate_keystrokes("escape");
        assert!(
            !app.windows().contains(&handle),
            "escape at the Settings root closes the window"
        );
    }

    /// E5: Settings Add File opens the shared Silvestris OpenPanel in its
    /// own window (not the OS prompt).
    #[test]
    #[cfg(debug_assertions)]
    fn settings_add_file_opens_the_shared_open_panel() {
        use crate::lotus_window::LotusWindow;
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::HostConfig;

        let storage =
            std::env::temp_dir().join(format!("lotus-settings-panel-{}", SessionUuid::generate()));
        let host = Arc::new(
            Supervisor::new(HostConfig::new(std::env::current_exe().unwrap(), &storage)).unwrap(),
        );
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let before = app.windows().len();
        {
            let (settings, cx) = app.add_window_view(|window, cx| {
                SettingsWindow::new(
                    crate::desktop_preferences::ensure(cx),
                    Some(host),
                    true,
                    RootInputs::new(None, RootStatus::default()),
                    Target::Global,
                    window,
                    cx,
                )
            });
            let draw = |cx: &mut gpui::VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };
            draw(cx);
            cx.update(|window, cx| {
                settings.update(cx, |view, cx| {
                    crate::settings_window::catalog::show_group(
                        view,
                        Group::SessionsStorage,
                        window,
                        cx,
                    )
                });
            });
            draw(cx);
            let add_file = cx
                .debug_bounds("assets-add-file")
                .expect("Add File button in the assets section");
            cx.simulate_click(add_file.center(), gpui::Modifiers::default());
            cx.run_until_parked();
        }
        let opened: Vec<_> = app
            .windows()
            .into_iter()
            .filter(|handle| {
                handle.downcast::<SettingsWindow>().is_none()
                    && handle.downcast::<LotusWindow>().is_none()
            })
            .collect();
        assert_eq!(opened.len(), 1, "exactly one new window: {opened:?}");
        assert_eq!(
            app.windows().len(),
            before + 2,
            "main + settings + panel windows"
        );
        let mut panel_cx = gpui::VisualTestContext::from_window(opened[0], &app);
        panel_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            panel_cx.debug_bounds("column-browser").is_some()
                || panel_cx.debug_bounds("panel-buttons").is_some(),
            "the shared OpenPanel is showing"
        );
        drop(std::fs::remove_dir_all(&storage));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn mounted_card_override_and_confirmed_reset_leave_global_settings_intact() {
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::HostConfig;

        let storage =
            std::env::temp_dir().join(format!("lotus-settings-ui-{}", SessionUuid::generate()));
        std::fs::create_dir_all(storage.join("cards/dev")).unwrap();
        let mut config = HostConfig::new(std::env::current_exe().unwrap(), &storage);
        config.allow_control = true;
        let host = Arc::new(Supervisor::new(config).unwrap());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let key = "use_hw_shader";
        let set_global = |value| {
            runtime
                .block_on(host.settings_service().set_setting(
                    &SettingsTarget::Global,
                    key,
                    Some(Value::Bool(value)),
                    Actor::Mcp,
                    host.session_registry(),
                ))
                .unwrap()
        };
        set_global(false);
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                Some(host.clone()),
                true,
                RootInputs::new(None, RootStatus::default()),
                Target::Card("dev".into()),
                window,
                cx,
            )
        });
        let descriptor = Registry::builtin().get(key).unwrap();
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let wait_for = |cx: &mut gpui::VisualTestContext, want: &str, value: bool| {
            for _ in 0..100 {
                draw(cx);
                let source = cx.update(|_, cx| {
                    let view = settings.read(cx);
                    view.report_state
                        .report
                        .as_ref()
                        .map(|_| view.value(descriptor, cx))
                });
                if source.as_ref().is_some_and(|(current, source)| {
                    current == &Value::Bool(value) && source == want
                }) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out waiting for {want} level");
        };
        wait_for(cx, "global", false);
        let click = |cx: &mut gpui::VisualTestContext, selector| {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            draw(cx);
        };
        cx.update(|window, cx| {
            settings.update(cx, |view, cx| {
                crate::settings_window::catalog::show_group(view, descriptor.group, window, cx);
                view.prefs
                    .tabs
                    .insert(descriptor.group, descriptor.subgroup);
                view.prefs.reveal = Some(descriptor);
            });
        });
        draw(cx);
        draw(cx);
        click(cx, "toggle-use_hw_shader");
        wait_for(cx, "global", false);
        click(cx, "override-use_hw_shader");
        wait_for(cx, "card", false);
        click(cx, "toggle-use_hw_shader");
        wait_for(cx, "card", true);
        click(cx, "reset-use_hw_shader");
        wait_for(cx, "global", false);
        click(cx, "override-use_hw_shader");
        wait_for(cx, "card", false);
        click(cx, "reset-card-overrides");
        click(cx, "cancel-reset-card");
        wait_for(cx, "card", false);
        click(cx, "reset-card-overrides");
        click(cx, "confirm-reset-card");
        wait_for(cx, "global", false);
        set_global(true);
        cx.update(|_, cx| settings.update(cx, |view, cx| view.refresh(cx)));
        wait_for(cx, "global", true);
        crate::cleanup::remove_dir_if_present(storage).expect("remove the test directory");
    }
    /// lotus#56: a card overrides a global debugger default through the mounted pop-up,
    /// including an explicit "Worker default" (null), and the saved card file holds it.
    #[gpui::test]
    fn card_debugger_default_overrides_global_through_the_pop_up() {
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::HostConfig;

        let storage =
            std::env::temp_dir().join(format!("lotus-settings-debug-{}", SessionUuid::generate()));
        std::fs::create_dir_all(storage.join("cards/dev")).unwrap();
        let mut config = HostConfig::new(std::env::current_exe().unwrap(), &storage);
        config.allow_control = true;
        let host = Arc::new(Supervisor::new(config).unwrap());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let key = "lotus.debug.gpu.capture";
        runtime
            .block_on(host.settings_service().set_setting(
                &SettingsTarget::Global,
                key,
                Some(Value::from("events")),
                Actor::Mcp,
                host.session_registry(),
            ))
            .unwrap();
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                Some(host.clone()),
                true,
                RootInputs::new(None, RootStatus::default()),
                Target::Card("dev".into()),
                window,
                cx,
            )
        });
        let descriptor = Registry::builtin().get(key).unwrap();
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let wait_for = |cx: &mut gpui::VisualTestContext, want: &str, value: Value| {
            for _ in 0..100 {
                draw(cx);
                let current = cx.update(|_, cx| {
                    let view = settings.read(cx);
                    view.report_state
                        .report
                        .as_ref()
                        .map(|_| view.value(descriptor, cx))
                });
                if current
                    .as_ref()
                    .is_some_and(|(current, source)| current == &value && source == want)
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out waiting for {value} from {want}");
        };
        wait_for(cx, "global", Value::from("events"));
        // `debug_bounds` takes a static selector; the test leaks a few short strings.
        let click = |cx: &mut gpui::VisualTestContext, selector: &str| {
            let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing selector {selector}"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            draw(cx);
        };
        cx.update(|window, cx| {
            settings.update(cx, |view, cx| {
                crate::settings_window::catalog::show_group(view, descriptor.group, window, cx);
                view.prefs
                    .tabs
                    .insert(descriptor.group, descriptor.subgroup);
                view.prefs.reveal = Some(descriptor);
            });
        });
        draw(cx);
        draw(cx);
        let choice = format!("choice-{key}");
        click(cx, &format!("override-{key}"));
        wait_for(cx, "card", Value::from("events"));
        // Items: Worker default, counters, events, draws, full.
        click(cx, &choice);
        click(cx, "popup-item-1");
        wait_for(cx, "card", Value::from("counters"));
        click(cx, &choice);
        click(cx, "popup-item-0");
        wait_for(cx, "card", Value::Null);
        let saved: Value = serde_json::from_slice(
            &std::fs::read(storage.join("cards/dev/lotus-settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["values"][key], Value::Null, "{saved}");
        assert!(saved["values"].get(key).is_some(), "{saved}");
        click(cx, &format!("reset-{key}"));
        wait_for(cx, "global", Value::from("events"));
        crate::cleanup::remove_dir_if_present(storage).expect("remove the test directory");
    }

    /// One storage root parsed as both frontends (G3 fixture): a mounted
    /// Settings window and a headless server over the same host.
    struct SettingsParity {
        storage: std::path::PathBuf,
        headless: lotus_mcp::LotusServer,
        runtime: tokio::runtime::Runtime,
        settings: Entity<SettingsWindow>,
    }

    impl SettingsParity {
        fn read_settings(&self, target: lotus_mcp::tool_arguments::SettingsTargetArg) -> Value {
            use lotus_mcp::tool_arguments::SettingsArgs;
            use rmcp::handler::server::wrapper::Parameters;
            parity_tool(
                &self.runtime.block_on(
                    self.headless
                        .lotus_settings(Parameters(SettingsArgs { target })),
                ),
            )
        }

        fn change_settings(
            &self,
            target: lotus_mcp::tool_arguments::SettingsTargetArg,
            operation: lotus_mcp::tool_arguments::SettingsOperation,
            key: &str,
            value: Option<Value>,
        ) -> Value {
            use lotus_mcp::tool_arguments::SettingsChangeArgs;
            use rmcp::handler::server::wrapper::Parameters;
            parity_tool(
                &self
                    .runtime
                    .block_on(self.headless.lotus_settings_change(Parameters(
                        SettingsChangeArgs {
                            target,
                            operation,
                            key: Some(key.into()),
                            value,
                        },
                    ))),
            )
        }

        fn schema(&self, scope: lotus_mcp::tool_arguments::SettingsScope) -> Value {
            use lotus_mcp::tool_arguments::SettingsSchemaArgs;
            use rmcp::handler::server::wrapper::Parameters;
            parity_tool(
                &self.runtime.block_on(
                    self.headless
                        .lotus_settings_schema(Parameters(SettingsSchemaArgs {
                            scope: Some(scope),
                        })),
                ),
            )
        }

        fn presets(&self, args: lotus_mcp::tool_arguments::InputPresetArgs) -> Value {
            use rmcp::handler::server::wrapper::Parameters;
            parity_tool(
                &self
                    .runtime
                    .block_on(self.headless.lotus_input_presets(Parameters(args))),
            )
        }

        fn status(&self) -> Value {
            serde_json::from_str(&self.runtime.block_on(self.headless.lotus_status())).unwrap()
        }
    }

    fn parity_tool(result: &rmcp::model::CallToolResult) -> Value {
        let text = serde_json::to_value(&result.content[0]).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(result.is_error, Some(true), "{text}");
        serde_json::from_str(&text).unwrap()
    }

    fn draw_parity(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// The window's report once its settings equal `want`'s, or the last one seen.
    fn shown_settings(
        settings: &Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
        want: &Value,
    ) -> Value {
        let mut last = Value::Null;
        for _ in 0..100 {
            draw_parity(cx);
            last = cx.update(|_, cx| {
                settings
                    .read(cx)
                    .report_state
                    .report
                    .clone()
                    .unwrap_or_default()
            });
            if last["settings"] == want["settings"] {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        last
    }

    fn open_settings_parity() -> (SettingsParity, &'static mut gpui::VisualTestContext) {
        use lotus_mcp::LotusServer;
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::HostConfig;

        let storage =
            std::env::temp_dir().join(format!("lotus-settings-parity-{}", SessionUuid::generate()));
        std::fs::create_dir_all(storage.join("cards/dev")).unwrap();
        let mut config = HostConfig::new(std::env::current_exe().unwrap(), &storage);
        config.allow_control = true;
        config.max_sessions = 3;
        config.policy.gpu_capture_sessions = Some(0);
        config.policy.snapshot_slots = Some(3);
        let path = storage.join("host.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
        let parse = || {
            serde_json::from_str::<HostConfig>(&std::fs::read_to_string(&path).unwrap()).unwrap()
        };
        let host = Arc::new(Supervisor::new(parse()).unwrap());
        // One storage root has one owning host; the headless server is a second frontend
        // over that host, exactly as a shared desktop serves its bridges.
        let headless = LotusServer::shared(
            host.clone(),
            lotus_mcp::server::Frontend::Headless,
            Default::default(),
        );
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let app: &'static mut TestAppContext = Box::leak(Box::new(app));
        let (settings, cx) = app.add_window_view(|window, cx| {
            SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                Some(host.clone()),
                true,
                RootInputs::new(None, RootStatus::default()),
                Target::Global,
                window,
                cx,
            )
        });
        (
            SettingsParity {
                storage,
                headless,
                runtime: tokio::runtime::Runtime::new().unwrap(),
                settings,
            },
            cx,
        )
    }

    fn close_settings_parity(fx: SettingsParity) {
        let SettingsParity {
            storage, headless, ..
        } = fx;
        drop(headless);
        crate::cleanup::remove_dir_if_present(storage).expect("remove the test directory");
    }

    fn limit_note(limit: &Value) -> String {
        match limit.as_u64() {
            Some(limit) => format!("In effect: {limit}."),
            None => "In effect: unlimited.".to_string(),
        }
    }

    /// (value the server enforces) or (the note the row must show for an unset budget).
    fn enforced_value(key: &str, status: &Value) -> Option<Result<Value, String>> {
        let policy = &status["policy"];
        Some(match key {
            "lotus.host.max_sessions" => Ok(status["max_sessions"].clone()),
            "lotus.host.allow_control" => Ok(status["control"].clone()),
            "lotus.host.policy.workload" => Ok(policy["workload"].clone()),
            "lotus.host.policy.focus_priority" => Ok(policy["focus_priority"].clone()),
            "lotus.host.policy.snapshot_queue_limit" => {
                Ok(policy["snapshots"]["queue_limit"].clone())
            }
            "lotus.host.policy.memory_reserve_mib" => Ok(policy["memory"]["reserve_mib"].clone()),
            "lotus.host.artifacts.max_count" => Ok(status["artifacts"]["max_count"].clone()),
            "lotus.host.artifacts.max_bytes" => Ok(status["artifacts"]["max_bytes"].clone()),
            "lotus.host.artifacts.lease_seconds" => {
                Ok(status["artifacts"]["lease_seconds"].clone())
            }
            "lotus.host.policy.rewind_sessions" => Err(limit_note(&policy["rewind"]["limit"])),
            "lotus.host.policy.rewind_memory_mib" => {
                Err(limit_note(&policy["rewind"]["memory_limit_mib"]))
            }
            "lotus.host.policy.gpu_capture_sessions" => {
                Err(limit_note(&policy["gpu_capture"]["limit"]))
            }
            "lotus.host.policy.snapshot_slots" => Err(limit_note(&policy["snapshots"]["limit"])),
            _ => return None,
        })
    }

    /// lotus#58 (headless parity): every row the window offers at a scope,
    /// in order, is exactly the row the server publishes for that scope.
    #[gpui::test]
    fn window_rows_match_published_schema_at_both_scopes() {
        use lotus_mcp::tool_arguments::SettingsScope;
        let (fx, cx) = open_settings_parity();
        for (target, scope) in [
            (Target::Global, SettingsScope::Global),
            (Target::Card("dev".into()), SettingsScope::Primary),
        ] {
            let schema = fx.schema(scope);
            cx.update(|_, cx| {
                fx.settings
                    .update(cx, |view, cx| view.set_target(target.clone(), cx));
            });
            draw_parity(cx);
            for group in schema["groups"].as_array().unwrap() {
                let published: Vec<&str> = group["settings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s["key"].as_str().unwrap())
                    .filter(|key| {
                        Registry::builtin()
                            .get(key)
                            .unwrap()
                            .presentation()
                            .has_row()
                    })
                    .collect();
                let group = Group::ALL
                    .into_iter()
                    .find(|g| serde_json::to_value(g).unwrap() == group["group"])
                    .unwrap();
                let rows: Vec<String> = cx.update(|_, cx| {
                    fx.settings
                        .read(cx)
                        .rows(group)
                        .iter()
                        .map(|d| d.key.clone())
                        .collect()
                });
                assert_eq!(rows, published, "{target:?} {group:?}");
            }
        }
        close_settings_parity(fx);
    }

    /// Host rows show the same parsed configuration the server enforces:
    /// enforced values where a budget bites, the limit note where it does not.
    #[gpui::test]
    fn host_rows_match_parsed_config_and_enforced_policy() {
        let (fx, cx) = open_settings_parity();
        cx.update(|_, cx| {
            fx.settings
                .update(cx, |view, cx| view.set_target(Target::Global, cx))
        });
        let status = fx.status();
        let headless_config = serde_json::to_value(fx.headless.host().unwrap().config()).unwrap();
        let mut compared = 0;
        for descriptor in Registry::builtin()
            .descriptors()
            .iter()
            .filter(|d| d.owner == Owner::Host)
        {
            let (value, note) = cx.update(|_, cx| {
                let view = fx.settings.read(cx);
                (
                    view.value(descriptor, cx).0,
                    view.pending_note(&descriptor.key),
                )
            });
            let mut parsed = &headless_config;
            for part in descriptor
                .key
                .strip_prefix("lotus.host.")
                .unwrap()
                .split('.')
            {
                parsed = &parsed[part];
            }
            assert_eq!(&value, parsed, "{}", descriptor.key);
            match enforced_value(&descriptor.key, &status) {
                Some(Ok(effective)) => assert_eq!(value, effective, "{}", descriptor.key),
                Some(Err(effective)) => {
                    assert_eq!(
                        note.as_deref(),
                        Some(effective.as_str()),
                        "{}",
                        descriptor.key
                    )
                }
                None => continue,
            }
            compared += 1;
        }
        assert_eq!(compared, 13, "thirteen host rows compared");
        close_settings_parity(fx);
    }

    /// Saved settings: a desktop edit is what the headless server reads,
    /// and the window reports the server's saved value back.
    #[gpui::test]
    fn desktop_toggle_is_read_by_headless_and_shown_back() {
        use lotus_mcp::tool_arguments::SettingsTargetArg;
        let (fx, cx) = open_settings_parity();
        let global = fx.read_settings(SettingsTargetArg::Global);
        assert_eq!(
            shown_settings(&fx.settings, cx, &global)["settings"],
            global["settings"],
            "window initially shows the server settings"
        );
        let key = "use_hw_shader";
        let descriptor = Registry::builtin().get(key).unwrap();
        let before = global["settings"][key]["value"].as_bool().unwrap();
        cx.update(|window, cx| {
            fx.settings.update(cx, |view, cx| {
                crate::settings_window::catalog::show_group(view, descriptor.group, window, cx);
                view.prefs
                    .tabs
                    .insert(descriptor.group, descriptor.subgroup);
                view.prefs.reveal = Some(descriptor);
            });
        });
        draw_parity(cx);
        draw_parity(cx);
        let bounds = cx.debug_bounds("toggle-use_hw_shader").unwrap();
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        let mut global = fx.read_settings(SettingsTargetArg::Global);
        for _ in 0..100 {
            if global["settings"][key]["value"] == Value::Bool(!before) {
                break;
            }
            draw_parity(cx);
            std::thread::sleep(std::time::Duration::from_millis(10));
            global = fx.read_settings(SettingsTargetArg::Global);
        }
        assert_eq!(
            global["settings"][key]["source"], "global",
            "toggle saved at global scope: {global}"
        );
        assert_eq!(
            global["settings"][key]["value"], !before,
            "headless reads the flipped value: {global}"
        );
        assert_eq!(
            shown_settings(&fx.settings, cx, &global)["settings"],
            global["settings"],
            "window catches up to the saved value"
        );
        close_settings_parity(fx);
    }

    /// Headless changes land on the card scope the window reads, inherit
    /// globals, and a reset returns the key to its default in both views.
    #[gpui::test]
    fn headless_changes_read_on_card_scope_and_reset_restores_default() {
        use lotus_mcp::tool_arguments::{SettingsOperation, SettingsTargetArg};
        let (fx, cx) = open_settings_parity();
        let card = || SettingsTargetArg::Card { card: "dev".into() };
        let interval = "lotus.debug.rewind.interval_frames";
        let capture = "lotus.debug.gpu.capture";
        let key = "use_hw_shader";
        fx.change_settings(
            SettingsTargetArg::Global,
            SettingsOperation::Set,
            capture,
            Some("events".into()),
        );
        let changed = fx.change_settings(card(), SettingsOperation::Set, interval, Some(7.into()));
        assert_eq!(
            changed["settings"][interval]["source"], "card",
            "card set reports card source: {changed}"
        );
        cx.update(|_, cx| {
            fx.settings.update(cx, |view, cx| {
                view.set_target(Target::Card("dev".into()), cx)
            });
        });
        // In the original journey the desktop toggle had already saved this
        // key at global scope; reproduce that saved-global state headlessly
        // so the card read below has a global source to inherit.
        let global_before = fx.read_settings(SettingsTargetArg::Global);
        let flipped = !global_before["settings"][key]["value"].as_bool().unwrap();
        fx.change_settings(
            SettingsTargetArg::Global,
            SettingsOperation::Set,
            key,
            Some(Value::Bool(flipped)),
        );
        let on_card = fx.read_settings(card());
        assert_eq!(
            on_card["settings"][capture]["source"], "global",
            "capture inherits global: {on_card}"
        );
        assert_eq!(
            shown_settings(&fx.settings, cx, &on_card)["settings"],
            on_card["settings"],
            "window shows the card settings"
        );
        for (key, source) in [(interval, "card"), (capture, "global"), (key, "global")] {
            let descriptor = Registry::builtin().get(key).unwrap();
            let (value, from) = cx.update(|_, cx| fx.settings.read(cx).value(descriptor, cx));
            assert_eq!(value, on_card["settings"][key]["value"], "{key}");
            assert_eq!(from, source, "{key}");
        }
        fx.change_settings(card(), SettingsOperation::Reset, interval, None);
        let reset = fx.read_settings(card());
        assert_eq!(
            reset["settings"][interval]["source"], "default",
            "reset returns to default: {reset}"
        );
        cx.update(|_, cx| fx.settings.update(cx, |view, cx| view.refresh(cx)));
        assert_eq!(
            shown_settings(&fx.settings, cx, &reset)["settings"],
            reset["settings"],
            "window shows the reset"
        );
        close_settings_parity(fx);
    }

    /// lotus#154 (settings tools): a preset duplicated headless is offered
    /// by the window's preset control.
    #[gpui::test]
    fn headless_preset_duplication_is_offered_by_window() {
        use lotus_mcp::tool_arguments::{InputPresetArgs, InputPresetOperation};
        let (fx, cx) = open_settings_parity();
        let presets = |operation, name: Option<&str>, to: Option<&str>| InputPresetArgs {
            operation,
            name: name.map(str::to_string),
            to: to.map(str::to_string),
            json: None,
        };
        fx.presets(presets(
            InputPresetOperation::Duplicate,
            Some("xbox-labels"),
            Some("pad-b"),
        ));
        let listed = fx.presets(presets(InputPresetOperation::List, None, None));
        assert_eq!(
            listed["saved"],
            serde_json::json!(["pad-b"]),
            "headless lists the duplicated preset"
        );
        cx.update(|_, cx| fx.settings.update(cx, |view, cx| view.refresh(cx)));
        draw_parity(cx);
        let offered = cx.update(|_, cx| fx.settings.read(cx).report_state.presets.clone());
        assert_eq!(
            serde_json::to_value(&offered).unwrap(),
            listed["saved"],
            "window offers the headless preset"
        );
        close_settings_parity(fx);
    }
}
