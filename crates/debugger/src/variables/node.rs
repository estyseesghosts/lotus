//! JSON rendering of an lvalue by DWARF shape: the `node` traversal and its
//! per-shape pieces. Node budgets are charged here; type-shape budgets live
//! in `dwarf`.

use gimli::UnitOffset;
use serde_json::{json, Value};

use super::dwarf::{Missing, Place, Shape, Ty, MAX_ELEMENTS, MAX_MEMBERS, MAX_NODES, MAX_STRING};
use super::location::{le, Boxed, Cx, Lvalue};
use super::materialize::float;
use super::variable_inspector::Memory;

/// Rendering context threaded through the per-shape pieces.
struct NodeCtx<'x> {
    out: &'x mut Value,
    place: &'x Place,
    via: bool,
}

pub(super) fn node<'a, 's, 'm, M>(
    cx: &'a mut Cx<'s, 'm, M>,
    value: Lvalue,
    depth: u32,
) -> Boxed<'a, Value>
where
    M: 'a + Memory,
{
    Box::pin(async move {
        cx.nodes += 1;
        let mut out = json!({"name": value.name, "type": cx.debug.type_name(&value.ty)});
        if cx.nodes > MAX_NODES {
            Missing::Truncated(format!("node budget of {MAX_NODES} reached")).write(&mut out);
            return out;
        }
        let place = match value.place {
            Ok(place) => place,
            Err(missing) => {
                missing.write(&mut out);
                return out;
            }
        };
        if let Place::Memory(address) = place {
            out["address"] = address.into();
        }
        let shape = match cx.debug.shape(&value.ty) {
            Ok(shape) => shape,
            Err(error) => {
                Missing::Unsupported(error.to_string()).write(&mut out);
                return out;
            }
        };
        let mut ctx = NodeCtx {
            out: &mut out,
            place: &place,
            via: value.via_pointer,
        };
        if let Some((start, size)) = value.bits {
            bits_node(cx, &mut ctx, start, size, &shape).await;
            return out;
        }
        match shape {
            Shape::Void => Missing::Unsupported("void has no value".into()).write(&mut out),
            Shape::Unknown(reason) => Missing::Unsupported(reason).write(&mut out),
            Shape::Function => {
                out["kind"] = "function".into();
                out["state"] = "ok".into();
            }
            Shape::Base { encoding, size } => {
                if base_node(cx, &mut ctx, encoding, size).await {
                    return out;
                }
            }
            Shape::Enum { size, unit, offset } => {
                if enum_node(cx, &mut ctx, size, unit, offset).await {
                    return out;
                }
            }
            Shape::Pointer { target, reference } => {
                if pointer_node(cx, &mut ctx, target, reference, depth).await {
                    return out;
                }
            }
            Shape::Composite { .. } => {
                if composite_node(cx, &mut ctx, shape, depth).await {
                    return out;
                }
            }
            Shape::Array { element, count } => {
                if array_node(cx, &mut ctx, element, count, depth).await {
                    return out;
                }
            }
        }
        if !value.location.is_null() {
            out["location"] = value.location;
        }
        out
    })
}

/// Bit-field extraction for a value with a known bit range: loads the
/// covering bytes and decodes by signedness. Writes into `out`. Never
/// panics; a failed load records the missing reason in `out`.
async fn bits_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    start: u64,
    size: u64,
    shape: &Shape,
) {
    ctx.out["bits"] = json!({"offset": start, "size": size});
    let first = start / 8;
    let last = (start + size.max(1) - 1) / 8;
    match cx
        .load(&ctx.place.offset(first), last - first + 1, ctx.via)
        .await
    {
        Ok(bytes) => {
            let raw = le(&bytes) >> (start % 8);
            let mask = if size >= 64 {
                u64::MAX
            } else {
                (1u64 << size) - 1
            };
            let raw = raw & mask;
            let signed = matches!(
                shape,
                Shape::Base {
                    encoding: gimli::DW_ATE_signed | gimli::DW_ATE_signed_char,
                    ..
                }
            ) || matches!(shape, Shape::Enum { .. });
            ctx.out["value"] = if signed && size > 0 && size < 64 && raw >> (size - 1) & 1 == 1 {
                json!((raw | !mask) as i64)
            } else if matches!(
                shape,
                Shape::Base {
                    encoding: gimli::DW_ATE_boolean,
                    ..
                }
            ) {
                json!(raw != 0)
            } else {
                json!(raw)
            };
            ctx.out["state"] = "ok".into();
        }
        Err(missing) => missing.write(ctx.out),
    }
}

/// Base-type value: loads `size` bytes and decodes by DWARF
/// encoding. Returns true when the node is finished and the
/// location epilogue must be skipped. Never panics.
async fn base_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    encoding: gimli::DwAte,
    size: u64,
) -> bool {
    match cx.load(ctx.place, size, ctx.via).await {
        Ok(bytes) => {
            let raw = le(&bytes);
            let signed = |raw: u64| {
                let shift = 64 - 8 * size.clamp(1, 8);
                ((raw << shift) as i64) >> shift
            };
            let decoded = match (encoding, size) {
                (gimli::DW_ATE_boolean, _) => json!(raw != 0),
                (gimli::DW_ATE_signed | gimli::DW_ATE_signed_char, 1..=8) => {
                    json!(signed(raw))
                }
                (
                    gimli::DW_ATE_unsigned
                    | gimli::DW_ATE_unsigned_char
                    | gimli::DW_ATE_UTF
                    | gimli::DW_ATE_address,
                    1..=8,
                ) => json!(raw),
                (gimli::DW_ATE_float, 4) => float(f64::from(f32::from_bits(raw as u32))),
                (gimli::DW_ATE_float, 8) => float(f64::from_bits(raw)),
                _ => {
                    Missing::Unsupported(format!("base type {encoding} of {size} bytes"))
                        .write(ctx.out);
                    return true;
                }
            };
            if matches!(
                encoding,
                gimli::DW_ATE_signed_char | gimli::DW_ATE_unsigned_char
            ) && size == 1
            {
                let byte = raw as u8;
                ctx.out["char"] = std::ascii::escape_default(byte).to_string().into();
            }
            ctx.out["value"] = decoded;
            ctx.out["state"] = "ok".into();
        }
        Err(missing) => missing.write(ctx.out),
    }
    false
}

/// Enumeration value: loads the raw value and resolves the
/// enumerator name when one matches. Returns true when the
/// node is finished. Never panics.
async fn enum_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    size: u64,
    unit: usize,
    offset: UnitOffset,
) -> bool {
    match cx.load(ctx.place, size, ctx.via).await {
        Ok(bytes) => {
            let raw = le(&bytes);
            let shift = 64 - 8 * size.clamp(1, 8);
            let signed = ((raw << shift) as i64) >> shift;
            let name = cx
                .debug
                .enumerator(unit, offset, signed)
                .ok()
                .flatten()
                .or_else(|| cx.debug.enumerator(unit, offset, raw as i64).ok().flatten());
            ctx.out["raw"] = json!(signed);
            ctx.out["value"] = name.map_or(json!(signed), Value::from);
            ctx.out["state"] = "ok".into();
        }
        Err(missing) => missing.write(ctx.out),
    }
    false
}

/// Pointer or reference value: loads the address, resolves any
/// symbol, follows character arrays as strings, and expands the
/// target one level unless depth or a cycle stops it. Returns
/// true when the node is finished. Never panics.
async fn pointer_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    target: Ty,
    reference: bool,
    depth: u32,
) -> bool {
    let address = match cx.load(ctx.place, 4, ctx.via).await {
        Ok(bytes) => le(&bytes) as u32,
        Err(missing) => {
            missing.write(ctx.out);
            return true;
        }
    };
    ctx.out["value"] = format!("0x{address:08x}").into();
    ctx.out["points_to"] = address.into();
    ctx.out["state"] = "ok".into();
    if let Some((symbol, offset)) = cx.symbols.symbol_at(address) {
        ctx.out["symbol"] = if offset == 0 {
            symbol.to_string()
        } else {
            format!("{symbol}+{offset:#x}")
        }
        .into();
    }
    if address == 0 {
        ctx.out["null"] = true.into();
        return true;
    }
    let target_shape = cx.debug.shape(&target).ok();
    if matches!(target_shape, Some(Shape::Void | Shape::Function) | None) {
        return true;
    }
    if cx.is_char(&target) {
        match cx.string(address).await {
            Ok(text) => ctx.out["string"] = text.into(),
            Err(missing) => {
                let mut error = json!({});
                missing.write(&mut error);
                ctx.out["string_error"] = error;
            }
        }
    }
    if depth == 0 {
        ctx.out["truncated"] = true.into();
        return true;
    }
    let key = (address, target.clone());
    let child = if cx.path.contains(&key) {
        json!({"name": "*", "type": cx.debug.type_name(&target), "address": address,
                   "state": "cycle", "reason": "already expanded on this path"})
    } else {
        cx.path.insert(key.clone());
        let child = node(
            cx,
            Lvalue {
                name: "*".into(),
                ty: target,
                place: Ok(Place::Memory(address)),
                location: Value::Null,
                via_pointer: true,
                bits: None,
            },
            depth - 1,
        )
        .await;
        cx.path.remove(&key);
        child
    };
    if reference {
        ctx.out["kind"] = "reference".into();
    }
    ctx.out["children"] = json!([child]);
    false
}

/// Structure, class or union value: expands members within the
/// member budget. Returns true when the node is finished.
/// Never panics.
async fn composite_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    shape: Shape,
    depth: u32,
) -> bool {
    match shape {
        Shape::Composite {
            kind,
            size,
            unit,
            offset,
        } => {
            ctx.out["kind"] = kind.into();
            if size.is_none() {
                Missing::Unsupported(
                    "incomplete type: the ELF declares it without a definition".into(),
                )
                .write(ctx.out);
                return true;
            }
            ctx.out["state"] = "ok".into();
            if depth == 0 {
                ctx.out["truncated"] = true.into();
                return true;
            }
            let members = match cx.debug.members(unit, offset, kind == "union") {
                Ok(members) => members,
                Err(error) => {
                    Missing::Unsupported(error.to_string()).write(ctx.out);
                    return true;
                }
            };
            if members.len() > MAX_MEMBERS {
                ctx.out["truncated"] = true.into();
            }
            let mut children = Vec::new();
            for member in members.into_iter().take(MAX_MEMBERS) {
                let place = match &member.offset {
                    Ok(offset) => Ok(ctx.place.offset(*offset)),
                    Err(reason) => Err(Missing::Unsupported(reason.clone())),
                };
                children.push(
                    node(
                        cx,
                        Lvalue {
                            name: member.name,
                            ty: member.ty,
                            place,
                            location: Value::Null,
                            via_pointer: ctx.via,
                            bits: member.bits,
                        },
                        depth - 1,
                    )
                    .await,
                );
            }
            ctx.out["children"] = children.into();
            false
        }
        _ => false,
    }
}

/// Array value: character arrays read as strings; other arrays
/// expand elements within the element budget. Returns true when
/// the node is finished. Never panics.
async fn array_node<'s, 'm, M: Memory>(
    cx: &mut Cx<'s, 'm, M>,
    ctx: &mut NodeCtx<'_>,
    element: Ty,
    count: Option<u64>,
    depth: u32,
) -> bool {
    ctx.out["kind"] = "array".into();
    ctx.out["count"] = count.into();
    ctx.out["state"] = "ok".into();
    let element_size = cx.debug.size_of(&element).ok().flatten();
    if cx.is_char(&element) {
        let length = count.unwrap_or(0).min(MAX_STRING as u64);
        if let Ok(bytes) = cx.load(ctx.place, length, ctx.via).await {
            let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
            ctx.out["string"] = String::from_utf8_lossy(&bytes[..end]).into_owned().into();
        }
    }
    if depth == 0 {
        ctx.out["truncated"] = true.into();
        return true;
    }
    let Some(element_size) = element_size else {
        Missing::Unsupported("array element without a size".into()).write(ctx.out);
        return true;
    };
    let shown = count.unwrap_or(0).min(MAX_ELEMENTS);
    if count.is_some_and(|count| count > shown) {
        ctx.out["truncated"] = true.into();
    }
    let mut children = Vec::new();
    for index in 0..shown {
        children.push(
            node(
                cx,
                Lvalue {
                    name: format!("[{index}]"),
                    ty: element.clone(),
                    place: Ok(ctx.place.offset(index * element_size)),
                    location: Value::Null,
                    via_pointer: ctx.via,
                    bits: None,
                },
                depth - 1,
            )
            .await,
        );
    }
    ctx.out["children"] = children.into();
    false
}
