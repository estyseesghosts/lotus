use gpui::{
    div, ClickEvent, Context, InteractiveElement, IntoElement, Keystroke, ParentElement,
    SharedString, Styled, Subscription, Window,
};
use lotus_input::layout::{reserved_key, Action, Binding, Direction, Layer, Resolved};
use lotus_input::router::GuestState;
use lotus_input::{Axis, Button as PadButton};
use lotus_settings::{Descriptor, Kind, Registry};
use serde_json::Value;
use silvestris::controls::{Button, ControlSize, PopUpButton};
use silvestris::ActiveTheme;

use super::{SettingsWindow, Target};

#[derive(Default)]
pub(super) struct Editor {
    pub(super) layout: Option<Resolved>,
    pub(super) pending: Vec<Target>,
    capture: Option<&'static Descriptor>,
    consumed: std::collections::BTreeSet<String>,
    hint: Option<String>,
    session: Option<String>,
    live: Option<GuestState>,
    _interceptor: Option<Subscription>,
}

impl Editor {
    pub(super) fn clear_scope(&mut self) {
        self.layout = None;
        self.session = None;
        self.live = None;
    }
}

/// Attach the capture-release key-up listener to a root element. The
/// guest-binding editor consumes keys on key-down (`capture_key`); this
/// clears the consumed mark on key-up so a held key can be captured again.
pub(super) fn release_captured_on_key_up<E>(element: E, cx: &mut Context<'_, SettingsWindow>) -> E
where
    E: InteractiveElement,
{
    element.on_key_up(cx.listener(|view, event: &gpui::KeyUpEvent, _, cx| {
        view.release_captured_key(&event.keystroke.key, cx);
    }))
}

impl SettingsWindow {
    pub(super) fn init_binding_editor(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let handle = window.window_handle();
        let this = cx.entity().downgrade();
        self.binding_editor._interceptor =
            Some(cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() == handle {
                    this.update(cx, |view, cx| view.capture_key(&event.keystroke, cx))
                        .ok();
                }
            }));

        if self.controllers.routing.is_some() {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(33))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        if view.binding_preview_visible(cx) {
                            view.refresh_binding_preview(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            })
            .detach();
        }
    }

    pub(super) fn cancel_binding_capture(&mut self, cx: &mut Context<'_, Self>) {
        if self.binding_editor.capture.take().is_some() {
            self.binding_editor.hint = None;
            cx.notify();
        }
    }

    fn capture_key(&mut self, keystroke: &Keystroke, cx: &mut Context<'_, Self>) {
        // GPUI intercepts before Settings' Escape handler and app actions.
        if self.binding_editor.consumed.contains(&keystroke.key) {
            cx.stop_propagation();
            return;
        }
        let Some(descriptor) = self.binding_editor.capture else {
            return;
        };
        cx.stop_propagation();
        self.binding_editor.consumed.insert(keystroke.key.clone());
        if keystroke.key == "escape" {
            self.cancel_binding_capture(cx);
            return;
        }
        let reason = if keystroke.modifiers.modified() {
            Some("Choose a key without modifiers.".into())
        } else {
            reserved_key(&keystroke.key).map(|reason| {
                format!(
                    "{} is reserved for {reason}. Choose another key.",
                    keystroke.key
                )
            })
        };
        if let Some(reason) = reason {
            self.binding_editor.hint = Some(reason);
            cx.notify();
            return;
        }
        self.cancel_binding_capture(cx);
        self.add_binding(
            descriptor,
            Binding::Keyboard {
                key: keystroke.key.clone(),
            },
            cx,
        );
    }

    pub(super) fn release_captured_key(&mut self, key: &str, cx: &mut Context<'_, Self>) {
        if self.binding_editor.consumed.remove(key) {
            cx.stop_propagation();
        }
    }

    pub(super) fn bindings(&self, descriptor: &Descriptor) -> &[Binding] {
        action(descriptor)
            .and_then(|action| self.binding_editor.layout.as_ref()?.bindings.get(&action))
            .map_or(&[], |entry| entry.bindings.as_slice())
    }

    pub(super) fn binding_source(&self, descriptor: &Descriptor) -> String {
        let source = action(descriptor)
            .and_then(|action| self.binding_editor.layout.as_ref()?.bindings.get(&action))
            .map(|entry| entry.layer);
        match source {
            Some(Layer::Preset) => "From selected preset",
            Some(Layer::Global) if self.target == Target::Global => "Global override",
            Some(Layer::Global) => "Inherited from Global",
            Some(Layer::Card) if matches!(self.target, Target::Card(_)) => "Card override",
            Some(Layer::Card) => "Inherited from card",
            Some(Layer::Session) => "Temporary override",
            None => "",
        }
        .into()
    }

    fn add_binding(
        &mut self,
        descriptor: &Descriptor,
        binding: Binding,
        cx: &mut Context<'_, Self>,
    ) {
        let mut bindings = self.bindings(descriptor).to_vec();
        if !bindings.contains(&binding) {
            bindings.push(binding);
            self.write(descriptor, Some(serde_json::json!(bindings)), cx);
        }
    }

    pub(super) fn binding_row(
        &self,
        descriptor: &'static Descriptor,
        enabled: bool,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Div {
        let key = &descriptor.key;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(crate::ui_scale::ui_px(6.0, cx));
        let bindings = self.bindings(descriptor);
        if self.binding_editor.layout.is_none() {
            row = row.child("Bindings unavailable");
        } else if bindings.is_empty() {
            row = row.child("Unbound");
        }
        for (index, binding) in bindings.iter().enumerate() {
            let label = binding_label(binding);
            row = row.child(if enabled {
                let binding = binding.clone();
                Button::new(format!("remove-{key}-{index}"), format!("{label} ×"))
                    .size(ControlSize::Mini)
                    .tooltip(format!("Remove {label} from {}", descriptor.label))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        let mut bindings = view.bindings(descriptor).to_vec();
                        if let Some(index) = bindings.iter().position(|entry| *entry == binding) {
                            bindings.remove(index);
                            view.write(descriptor, Some(serde_json::json!(bindings)), cx);
                        }
                    }))
                    .into_any_element()
            } else {
                div().child(label).into_any_element()
            });
        }

        let capturing = self
            .binding_editor
            .capture
            .is_some_and(|active| active.key == *key);
        let can_add =
            enabled && matches!(descriptor.kind, Kind::Bindings { max } if bindings.len() < max);
        if can_add {
            row = row.child(
                Button::new(
                    format!("capture-{key}"),
                    if capturing { "Cancel" } else { "Add Key…" },
                )
                .size(ControlSize::Mini)
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    if capturing {
                        view.cancel_binding_capture(cx);
                    } else {
                        view.start_binding_capture(descriptor, cx);
                    }
                })),
            );
        }
        if capturing {
            row = row.child(self.binding_editor.hint.clone().unwrap_or_default());
        } else if can_add {
            let buttons = PadButton::ALL
                .into_iter()
                .map(|button| Binding::Button { button });
            let axes = Axis::ALL.into_iter().flat_map(|axis| {
                [Direction::Negative, Direction::Positive]
                    .map(|direction| Binding::Axis { axis, direction })
            });
            row = row
                .child(self.binding_menu(descriptor, "button", "Add Pad Button…", buttons, cx))
                .child(self.binding_menu(descriptor, "axis", "Add Pad Axis…", axes, cx));
        }
        row
    }

    fn binding_menu(
        &self,
        descriptor: &'static Descriptor,
        id: &str,
        label: &str,
        options: impl Iterator<Item = Binding>,
        cx: &mut Context<'_, Self>,
    ) -> PopUpButton {
        let existing = self.bindings(descriptor);
        let options: Vec<_> = options
            .filter(|binding| !existing.contains(binding))
            .collect();
        let items = std::iter::once(SharedString::from(label.to_string()))
            .chain(
                options
                    .iter()
                    .map(|binding| SharedString::from(binding_label(binding))),
            )
            .collect();
        PopUpButton::new(
            format!("add-pad-{id}-{}", descriptor.key),
            descriptor.label.clone(),
            items,
        )
        .selected(Some(0))
        .on_choose(cx.listener(move |view, index: &usize, _, cx| {
            if let Some(binding) = index.checked_sub(1).and_then(|i| options.get(i)) {
                view.add_binding(descriptor, binding.clone(), cx);
            }
        }))
    }

    pub(super) fn binding_window_deactivated(&mut self, cx: &mut Context<'_, Self>) {
        self.cancel_binding_capture(cx);
        self.binding_editor.consumed.clear();
    }

    fn start_binding_capture(
        &mut self,
        descriptor: &'static Descriptor,
        cx: &mut Context<'_, Self>,
    ) {
        self.binding_editor.capture = Some(descriptor);
        self.binding_editor.hint = Some("Press a key. Escape cancels.".into());
        cx.notify();
    }

    fn preview_session(&self) -> Option<&str> {
        let sessions = &self.controllers.sessions;
        if let Target::Secondary(id) = &self.target {
            return sessions
                .iter()
                .find(|(session, _)| session == id)
                .map(|(id, _)| id.as_str());
        }
        self.binding_editor
            .session
            .as_deref()
            .filter(|id| sessions.iter().any(|(session, _)| session == id))
    }

    fn refresh_binding_preview(&mut self, cx: &mut Context<'_, Self>) {
        let live = self
            .preview_session()
            .zip(self.controllers.routing.as_ref())
            .map(|(session, routing)| routing.guest_state(session));
        if live != self.binding_editor.live {
            self.binding_editor.live = live;
            cx.notify();
        }
    }

    pub(super) fn render_binding_preview(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let sessions = self.controllers.sessions.clone();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(crate::ui_scale::ui_px(6.0, cx))
            .child(
                div()
                    .font_weight(crate::theme::palette(cx).heading_weight)
                    .child("3DS Layout"),
            );
        if matches!(self.target, Target::Secondary(_)) {
            if self.preview_session().is_none() {
                panel = panel.child("This secondary session has stopped.");
            }
        } else if !sessions.is_empty() {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(crate::ui_scale::ui_px(8.0, cx))
                    .child("Live input")
                    .child(
                        PopUpButton::new(
                            "binding-preview-session",
                            "Choose a session",
                            std::iter::once(SharedString::from("Choose a session"))
                                .chain(
                                    sessions
                                        .iter()
                                        .map(|(_, label)| SharedString::from(label.clone())),
                                )
                                .collect(),
                        )
                        .selected(
                            sessions
                                .iter()
                                .position(|(id, _)| Some(id.as_str()) == self.preview_session())
                                .map_or(Some(0), |index| Some(index + 1)),
                        )
                        .on_choose(cx.listener(
                            move |view, index: &usize, _, cx| {
                                view.binding_editor.session = index
                                    .checked_sub(1)
                                    .and_then(|i| sessions.get(i))
                                    .map(|(id, _)| id.clone());
                                view.refresh_binding_preview(cx);
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        let live = self.binding_editor.live;
        panel = panel.child(layout_controls(self, live, cx));
        if let Some(state) = live {
            let [x, y] = state.circle_pad;
            let [cx, cy] = state.c_stick;
            panel = panel.child(format!(
                "Circle Pad {x:+.2}, {y:+.2}    C-stick {cx:+.2}, {cy:+.2}"
            ));
        }
        panel
    }
}

fn layout_controls(
    view: &SettingsWindow,
    live: Option<GuestState>,
    cx: &mut Context<'_, SettingsWindow>,
) -> impl IntoElement {
    let separator = silvestris::convert::hsla(cx.theme().colors.separator);
    let mut controls = div()
        .p(crate::ui_scale::ui_px(8.0, cx))
        .rounded_md()
        .border_1()
        .border_color(separator)
        .flex()
        .flex_col()
        .gap(crate::ui_scale::ui_px(6.0, cx));
    use Action::{
        CStickDown, CStickLeft, CStickRight, CStickUp, CirclePadDown, CirclePadLeft,
        CirclePadRight, CirclePadUp, Down, Home, Left, Right, Select, Start, Up, Zl, Zr, A, B, L,
        R, X, Y,
    };
    let circle = layout_column("Circle Pad", cx)
        .child(action_line(view, &[(CirclePadUp, "↑")], live, cx))
        .child(action_line(
            view,
            &[(CirclePadLeft, "←"), (CirclePadRight, "→")],
            live,
            cx,
        ))
        .child(action_line(view, &[(CirclePadDown, "↓")], live, cx));
    let dpad = layout_column("D-pad", cx)
        .child(action_line(view, &[(Up, "↑")], live, cx))
        .child(action_line(view, &[(Left, "←"), (Right, "→")], live, cx))
        .child(action_line(view, &[(Down, "↓")], live, cx));
    let cstick = layout_column("C-stick", cx)
        .child(action_line(view, &[(CStickUp, "↑")], live, cx))
        .child(action_line(
            view,
            &[(CStickLeft, "←"), (CStickRight, "→")],
            live,
            cx,
        ))
        .child(action_line(view, &[(CStickDown, "↓")], live, cx));
    let face = layout_column("Face Buttons", cx)
        .child(action_line(view, &[(X, "X")], live, cx))
        .child(action_line(view, &[(Y, "Y"), (A, "A")], live, cx))
        .child(action_line(view, &[(B, "B")], live, cx));
    controls = controls
        .child(
            div()
                .flex()
                .justify_between()
                .child(action_line(view, &[(Zl, "ZL"), (L, "L")], live, cx))
                .child(action_line(view, &[(R, "R"), (Zr, "ZR")], live, cx)),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(circle)
                .child(touch_screen(cx))
                .child(cstick),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(dpad)
                .child(action_line(
                    view,
                    &[(Select, "Select"), (Home, "Home"), (Start, "Start")],
                    live,
                    cx,
                ))
                .child(face),
        );
    controls
}

/// A labelled column of the 3DS layout.
fn layout_column(label: &'static str, cx: &mut Context<'_, SettingsWindow>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(crate::ui_scale::ui_px(4.0, cx))
        .child(label)
}

/// The non-interactive touch screen between the sticks.
fn touch_screen(cx: &mut Context<'_, SettingsWindow>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .w(crate::ui_scale::ui_px(180.0, cx))
        .h(crate::ui_scale::ui_px(82.0, cx))
        .rounded_md()
        .border_1()
        .border_color(silvestris::convert::hsla(cx.theme().colors.separator))
        .child("Touch Screen")
}

/// One row of buttons for a set of 3DS actions.
fn action_line(
    view: &SettingsWindow,
    actions: &[(Action, &str)],
    live: Option<GuestState>,
    cx: &mut Context<'_, SettingsWindow>,
) -> impl IntoElement {
    div()
        .flex()
        .gap(crate::ui_scale::ui_px(5.0, cx))
        .items_center()
        .justify_center()
        .children(actions.iter().map(|&(action, label)| {
            let key = format!("lotus.input.bind.{}", action.id());
            let setting = Registry::builtin()
                .get(&key)
                .expect("registered 3DS action");
            let bindings = view.bindings(setting);
            let mapped = bindings
                .iter()
                .map(binding_label)
                .collect::<Vec<_>>()
                .join(", ");
            let pressed = live.is_some_and(|state| action_pressed(action, state));
            Button::new(format!("layout-{}", action.id()), label.to_owned())
                .size(ControlSize::Mini)
                .style(silvestris::controls::ButtonStyle::Textured)
                .selected(pressed)
                .min_width(30.0)
                .tooltip(if mapped.is_empty() {
                    format!("{}: Unbound", setting.label)
                } else {
                    format!("{}: {mapped}", setting.label)
                })
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.reveal_binding(setting, cx);
                }))
        }))
}

fn action(descriptor: &Descriptor) -> Option<Action> {
    let id = descriptor.key.strip_prefix("lotus.input.bind.")?;
    serde_json::from_value(Value::String(id.to_owned())).ok()
}

fn binding_label(binding: &Binding) -> String {
    use Binding::{Axis, Button, Keyboard};
    match binding {
        Keyboard { key } => key.to_uppercase(),
        Button { button } => format!("{button:?}"),
        Axis { axis, direction } => format!(
            "{axis:?} {}",
            match direction {
                Direction::Positive => "+",
                Direction::Negative => "−",
            }
        ),
    }
}

fn action_pressed(action: Action, state: GuestState) -> bool {
    use Action::{
        CStickDown, CStickLeft, CStickRight, CStickUp, CirclePadDown, CirclePadLeft,
        CirclePadRight, CirclePadUp,
    };
    match action {
        CirclePadUp => state.circle_pad[1] > 0.0,
        CirclePadDown => state.circle_pad[1] < 0.0,
        CirclePadLeft => state.circle_pad[0] < 0.0,
        CirclePadRight => state.circle_pad[0] > 0.0,
        CStickUp => state.c_stick[1] > 0.0,
        CStickDown => state.c_stick[1] < 0.0,
        CStickLeft => state.c_stick[0] < 0.0,
        CStickRight => state.c_stick[0] > 0.0,
        _ => action.bit().is_some_and(|bit| state.buttons & bit != 0),
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::lotus_window::test_preview;
    use gpui::{px, KeyBinding, Modifiers, TestAppContext, VisualTestContext};
    use lotus_input::router::AssignMode;
    use lotus_input::{DeviceId, DeviceInfo, Event, EventKind, InputSnapshot};
    use lotus_protocol::envelope::SessionUuid;
    use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
    use lotus_session::telemetry::Actor;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    gpui::actions!(settings_binding_test, [TestShortcut]);

    /// Live bindings fixture (G3): a mock host with one secondary session
    /// and a connected pad assigned to it, plus the mounted Settings
    /// window on the bindings page at global scope.
    struct BindingsFixture {
        storage: std::path::PathBuf,
        host: Arc<Supervisor>,
        runtime: tokio::runtime::Runtime,
        input: Arc<crate::input_routing::InputRouting>,
        secondary: String,
        shortcut_count: Rc<Cell<i32>>,
        settings: gpui::Entity<SettingsWindow>,
    }

    fn draw_bindings(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click_bindings(
        settings: &gpui::Entity<SettingsWindow>,
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| {
            let current = cx.update(|_, cx| {
                settings
                    .read(cx)
                    .preferences_host
                    .read(cx)
                    .current()
                    .cloned()
            });
            panic!("missing {selector}; selected pane {current:?}")
        });
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw_bindings(cx);
    }

    fn wait_for_binding_source(fx: &BindingsFixture, cx: &mut VisualTestContext, source: &str) {
        let descriptor = Registry::builtin()
            .get("lotus.input.bind.a")
            .expect("bind.a descriptor");
        for _ in 0..100 {
            draw_bindings(cx);
            if cx.update(|_, cx| {
                let view = fx.settings.read(cx);
                !view.binding_editor.pending.contains(&view.target)
                    && view.binding_source(descriptor) == source
            }) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("bindings did not refresh to {source}");
    }

    fn open_bindings_fixture() -> (BindingsFixture, &'static mut VisualTestContext) {
        let worker = crate::mock_native_worker();
        let storage =
            std::env::temp_dir().join(format!("lotus-bind-ui-{}", SessionUuid::generate()));
        std::fs::create_dir_all(storage.join("cards/dev")).expect("cards dir");
        let asset = storage.join("fixture.3dsx");
        std::fs::write(&asset, b"3DSX").expect("fixture asset");
        let mut config = HostConfig::new(worker, &storage);
        config.allow_control = true;
        config.assets.insert("fixture".into(), asset);
        let host = Arc::new(Supervisor::new(config).expect("host"));
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let secondary = runtime
            .block_on(host.create(
                SessionKind::Secondary {
                    parent: Some("dev".into()),
                },
                Some("fixture"),
                Actor::Host,
            ))
            .expect("secondary session")
            .id;
        let input = crate::input_routing::InputRouting::new(host.clone());
        let device = DeviceId(1);
        input.event(&Event {
            device,
            kind: EventKind::Connected {
                info: DeviceInfo {
                    name: "Test Pad".into(),
                    model_uuid: "mock".into(),
                    vendor_id: None,
                    product_id: None,
                    mapped: true,
                },
                state: InputSnapshot::default(),
            },
            time: SystemTime::now(),
        });
        input
            .assign(device, Some(&secondary), AssignMode::KeepExisting)
            .expect("pad assigned");

        let shortcut_count = Rc::new(Cell::new(0));
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx);
            cx.bind_keys([KeyBinding::new("ctrl-j", TestShortcut, None)]);
            let count = shortcut_count.clone();
            cx.on_action(move |_: &TestShortcut, _| count.set(count.get() + 1));
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) = app.add_window_view(|window, cx| {
            let mut view = SettingsWindow::new(
                crate::desktop_preferences::ensure(cx),
                Some(host.clone()),
                true,
                crate::settings_window::RootInputs::new(
                    None,
                    crate::settings_window::RootStatus::default(),
                ),
                Target::Global,
                window,
                cx,
            );
            view.controllers.routing = Some(input.clone());
            view.show_bindings(window, cx);
            view
        });
        cx.simulate_resize(gpui::size(px(780.), px(580.)));
        cx.simulate_scale_factor_change(1.5);
        let fx = BindingsFixture {
            storage,
            host,
            runtime,
            input,
            secondary,
            shortcut_count,
            settings,
        };
        wait_for_binding_source(&fx, cx, "From selected preset");
        (fx, cx)
    }

    fn close_bindings(fx: BindingsFixture) {
        let BindingsFixture {
            storage,
            host,
            runtime,
            ..
        } = fx;
        runtime.block_on(host.close());
        crate::cleanup::remove_dir_if_present(storage).expect("remove the test directory");
    }

    /// Switch the scope popup to the secondary session and wait for its
    /// preset-sourced bindings.
    fn select_secondary_target(fx: &BindingsFixture, cx: &mut VisualTestContext) {
        click_bindings(&fx.settings, cx, "settings-scope");
        click_bindings(&fx.settings, cx, "popup-item-2");
        assert_eq!(
            cx.update(|_, cx| fx.settings.read(cx).target.clone()),
            Target::Secondary(fx.secondary.clone()),
            "scope popup selected the secondary session"
        );
        wait_for_binding_source(fx, cx, "From selected preset");
    }

    /// Capture the plain `j` key into bind.a, leaving a temporary override.
    fn capture_j_binding(fx: &BindingsFixture, cx: &mut VisualTestContext) {
        // The pad-layout buttons reveal their row by aligning it with the
        // scroll container's top, which the current pane places behind the
        // window toolbar. Activate capture from the row's resting position so
        // this test covers key capture rather than pane reveal geometry.
        click_bindings(&fx.settings, cx, "capture-lotus.input.bind.a");
        cx.simulate_keystrokes("j");
        wait_for_binding_source(fx, cx, "Temporary override");
    }

    #[test]
    fn secondary_scope_shows_preset_source() {
        let (fx, cx) = open_bindings_fixture();
        select_secondary_target(&fx, cx);
        close_bindings(fx);
    }

    #[test]
    fn capture_swallows_shortcut_until_escape_then_shortcut_fires() {
        let (fx, cx) = open_bindings_fixture();
        select_secondary_target(&fx, cx);
        click_bindings(&fx.settings, cx, "capture-lotus.input.bind.a");
        cx.simulate_keystrokes("ctrl-j");
        assert_eq!(
            fx.shortcut_count.get(),
            0,
            "capture swallows ctrl-j instead of firing the shortcut"
        );
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("ctrl-j").unwrap(),
        });
        assert!(
            cx.update(|_, cx| fx.settings.read(cx).binding_editor.capture.is_some()),
            "capture still pending after key-up"
        );
        cx.simulate_keystrokes("escape escape");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
        });
        assert!(
            cx.update(|_, cx| fx.settings.read(cx).binding_editor.capture.is_none()),
            "Escape cancels the capture"
        );
        cx.simulate_keystrokes("ctrl-j");
        assert_eq!(
            fx.shortcut_count.get(),
            1,
            "ctrl-j fires the shortcut once capture is cancelled"
        );
        draw_bindings(cx);
        close_bindings(fx);
    }

    #[test]
    fn captured_key_becomes_binding_without_guest_state() {
        let (fx, cx) = open_bindings_fixture();
        select_secondary_target(&fx, cx);
        capture_j_binding(&fx, cx);
        let descriptor = Registry::builtin().get("lotus.input.bind.a").unwrap();
        assert!(
            cx.update(|_, cx| fx
                .settings
                .read(cx)
                .bindings(descriptor)
                .contains(&Binding::Keyboard { key: "j".into() })),
            "captured j is bound to bind.a"
        );
        assert_eq!(
            fx.input.guest_state(&fx.secondary),
            GuestState::default(),
            "capture typing produced no guest input"
        );
        close_bindings(fx);
    }

    #[test]
    fn pad_button_capture_maps_south_to_action_a() {
        let (fx, cx) = open_bindings_fixture();
        select_secondary_target(&fx, cx);
        capture_j_binding(&fx, cx);
        click_bindings(&fx.settings, cx, "add-pad-button-lotus.input.bind.a");
        click_bindings(&fx.settings, cx, "popup-item-1");
        wait_for_binding_source(&fx, cx, "Temporary override");
        fx.input.sync_layouts(false);
        fx.input.event(&Event {
            device: DeviceId(1),
            kind: EventKind::Button {
                button: PadButton::South,
                pressed: true,
            },
            time: SystemTime::now(),
        });
        cx.update(|_, cx| {
            fx.settings
                .update(cx, |view, cx| view.refresh_binding_preview(cx))
        });
        let state = cx.update(|_, cx| fx.settings.read(cx).binding_editor.live.unwrap());
        assert!(action_pressed(Action::A, state), "South maps to action A");
        close_bindings(fx);
    }

    #[test]
    fn reset_clears_override_without_saving_a_card_override() {
        let (fx, cx) = open_bindings_fixture();
        select_secondary_target(&fx, cx);
        capture_j_binding(&fx, cx);
        click_bindings(&fx.settings, cx, "reset-lotus.input.bind.a");
        wait_for_binding_source(&fx, cx, "From selected preset");
        assert!(
            !fx.storage.join("cards/dev/lotus-settings.json").exists(),
            "temporary override was never saved to the card file"
        );
        close_bindings(fx);
    }
}
