//! The keyboard contract: focus contexts, one install entry point, aliases
//! and generated help. See `docs/keymap-spec.md` (rules R1–R9).

use std::fmt;

use gpui::{App, Entity};
use silvestris::command::CommandRegistry;

/// Window-root key context (R2).
pub(crate) const MAIN: &str = "LotusMain";
/// Per-console key context (R2, R4).
pub(crate) const CONSOLE: &str = "LotusConsole";
/// Settings-window key context (R2).
pub(crate) const SETTINGS: &str = "LotusSettings";

/// Second chords bound to a command (R6).
pub(crate) const ALIASES: &[(&str, &str)] = &[
    ("ctrl-shift-up", "workspace.split.shrink"),
    ("ctrl-shift-down", "workspace.split.grow"),
];

/// A binding install failure. Install-time conflicts are programming
/// bugs (R7); the caller `expect`s with context.
#[derive(Debug)]
pub(crate) struct KeymapError(String);

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeymapError {}

/// Bind every registry shortcut once, per context (R1–R7). `shared_host`
/// additionally binds the literal `ctrl-shift-q` quit chord (never
/// `secondary-shift-q`, which macOS reserves for Log Out).
pub(crate) fn install(
    registry: &Entity<CommandRegistry>,
    cx: &mut App,
    shared_host: bool,
) -> Result<(), KeymapError> {
    let bindings = registry
        .read(cx)
        .bindings_where(
            MAIN,
            |d| {
                !d.id.as_str().starts_with("session.")
                    && d.id.as_str() != "workspace.focus_console"
                    && d.id.as_str() != "settings.close"
            },
            cx,
        )
        .map_err(KeymapError)?;
    cx.bind_keys(bindings);
    let bindings = registry
        .read(cx)
        .bindings_where(
            CONSOLE,
            |d| {
                d.id.as_str().starts_with("session.focused.")
                    || d.id.as_str() == "workspace.focus_console"
            },
            cx,
        )
        .map_err(KeymapError)?;
    cx.bind_keys(bindings);
    crate::settings_window::register_close_command(registry, cx);
    let bindings = registry
        .read(cx)
        .bindings_where(SETTINGS, |d| d.id.as_str() == "settings.close", cx)
        .map_err(KeymapError)?;
    cx.bind_keys(bindings);
    silvestris::scale_commands::bind_keys(MAIN, cx).map_err(KeymapError)?;
    let predicate = gpui::KeyBindingContextPredicate::parse(&format!(
        "({MAIN}) && !{}",
        silvestris::command::TEXT_KEY_CONTEXT
    ))
    .map_err(|error| KeymapError(error.to_string()))?;
    for (chord, id) in ALIASES {
        cx.bind_keys([gpui::KeyBinding::load(
            chord,
            Box::new(silvestris::command::InvokeCommand {
                id: (*id).to_string(),
            }),
            Some(std::rc::Rc::new(predicate.clone())),
            false,
            None,
            cx,
        )
        .map_err(|error| KeymapError(error.to_string()))?]);
    }
    if shared_host {
        bind_quit(&predicate, cx)?;
    }
    Ok(())
}

/// The shared-host quit chord: literal Ctrl- so the macOS Log Out chord
/// (`secondary-shift-q`) stays untouched. Outside text fields (R1), like
/// every alias.
fn bind_quit(
    predicate: &gpui::KeyBindingContextPredicate,
    cx: &mut App,
) -> Result<(), KeymapError> {
    cx.bind_keys([gpui::KeyBinding::load(
        "ctrl-shift-q",
        Box::new(silvestris::command::InvokeCommand {
            id: silvestris::standard_menus::ids::QUIT.to_string(),
        }),
        Some(std::rc::Rc::new(predicate.clone())),
        false,
        None,
        cx,
    )
    .map_err(|error| KeymapError(error.to_string()))?]);
    Ok(())
}

/// One row of generated keyboard help: a section, a chord or key, and what
/// it does. See `docs/keymap.md` (R9).
pub(crate) struct HelpRow {
    pub(crate) section: &'static str,
    pub(crate) chord: String,
    pub(crate) label: String,
}

/// Every bound chord with its label: registry commands first (aliases
/// included, with their target's label), then the reserved keys, then the
/// default guest layout's keys. Sorted within sections for a stable doc.
pub(crate) fn help_rows(registry: &Entity<CommandRegistry>, cx: &App) -> Vec<HelpRow> {
    let mut commands: Vec<HelpRow> = registry
        .read(cx)
        .descriptors()
        .iter()
        .filter_map(|d| {
            d.shortcut.as_ref().map(|shortcut| HelpRow {
                section: "Window commands",
                chord: shortcut.to_string(),
                label: d.label.clone(),
            })
        })
        .collect();
    for (chord, id) in ALIASES {
        let label = registry
            .read(cx)
            .descriptors()
            .iter()
            .find(|d| d.id.as_str() == *id)
            .map(|d| d.label.clone())
            .unwrap_or_else(|| (*id).to_string());
        commands.push(HelpRow {
            section: "Window commands",
            chord: (*chord).to_string(),
            label,
        });
    }
    commands.sort_by(|a, b| (&a.chord, &a.label).cmp(&(&b.chord, &b.label)));
    let mut rows = commands;
    rows.extend(
        lotus_input::layout::RESERVED_KEYS
            .iter()
            .map(|(key, reason)| HelpRow {
                section: "Reserved keys",
                chord: (*key).to_string(),
                label: (*reason).to_string(),
            }),
    );
    let mut guest: Vec<HelpRow> = Vec::new();
    for (action, bindings) in &lotus_input::layout::Preset::builtin().bindings {
        for binding in bindings {
            if let lotus_input::layout::Binding::Keyboard { key } = binding {
                guest.push(HelpRow {
                    section: "Guest keys (default layout)",
                    chord: key.clone(),
                    label: action.id(),
                });
            }
        }
    }
    guest.sort_by(|a, b| (&a.chord, &a.label).cmp(&(&b.chord, &b.label)));
    rows.extend(guest);
    rows
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;

    use gpui::{px, size, TestAppContext, VisualTestContext};
    use silvestris::core::command::CommandDescriptor;

    use super::{install, ALIASES, CONSOLE, MAIN, SETTINGS};
    use crate::desktop_controller::DetachedController;
    use crate::lotus_window::{
        control_of, error_text, focus_console, held_keys_of, preferences_of, registry_of,
        seed_live_two, seed_one_session, seed_two_sessions_view, sessions_of, set_control,
        set_controller, test_preview, test_preview_detached, touch_at, workspace_of, LotusWindow,
    };

    fn harness() -> (gpui::Entity<LotusWindow>, &'static mut VisualTestContext) {
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(test_preview);
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx)
    }

    fn detached_harness() -> (
        gpui::Entity<LotusWindow>,
        &'static mut VisualTestContext,
        DetachedController,
    ) {
        let slot: Arc<Mutex<Option<DetachedController>>> = Arc::new(Mutex::new(None));
        let stored = slot.clone();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let (view, detached) = test_preview_detached(window, cx);
            *stored.lock().expect("detached slot") = Some(detached);
            view
        });
        let detached = slot
            .lock()
            .expect("detached slot")
            .take()
            .expect("detached ends");
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx, detached)
    }

    /// Seed one active session in a single workspace with control on.
    fn seed(view: &gpui::Entity<LotusWindow>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| seed_one_session(view, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn descriptors(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
    ) -> Vec<CommandDescriptor> {
        cx.update(|_, cx| {
            registry_of(view, cx)
                .read(cx)
                .descriptors()
                .iter()
                .cloned()
                .collect()
        })
    }

    fn install_ok(view: &gpui::Entity<LotusWindow>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let registry = registry_of(view, cx);
            install(&registry, cx, false).expect("keymap installs");
        });
    }

    fn bindings_ok(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        context: &str,
        include: impl Fn(&CommandDescriptor) -> bool + 'static,
    ) -> Result<(), String> {
        cx.update(|_, cx| {
            let registry = registry_of(view, cx);
            registry
                .read(cx)
                .bindings_where(context, include, cx)
                .map(|_| ())
        })
    }

    fn bound_chords(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
    ) -> Vec<CommandDescriptor> {
        descriptors(view, cx)
            .into_iter()
            .filter(|d| d.shortcut.is_some())
            .collect()
    }

    /// R1/R6/R7: every context installs without chord collisions, aliases
    /// included, and the console context binds the stable focused commands.
    #[test]
    fn every_bound_chord_is_unique_per_context() {
        let (view, cx) = harness();
        install_ok(&view, cx);
        // The same production filters install() uses: the registry holds
        // commands for several contexts, and escape is bound in two of
        // them (console refocus, settings close) without colliding.
        assert!(
            bindings_ok(&view, cx, MAIN, |d| {
                !d.id.as_str().starts_with("session.")
                    && d.id.as_str() != "workspace.focus_console"
                    && d.id.as_str() != "settings.close"
            })
            .is_ok(),
            "{MAIN} installs without conflicts"
        );
        assert!(
            bindings_ok(&view, cx, CONSOLE, |d| {
                d.id.as_str().starts_with("session.focused.")
                    || d.id.as_str() == "workspace.focus_console"
            })
            .is_ok(),
            "{CONSOLE} installs without conflicts"
        );
        assert!(
            bindings_ok(&view, cx, SETTINGS, |d| d.id.as_str() == "settings.close").is_ok(),
            "{SETTINGS} installs without conflicts"
        );
        let bound = bound_chords(&view, cx);
        let declared: Vec<&str> = bound.iter().filter_map(|d| d.shortcut.as_deref()).collect();
        for (chord, id) in ALIASES {
            assert!(
                !declared.contains(chord),
                "alias {chord} for {id} collides with a declared chord"
            );
        }
        let console_ids: Vec<&str> = bound
            .iter()
            .filter(|d| d.id.as_str().starts_with("session.focused."))
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(
            console_ids,
            ["session.focused.run", "session.focused.step"],
            "console context binds exactly the stable focused commands"
        );
    }

    /// R3: main-window chords carry a modifier or are escape/tab/f-keys.
    #[test]
    fn window_context_chords_have_modifiers() {
        let (view, cx) = harness();
        install_ok(&view, cx);
        let main: Vec<CommandDescriptor> = bound_chords(&view, cx)
            .into_iter()
            .filter(|d| !d.id.as_str().starts_with("session."))
            .collect();
        assert!(main.len() >= 10, "main chords installed: {}", main.len());
        let (mut has_tab, mut has_shift_tab, mut has_escape) = (false, false, false);
        for descriptor in &main {
            let shortcut = descriptor.shortcut.as_deref().expect("bound chord");
            for chord in shortcut.split_whitespace() {
                let keystroke = cx
                    .update(|_, cx| gpui::Keystroke::parse_with_os(chord, cx.platform_info().os))
                    .expect(chord);
                let key = keystroke.key.as_str();
                let f_key = key
                    .strip_prefix('f')
                    .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)));
                has_tab |= key == "tab" && !keystroke.modifiers.shift;
                has_shift_tab |= key == "tab" && keystroke.modifiers.shift;
                has_escape |= key == "escape";
                assert!(
                    keystroke.modifiers.control
                        || keystroke.modifiers.alt
                        || keystroke.modifiers.platform
                        || key == "escape"
                        || key == "tab"
                        || f_key,
                    "{chord} on {} lacks a modifier and is not allowed bare",
                    descriptor.id
                );
            }
        }
        assert!(has_tab, "focus.next (tab) is bound in LotusMain");
        assert!(has_shift_tab, "focus.previous (shift-tab) is bound");
        assert!(has_escape, "workspace.focus_console (escape) is bound");
    }

    /// R4: bare keys live only in the console context, from RESERVED_KEYS.
    #[test]
    fn console_context_binds_only_reserved_keys() {
        let (view, cx) = harness();
        install_ok(&view, cx);
        let reserved: Vec<&str> = lotus_input::layout::RESERVED_KEYS
            .iter()
            .map(|(key, _)| *key)
            .collect();
        let console: Vec<CommandDescriptor> = bound_chords(&view, cx)
            .into_iter()
            .filter(|d| d.id.as_str().starts_with("session.focused."))
            .collect();
        assert!(
            !console.is_empty(),
            "console bindings installed (space/dot)"
        );
        for descriptor in &console {
            let shortcut = descriptor.shortcut.as_deref().expect("bound chord");
            for chord in shortcut.split_whitespace() {
                let key = chord.trim_start_matches("shift-");
                assert!(reserved.contains(&key), "{key} is not a reserved key");
            }
        }
    }

    /// No bound chord collides with a default guest key at the same modifiers.
    #[test]
    fn no_chord_is_a_default_guest_key() {
        let (view, cx) = harness();
        install_ok(&view, cx);
        let resolved =
            lotus_input::layout::resolve(&[], None, &lotus_input::layout::Overrides::new());
        let guest_keys: Vec<String> = resolved
            .bindings
            .values()
            .flat_map(|entry| entry.bindings.iter())
            .filter_map(|binding| match binding {
                lotus_input::layout::Binding::Keyboard { key } => Some(key.clone()),
                _ => None,
            })
            .collect();
        assert!(!guest_keys.is_empty(), "default guest layout has keys");
        for descriptor in bound_chords(&view, cx) {
            let shortcut = descriptor.shortcut.clone().expect("bound chord");
            for chord in shortcut.split_whitespace() {
                let keystroke = cx
                    .update(|_, cx| gpui::Keystroke::parse_with_os(chord, cx.platform_info().os))
                    .expect(chord);
                let bare = !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                    && !keystroke.modifiers.platform
                    && !keystroke.modifiers.shift
                    && !keystroke.modifiers.function;
                assert!(
                    !(bare && guest_keys.contains(&keystroke.key)),
                    "{} chord {shortcut} collides with a guest key",
                    descriptor.id
                );
            }
        }
    }

    /// Publish the current workspace (revision bumped) as its own ack.
    fn ack_current(
        view: &gpui::Entity<LotusWindow>,
        detached: &DetachedController,
        cx: &mut VisualTestContext,
    ) {
        let (sessions, workspace) = cx.update(|_, cx| {
            let mut workspace = workspace_of(view, cx);
            workspace.revision += 1;
            (sessions_of(view, cx), workspace)
        });
        detached.publish(crate::desktop_controller::Update {
            sessions: Arc::from(sessions),
            workspace,
            control: true,
            ..crate::desktop_controller::Update::default()
        });
        cx.run_until_parked();
    }

    /// Every bound chord dispatches its handler exactly once per press.
    #[test]
    fn each_chord_dispatches_exactly_once() {
        let (view, cx, detached) = detached_harness();
        seed(&view, cx);
        install_ok(&view, cx);
        let main: Vec<CommandDescriptor> = bound_chords(&view, cx)
            .into_iter()
            .filter(|d| !d.id.as_str().starts_with("session."))
            .collect();
        assert!(main.len() >= 10, "main chords installed: {}", main.len());
        for descriptor in &main {
            // file.open opens a modal panel; its gate would block the rest
            // of this loop. The disabled-chord test covers its dispatch.
            if descriptor.id.as_str() == silvestris::standard_menus::ids::OPEN {
                continue;
            }
            let shortcut = descriptor.shortcut.clone().expect("bound chord");
            for chord in shortcut.split_whitespace() {
                cx.simulate_keystrokes(chord);
            }
            cx.run_until_parked();
            ack_current(&view, &detached, cx);
            let sent = detached.commands().len();
            assert!(
                sent <= 1,
                "{} chord {shortcut} dispatched {sent} controller commands",
                descriptor.id
            );
        }
        let console: Vec<CommandDescriptor> = bound_chords(&view, cx)
            .into_iter()
            .filter(|d| d.id.as_str().starts_with("session.focused."))
            .collect();
        assert_eq!(console.len(), 2, "focused run/step are bound");
        cx.update(|window, cx| focus_console(&view, window, cx, "a"));
        for (descriptor, chord) in console.iter().zip(["space", "."]) {
            cx.simulate_keystrokes(chord);
            cx.run_until_parked();
            let sent = detached.commands();
            assert_eq!(
                sent.len(),
                1,
                "{} chord {chord} dispatched {} commands",
                descriptor.id,
                sent.len()
            );
        }
    }

    /// R1: a disabled command consumes its chord; no raw handler runs.
    #[test]
    fn a_disabled_command_consumes_its_chord() {
        let (view, cx, detached) = detached_harness();
        seed(&view, cx);
        cx.update(|_, cx| set_control(&view, cx, false));
        install_ok(&view, cx);
        cx.update(|window, cx| focus_console(&view, window, cx, "a"));
        cx.simulate_keystrokes("ctrl-o");
        cx.run_until_parked();
        assert!(
            detached.commands().is_empty(),
            "disabled Open must not reach the controller"
        );
        cx.update(|_, cx| {
            assert!(!control_of(&view, cx), "window stays without host control");
            assert!(error_text(&view, cx).is_empty(), "no raw handler ran");
        });
    }

    /// Text fields receive every key; shell chords must not fire.
    #[test]
    fn a_focused_text_field_receives_every_key() {
        let (view, cx) = harness();
        let open_before =
            cx.update(|_, cx| preferences_of(&view, cx).read(cx).values().sessions_open);
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        let toggled = cx.update(|_, cx| preferences_of(&view, cx).read(cx).values().sessions_open);
        assert_ne!(toggled, open_before, "ctrl-b toggles from the root");
        let (settings, settings_cx) = cx.add_window_view(|window, cx| {
            crate::settings_window::SettingsWindow::new_for_test(window, cx)
        });
        settings_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            settings.update(cx, |view, cx| view.focus_search_for_test(window, cx));
        });
        settings_cx.simulate_keystrokes("ctrl-b");
        settings_cx.run_until_parked();
        let after =
            settings_cx.update(|_, cx| preferences_of(&view, cx).read(cx).values().sessions_open);
        assert_eq!(after, toggled, "text field kept ctrl-b from the shell");
    }

    /// D2: Space with console B focused while A is selected toggles B only.
    #[test]
    fn space_with_console_focused_toggles_focused_not_selected() {
        use crate::desktop_controller::Command;
        let slot: Arc<Mutex<Option<DetachedController>>> = Arc::new(Mutex::new(None));
        let stored = slot.clone();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let (mut view, detached) = test_preview_detached(window, cx);
            *stored.lock().expect("detached slot") = Some(detached);
            seed_two_sessions_view(&mut view, cx);
            view
        });
        let detached = slot
            .lock()
            .expect("detached slot")
            .take()
            .expect("detached ends");
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        install_ok(&view, cx);
        cx.update(|window, cx| focus_console(&view, window, cx, "b"));
        cx.simulate_keystrokes("z");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| held_keys_of(&view, cx)).contains("z"),
            "z held on B before Space"
        );
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| held_keys_of(&view, cx)).is_empty(),
            "Space invocation released the held key exactly once"
        );
        let sent = detached.commands();
        assert!(
            sent.len() == 1 && matches!(sent.first(), Some(Command::Play(id)) if id == "b"),
            "space toggles focused B only: {sent:?}"
        );
    }

    /// Space on a focused button activates it, never Run/Pause.
    #[test]
    fn space_on_a_focused_button_activates_the_button() {
        let (view, cx, detached) = detached_harness();
        seed(&view, cx);
        install_ok(&view, cx);
        let run = cx
            .debug_bounds("shared-run")
            .expect("run toolbar button")
            .center();
        cx.simulate_click(run, gpui::Modifiers::default());
        cx.run_until_parked();
        let after_click = detached.commands().len();
        assert_eq!(after_click, 1, "click activates Run once");
        cx.simulate_keystrokes("space");
        // GPUI synthesizes button activation on key-up; simulate_keystrokes
        // only sends key-down, so dispatch the release explicitly.
        cx.update(|window, cx| {
            let keystroke =
                gpui::Keystroke::parse_with_os("space", cx.platform_info().os).expect("space");
            window.dispatch_event(
                gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
                cx,
            );
        });
        cx.run_until_parked();
        let after_space = detached.commands().len();
        assert_eq!(
            after_space, 1,
            "space activates the focused button exactly once"
        );
    }

    /// D3 trap: Escape closes the transient menu first (Silvestris escape
    /// order); it must not also refocus the console.
    #[test]
    fn escape_closes_menu_without_moving_focus() {
        let (view, cx, detached) = detached_harness();
        seed(&view, cx);
        install_ok(&view, cx);
        let actions = cx
            .debug_bounds("shared-actions")
            .expect("actions control")
            .center();
        cx.simulate_click(actions, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("menu-panel-0").is_some(),
            "actions menu open"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("menu-panel-0").is_none(),
            "escape closes the menu"
        );
        // Focus handles churn per render, so assert behavior instead: if
        // escape had refocused the console, Space would dispatch Run.
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(
            detached.commands().is_empty(),
            "escape did not move focus to the console"
        );
    }

    /// Live two-session window on a TestHost (real routing submit path).
    fn live_two() -> (
        gpui::Entity<LotusWindow>,
        &'static mut VisualTestContext,
        crate::test_host::TestHost,
        (String, String),
    ) {
        use crate::desktop_controller::Command;
        use lotus_session::supervisor::SessionKind;
        let test_host = crate::test_host::TestHost::new();
        let handle = test_host.handle();
        let create = handle.clone();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = test_preview(window, cx);
            set_controller(&mut view, handle.clone());
            crate::lotus_window::preview::spawn_wake_loop(&handle, cx);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        for _ in 0..2 {
            create
                .commands
                .send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                })
                .expect("create queued");
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if cx.update(|_, cx| sessions_of(&view, cx).len()) >= 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "live sessions appeared"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let ids = cx.update(|_, cx| seed_live_two(&view, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx, test_host, ids)
    }

    /// D4: a guest key pressed in console B reaches B only, even though A
    /// is the sidebar selection.
    #[test]
    fn guest_key_reaches_only_the_receiving_console() {
        let (view, cx, test_host, (a, b)) = live_two();
        cx.update(|window, cx| focus_console(&view, window, cx, &b));
        cx.simulate_keystrokes("z");
        cx.run_until_parked();
        let trace = test_host.handle().input().clone();
        assert_ne!(
            trace.guest_state(&b).buttons & lotus_input::router::bits::A,
            0,
            "z pressed on B"
        );
        assert_eq!(
            trace.guest_state(&a).buttons,
            0,
            "z never reaches selected A"
        );
    }

    /// D4: holding z in B, then focusing A, releases z on B and the later
    /// key-up never presses it on A.
    #[test]
    fn moving_console_focus_releases_held_key_on_source() {
        let (view, cx, test_host, (a, b)) = live_two();
        let trace = test_host.handle().input().clone();
        cx.update(|window, cx| focus_console(&view, window, cx, &b));
        cx.simulate_keystrokes("z");
        cx.run_until_parked();
        assert_ne!(
            trace.guest_state(&b).buttons & lotus_input::router::bits::A,
            0
        );
        let tile_a = cx
            .debug_bounds("tile-0")
            .expect("first console tile")
            .center();
        cx.simulate_click(tile_a, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert_eq!(trace.guest_state(&b).buttons, 0, "blur released z on B");
        assert_eq!(trace.guest_state(&a).buttons, 0, "z never pressed on A");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("z").expect("z keystroke"),
        });
        cx.run_until_parked();
        assert_eq!(
            trace.guest_state(&a).buttons,
            0,
            "late key-up does not press A"
        );
        assert_eq!(trace.guest_state(&b).buttons, 0);
    }

    /// F3: a touch moved A→B publishes A target/contact, then B with no
    /// contact (the router releases A on that target change), then B
    /// contact. An unmoved drag publishes the new coordinates on B.
    #[test]
    fn touch_moved_between_consoles_releases_the_old_target() {
        let (view, cx, test_host, (a, b)) = live_two();
        let trace = test_host.handle().input().clone();
        let before = trace.pointer_events().len();
        cx.update(|_, cx| touch_at(&view, cx, &a, Some((10, 10))));
        cx.run_until_parked();
        assert_eq!(
            trace.guest_state(&a).touch,
            Some(lotus_input::router::TouchPoint { x: 10, y: 10 }),
            "touch held on A"
        );
        cx.update(|_, cx| touch_at(&view, cx, &b, Some((20, 20))));
        cx.run_until_parked();
        assert_eq!(trace.guest_state(&a).touch, None, "A released on move");
        assert_eq!(
            trace.guest_state(&b).touch,
            Some(lotus_input::router::TouchPoint { x: 20, y: 20 }),
            "touch landed on B"
        );
        cx.update(|_, cx| touch_at(&view, cx, &b, Some((21, 21))));
        cx.run_until_parked();
        assert_eq!(
            trace.guest_state(&b).touch,
            Some(lotus_input::router::TouchPoint { x: 21, y: 21 }),
            "unmoved drag updates coordinates"
        );
        assert_eq!(trace.guest_state(&a).touch, None, "A stays released");
        assert_eq!(
            trace.pointer_events()[before..]
                .iter()
                .map(|event| (event.target.clone(), event.touch))
                .collect::<Vec<_>>(),
            [
                (Some(a.clone()), None),
                (
                    Some(a.clone()),
                    Some(lotus_input::router::TouchPoint { x: 10, y: 10 })
                ),
                (Some(b.clone()), None),
                (
                    Some(b.clone()),
                    Some(lotus_input::router::TouchPoint { x: 20, y: 20 })
                ),
                (
                    Some(b.clone()),
                    Some(lotus_input::router::TouchPoint { x: 21, y: 21 })
                ),
            ],
            "A target/contact, then B with no contact, then B contact, then the moved contact"
        );
    }

    /// D6: `ctrl-shift-q` reaches the Quit handler only when installed in
    /// shared-host mode. Quit itself (`cx.quit()`) is a no-op on the test
    /// platform, so observe the handler's `release_input` prologue: a held
    /// guest key is released exactly when the chord dispatches.
    #[test]
    fn shared_host_quit_chord_quits_only_in_shared_mode() {
        // Detached harness: Quit is enabled only with a controller.
        // Seed so a poll syncs the descriptors with the controller set.
        let (view, cx, _detached) = detached_harness();
        seed(&view, cx);
        cx.update(|window, cx| focus_console(&view, window, cx, "a"));
        cx.simulate_keystrokes("z");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| held_keys_of(&view, cx)).contains("z"),
            "z held before the chord"
        );
        cx.simulate_keystrokes("ctrl-shift-q");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| held_keys_of(&view, cx)).contains("z"),
            "ctrl-shift-q does nothing outside shared-host mode"
        );
        cx.update(|_, cx| {
            let registry = registry_of(&view, cx);
            install(&registry, cx, true).expect("shared-host keymap installs");
        });
        cx.simulate_keystrokes("ctrl-shift-q");
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| held_keys_of(&view, cx)).is_empty(),
            "ctrl-shift-q dispatches Quit in shared-host mode (input released)"
        );
    }

    const GENERATED_START: &str = "<!-- generated:start -->";
    const GENERATED_END: &str = "<!-- generated:end -->";

    /// Render help rows as sectioned markdown tables for `docs/keymap.md`.
    fn render_help_markdown(rows: &[super::HelpRow]) -> String {
        let mut out = String::new();
        let mut section = "";
        for row in rows {
            if row.section != section {
                section = row.section;
                out.push_str(&format!(
                    "## {section}\n\n| Chord | Action |\n| --- | --- |\n"
                ));
            }
            out.push_str(&format!(
                "| `{}` | {} |\n",
                row.chord,
                row.label.replace('|', "\\|")
            ));
        }
        out
    }

    /// R9: `docs/keymap.md`'s generated tables match `help_rows`. The
    /// Windows-only debug commands change the row set, so the golden is
    /// maintained on non-Windows; regenerate with `UPDATE_GOLDENS=1`.
    #[cfg(not(windows))]
    #[test]
    fn generated_keymap_doc_matches() {
        let (view, cx) = harness();
        let rows = cx.update(|_, cx| {
            let registry = registry_of(&view, cx);
            super::help_rows(&registry, cx)
        });
        assert!(
            rows.iter().any(|row| row.chord == "escape"),
            "help rows include the console escape refocus"
        );
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/keymap.md");
        let current = std::fs::read_to_string(&path).expect("docs/keymap.md exists");
        let start = current
            .find(GENERATED_START)
            .expect("generated:start marker")
            + GENERATED_START.len();
        let end = current.find(GENERATED_END).expect("generated:end marker");
        let expected = format!(
            "{}\n{}{}",
            &current[..start],
            render_help_markdown(&rows),
            &current[end..]
        );
        if std::env::var_os("UPDATE_GOLDENS").is_some() {
            std::fs::write(&path, &expected).expect("regenerate docs/keymap.md");
            return;
        }
        assert_eq!(
            current, expected,
            "docs/keymap.md is stale; regenerate with UPDATE_GOLDENS=1"
        );
    }
}
