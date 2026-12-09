use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{div, ClickEvent, Context, IntoElement, ParentElement, SharedString, Styled};
use lotus_input::router::AssignMode;
use lotus_input::DeviceId;
use silvestris::controls::{Button, ControlSize, PopUpButton};
use silvestris::preferences::{Form, FormRow};

use super::SettingsWindow;
use crate::{input_routing, session_tree};

#[derive(Default)]
pub(super) struct Panel {
    pub(super) routing: Option<Arc<input_routing::InputRouting>>,
    devices: Option<input_routing::Controllers>,
    pub(super) sessions: Vec<(String, String)>,
    pub(super) secondaries: Vec<String>,
    error: Option<String>,
}

impl SettingsWindow {
    pub(super) fn refresh_controllers(&mut self, cx: &mut Context<'_, Self>) {
        let devices = self
            .controllers
            .routing
            .as_ref()
            .map(|input| input.controllers());
        let mut secondaries = Vec::new();
        let sessions = self
            .host
            .iter()
            .flat_map(|host| host.session_registry().summaries())
            .filter(|row| row.info.asset.is_some() && row.telemetry.state.is_active())
            .map(|row| {
                if matches!(
                    row.info.kind,
                    lotus_session::supervisor::SessionKind::Secondary { .. }
                ) {
                    secondaries.push(row.info.id.clone());
                }
                let label = format!(
                    "{} · {}",
                    session_tree::session_label(&row.info),
                    session_tree::short_id(&row.info.id)
                );
                (row.info.id, label)
            })
            .collect();
        if self.controllers.devices != devices
            || self.controllers.sessions != sessions
            || self.controllers.secondaries != secondaries
        {
            self.controllers.devices = devices;
            self.controllers.sessions = sessions;
            self.controllers.secondaries = secondaries;
            cx.notify();
        }
    }

    fn assign_from_settings(
        &mut self,
        device: DeviceId,
        session: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.control {
            return;
        }
        if let Some(input) = &self.controllers.routing {
            self.controllers.error = input
                .assign(device, session, AssignMode::KeepExisting)
                .err();
            self.refresh_controllers(cx);
            cx.notify();
        }
    }

    pub(super) fn render_controllers(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let panel = &self.controllers;
        let root = div()
            .flex()
            .flex_col()
            .gap(crate::ui_scale::ui_px(6.0, cx))
            .child(
                div()
                    .font_weight(crate::theme::palette(cx).heading_weight)
                    .child("Controller Assignments"),
            );
        let Some(listing) = &panel.devices else {
            return root.child("Controller routing is unavailable.");
        };
        let at_capacity = listing
            .pads
            .iter()
            .filter(|pad| pad.session.is_some())
            .count()
            >= lotus_input::router::MAX_ASSIGNED;
        let form = controller_form(self, panel, listing, at_capacity, cx);
        root.when(listing.pads.is_empty(), |root| {
            root.child("No controllers connected.")
        })
        .when(
            panel.sessions.is_empty() && !listing.pads.is_empty(),
            |root| root.child("Load a guest in a session to assign a controller."),
        )
        .when(!listing.pads.is_empty(), |root| {
            root.child(
                Button::new(
                    "identify-controller",
                    if listing.identifying {
                        "Press a Controller Button…"
                    } else {
                        "Identify Controller"
                    },
                )
                .size(ControlSize::Small)
                .disabled(listing.identifying)
                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                    if let Some(input) = &view.controllers.routing {
                        input.identify();
                        view.refresh_controllers(cx);
                    }
                })),
            )
        })
        .child(form)
        .children(panel.error.clone())
    }
}

#[cfg(all(test, debug_assertions))]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::lotus_window::test_preview;
    use gpui::{px, Modifiers, TestAppContext, VisualTestContext};
    use lotus_input::{DeviceInfo, Event, EventKind, InputSnapshot};
    use lotus_protocol::envelope::SessionUuid;
    use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
    use lotus_session::telemetry::Actor;
    use lotus_settings::Group;
    use serde_json::Value;

    use super::super::Target;
    use std::time::{Duration, Instant, SystemTime};

    /// Live controllers fixture (G3): a mock host running a primary and a
    /// secondary session, two identical connected pads, and the mounted
    /// Settings window on the Controls group.
    struct ControllersFixture {
        storage: std::path::PathBuf,
        host: Arc<Supervisor>,
        runtime: tokio::runtime::Runtime,
        input: Arc<input_routing::InputRouting>,
        a: String,
        b: String,
        a_root: std::path::PathBuf,
        b_root: std::path::PathBuf,
        settings: gpui::Entity<SettingsWindow>,
    }

    fn draw_controllers(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn open_controllers_fixture() -> (ControllersFixture, &'static mut VisualTestContext) {
        let worker = crate::mock_native_worker();
        let storage =
            std::env::temp_dir().join(format!("lotus-pad-ui-{}", SessionUuid::generate()));
        std::fs::create_dir_all(&storage).expect("storage dir");
        let asset = storage.join("fixture.3dsx");
        std::fs::write(&asset, b"3DSX").expect("fixture asset");
        let mut config = HostConfig::new(worker, &storage);
        config.allow_control = true;
        config.assets.insert("fixture".into(), asset);
        let host = Arc::new(Supervisor::new(config).expect("host"));
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let (a, b) = runtime.block_on(async {
            let primary = host
                .create(
                    SessionKind::Primary { card: "dev".into() },
                    Some("fixture"),
                    Actor::Host,
                )
                .await
                .expect("primary session");
            let secondary = host
                .create(
                    SessionKind::Secondary {
                        parent: Some("dev".into()),
                    },
                    Some("fixture"),
                    Actor::Host,
                )
                .await
                .expect("secondary session");
            (primary.id, secondary.id)
        });
        let a_root = storage.join("cards/dev");
        let b_root = storage.join("scratch").join(&b);
        for root in [&a_root, &b_root] {
            std::fs::write(root.join("mock-continuous-run"), []).expect("continuous run flag");
        }
        runtime.block_on(async {
            for session in [&a, &b] {
                host.run(session, Actor::Host).await.expect("session runs");
            }
        });
        let input = input_routing::InputRouting::new(host.clone());
        for n in [1, 2] {
            input.event(&Event {
                device: DeviceId(n),
                kind: EventKind::Connected {
                    info: DeviceInfo {
                        name: "Identical Pad".into(),
                        model_uuid: "same".into(),
                        vendor_id: None,
                        product_id: None,
                        mapped: true,
                    },
                    state: InputSnapshot::default(),
                },
                time: SystemTime::now(),
            });
        }
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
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
            view.show_group(Group::Controls, window, cx);
            view
        });
        cx.simulate_resize(gpui::size(px(780.), px(580.)));
        (
            ControllersFixture {
                storage,
                host,
                runtime,
                input,
                a,
                b,
                a_root,
                b_root,
                settings,
            },
            cx,
        )
    }

    fn close_controllers(fx: ControllersFixture) {
        let ControllersFixture {
            storage,
            host,
            runtime,
            ..
        } = fx;
        runtime.block_on(host.close());
        crate::cleanup::remove_dir_if_present(storage).expect("remove the test directory");
    }

    fn choose_pad(cx: &mut VisualTestContext, selector: &'static str) {
        let popup = cx.debug_bounds(selector).expect("assign popup");
        cx.simulate_click(popup.center(), Modifiers::default());
        draw_controllers(cx);
        let option = cx.debug_bounds("popup-item-1").expect("assignment option");
        cx.simulate_click(option.center(), Modifiers::default());
        draw_controllers(cx);
    }

    fn pair_pads(fx: &ControllersFixture, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            fx.settings
                .update(cx, |view, cx| view.refresh_controllers(cx))
        });
        draw_controllers(cx);
        choose_pad(cx, "assign-pad-1");
        choose_pad(cx, "assign-pad-2");
    }

    fn pad_button(
        fx: &ControllersFixture,
        device: DeviceId,
        button: lotus_input::Button,
        pressed: bool,
    ) {
        fx.input.event(&Event {
            device,
            kind: EventKind::Button { button, pressed },
            time: SystemTime::now(),
        });
    }

    fn inputs_log_has(root: &std::path::Path, bits: u32) -> bool {
        std::fs::read_to_string(root.join("inputs.jsonl")).is_ok_and(|log| {
            log.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|state| state["buttons"].as_u64() == Some(u64::from(bits)))
        })
    }

    #[test]
    fn identify_button_marks_the_pressed_pad() {
        let (fx, cx) = open_controllers_fixture();
        draw_controllers(cx);
        let identify = cx.debug_bounds("identify-controller").unwrap();
        cx.simulate_click(identify.center(), Modifiers::default());
        pad_button(&fx, DeviceId(2), lotus_input::Button::East, true);
        pad_button(&fx, DeviceId(2), lotus_input::Button::East, false);
        assert_eq!(
            fx.input.controllers().identified,
            Some(DeviceId(2)),
            "the pressed pad is identified"
        );
        close_controllers(fx);
    }

    #[test]
    fn assigning_pads_pairs_them_to_sessions_in_order() {
        let (fx, cx) = open_controllers_fixture();
        pair_pads(&fx, cx);
        let pads = fx.input.controllers().pads;
        assert_eq!(
            pads[0].session.as_deref(),
            Some(fx.a.as_str()),
            "first pad assigned to the primary"
        );
        assert_eq!(
            pads[1].session.as_deref(),
            Some(fx.b.as_str()),
            "second pad assigned to the secondary"
        );
        close_controllers(fx);
    }

    #[test]
    fn assigned_pads_deliver_buttons_to_their_own_worker_only() {
        let (fx, cx) = open_controllers_fixture();
        pair_pads(&fx, cx);
        pad_button(&fx, DeviceId(1), lotus_input::Button::East, true);
        pad_button(&fx, DeviceId(2), lotus_input::Button::North, true);
        let deadline = Instant::now() + Duration::from_secs(3);
        let a_bit = lotus_input::router::bits::A;
        let b_bit = lotus_input::router::bits::X;
        while !(inputs_log_has(&fx.a_root, a_bit) && inputs_log_has(&fx.b_root, b_bit)) {
            assert!(
                Instant::now() < deadline,
                "the workers did not receive their assigned pads"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !inputs_log_has(&fx.a_root, b_bit) && !inputs_log_has(&fx.b_root, a_bit),
            "no cross-pad buttons reached the wrong worker"
        );
        close_controllers(fx);
    }

    #[test]
    fn disconnect_reassigns_and_remembers_the_session() {
        let (fx, cx) = open_controllers_fixture();
        pair_pads(&fx, cx);
        fx.input.event(&Event {
            device: DeviceId(1),
            kind: EventKind::Disconnected,
            time: SystemTime::now(),
        });
        assert_eq!(
            fx.input.controllers().pads[0].session.as_deref(),
            Some(fx.b.as_str()),
            "first pad falls reassigned to the secondary"
        );
        assert_eq!(
            fx.input.controllers().remembered[0].session,
            fx.a,
            "the primary assignment is remembered"
        );
        close_controllers(fx);
    }
}

/// One assignment row per pad and one row per remembered controller.
fn controller_form(
    view: &SettingsWindow,
    panel: &Panel,
    listing: &input_routing::Controllers,
    at_capacity: bool,
    cx: &mut Context<'_, SettingsWindow>,
) -> Form {
    let mut form = Form::new(200.0);
    for pad in &listing.pads {
        let mut available = vec![(None, SharedString::from("Unassigned"))];
        let mut occupied = Vec::new();
        for (id, label) in &panel.sessions {
            if let Some(other) = listing
                .pads
                .iter()
                .find(|other| other.id != pad.id && other.session.as_deref() == Some(id.as_str()))
            {
                occupied.push(format!("{label} (controller {})", other.id));
            } else {
                available.push((Some(id.clone()), SharedString::from(label.clone())));
            }
        }
        let selected = available.iter().position(|(id, _)| *id == pad.session);
        let device = pad.id;
        let label = format!("{} ({device})", pad.name);
        let capacity_blocked = at_capacity && pad.session.is_none();
        let items = available.iter().map(|(_, label)| label.clone()).collect();
        let assignment = PopUpButton::new(format!("assign-{device}"), label.clone(), items)
            .selected(selected)
            .min_width(150.)
            .disabled(
                !view.control
                    || capacity_blocked
                    || (pad.session.is_none() && available.len() == 1),
            )
            .on_choose(cx.listener(move |view, index: &usize, _, cx| {
                if let Some((session, _)) = available.get(*index) {
                    view.assign_from_settings(device, session.as_deref(), cx);
                }
            }));
        let mut row = FormRow::new(label, assignment);
        if listing.identified == Some(device) {
            row = row.note("Identified by button press.");
        } else if capacity_blocked {
            row = row.note("Two controllers are already assigned. Unassign one first.");
        } else if !occupied.is_empty() {
            row = row.note(format!(
                "Unassign the other controller first to use {}.",
                occupied.join(", ")
            ));
        }
        form = form.row(row);
    }
    for remembered in &listing.remembered {
        if let Some((_, session)) = panel
            .sessions
            .iter()
            .find(|(id, _)| *id == remembered.session)
        {
            form = form.row(FormRow::new(
                remembered.name.clone(),
                div().child(format!("Disconnected · last assigned to {session}")),
            ));
        }
    }
    form
}
