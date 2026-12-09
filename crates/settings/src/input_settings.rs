//! `lotus.input.*` descriptors: the per-session input layout (lotus#63).

use serde_json::{json, Value};

use crate::{Apply, Availability, Descriptor, Group, Kind, Owner, Scopes};

/// Bindings an action may hold; the editor offers a few per device, so this only bounds
/// stored values.
const MAX_BINDINGS: usize = 8;

fn float(min: f64, max: f64) -> Kind {
    Kind::Float {
        min: Some(min),
        max: Some(max),
    }
}

/// One `lotus.input.*` descriptor: it belongs to the input layout, not to a worker.
fn input_setting(
    key: String,
    subgroup: &'static str,
    label: String,
    description: &str,
    kind: Kind,
    default: Value,
    keywords: &[&'static str],
) -> Descriptor {
    Descriptor {
        key,
        owner: Owner::Input,
        group: Group::Controls,
        subgroup,
        label,
        description: description.to_string(),
        kind,
        default,
        scopes: Scopes::ALL,
        apply: Apply::Routing,
        availability: Availability::Available,
        sources: vec!["lotus_input::layout".to_string()],
        keywords: keywords.to_vec(),
    }
}

/// `lotus.input.*` (lotus#63): layered at every scope like worker settings, read by
/// `lotus_input::layout` through `lotus_session::settings_store`. Defaults are the builtin
/// `default` preset with no overrides and Azahar's stick and trigger defaults.
pub(crate) fn descriptors() -> Vec<Descriptor> {
    let mut list = preset_descriptors();
    list.extend(binding_descriptors());
    list.extend(stick_descriptors());
    list.push(threshold_descriptor());
    list
}

fn preset_descriptors() -> Vec<Descriptor> {
    vec![input_setting(
        "lotus.input.preset".into(),
        "Layout",
        "Input preset".into(),
        "Named layout the bindings start from: a builtin (default, xbox-labels) or a saved \
         preset. A missing preset falls back to default.",
        Kind::String {
            max_len: 32,
            choices: None,
            nullable: true,
            exact_len: None,
            hex: false,
        },
        Value::Null,
        &["preset", "layout", "mapping"],
    )]
}

fn binding_descriptors() -> Vec<Descriptor> {
    let mut list = Vec::new();
    for action in lotus_input::layout::Action::ALL {
        let id = action.id();
        list.push(input_setting(
            format!("lotus.input.bind.{id}"),
            "Bindings",
            format!("Bind {id}"),
            "Replaces the preset's bindings for this 3DS input; an empty list unbinds it, \
             null keeps the preset's.",
            Kind::Bindings { max: MAX_BINDINGS },
            Value::Null,
            &["binding", "button", "key", "mapping"],
        ));
    }
    list
}

fn stick_descriptors() -> Vec<Descriptor> {
    let mut list = Vec::new();
    for (stick, name) in [("circle_pad", "Circle Pad"), ("c_stick", "C-stick")] {
        list.push(input_setting(
            format!("lotus.input.{stick}.deadzone"),
            "Sticks",
            format!("{name} dead zone"),
            "Radial dead zone with Azahar's rescaling, on top of the controller driver's; \
             Azahar's range is 0 to 0.99 and its default 0 (sdl_impl.cpp).",
            float(0.0, 0.99),
            json!(0.0),
            &["deadzone", "stick", "drift"],
        ));
        list.push(input_setting(
            format!("lotus.input.{stick}.sensitivity"),
            "Sticks",
            format!("{name} sensitivity"),
            "Scale after the dead zone, clamped to full deflection. At 2, half travel \
             reaches full deflection.",
            float(0.1, 2.0),
            json!(1.0),
            &["sensitivity", "stick"],
        ));
        list.push(input_setting(
            format!("lotus.input.{stick}.invert_y"),
            "Sticks",
            format!("Invert {name} Y"),
            "Flip the vertical axis.",
            Kind::Boolean,
            json!(false),
            &["invert", "stick"],
        ));
    }
    list
}

fn threshold_descriptor() -> Descriptor {
    input_setting(
        "lotus.input.threshold".into(),
        "Sticks",
        "Axis press threshold".into(),
        "Travel at which an axis bound to a button presses it (triggers, stick-to-D-pad). \
         Azahar uses 0.5 for ZL/ZR; its range is open (0, 1) (sdl_impl.cpp).",
        float(0.01, 0.99),
        json!(0.5),
        &["trigger", "threshold", "axis"],
    )
}
