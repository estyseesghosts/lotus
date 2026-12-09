//! Result materialization: frame variables, unwinding, named/expression
//! lvalues and the JSON value built from the DWARF type.

use std::io;

use gimli::UnitOffset;
use serde_json::{json, Value};

use super::dwarf::{other, Concrete, Debug, Missing, Place, Shape, Ty, Virtual, MAX_FRAMES};
use super::expression::{invalid, Expr};
use super::location::{le, register_name, Boxed, Cx, Found, Lvalue};
use super::variable_inspector::{Memory, Registers};
use crate::symbols::{RegisterRule, UnwindRow};

/// The address of an lvalue that lives in memory.
fn address_of(base: Lvalue) -> io::Result<Lvalue> {
    if base.bits.is_some() {
        return Err(invalid("a bit-field has no address"));
    }
    let address = match &base.place {
        Ok(Place::Memory(address)) => *address,
        Ok(Place::Bytes { .. }) => return Err(invalid(format!("{} is not in memory", base.name))),
        Err(_) => return Err(invalid(format!("{} has no location here", base.name))),
    };
    Ok(Lvalue {
        name: format!("&{}", base.name),
        ty: Ty::Pointer(Box::new(base.ty)),
        place: Ok(Place::known(address.to_le_bytes().to_vec())),
        location: json!({"kind": "computed"}),
        via_pointer: false,
        bits: None,
    })
}

fn register_rule(row: &UnwindRow, register: u16) -> Option<RegisterRule> {
    row.rules
        .iter()
        .find(|entry| entry.register == register)
        .map(|entry| entry.rule)
}

/// The caller's return address from the row's column rule and recovered core.
fn return_address(
    row: &UnwindRow,
    current: &Concrete,
    core: &[Option<u32>],
) -> Result<u32, String> {
    let address = match register_rule(row, row.return_address) {
        None | Some(RegisterRule::SameValue) => current
            .registers
            .core
            .get(usize::from(row.return_address))
            .copied()
            .flatten(),
        Some(RegisterRule::Undefined) => {
            return Err("outermost frame: the return address is undefined".into())
        }
        Some(_) => core.get(usize::from(row.return_address)).copied().flatten(),
    };
    let Some(address) = address else {
        return Err("the return address is unavailable".into());
    };
    if address & !1 == 0 {
        return Err("the return address is 0".into());
    }
    Ok(address)
}

pub(super) fn float(value: f64) -> Value {
    if value.is_finite() {
        json!(value)
    } else {
        json!(value.to_string())
    }
}

impl Debug {
    /// Parameters, then locals from the innermost block outward. Variables of the
    /// abstract instance that the inlined or concrete copy omits are included as
    /// optimized out, as gdb's `inherit_abstract_dies` does.
    pub(super) fn frame_variables(&self, frame: &Virtual) -> io::Result<Vec<Found>> {
        let mut parameters = Vec::new();
        let mut locals = Vec::new();
        for (depth, scope) in frame.scopes.iter().enumerate().rev() {
            let mut seen_origins = Vec::new();
            let mut here = Vec::new();
            for offset in &scope.vars {
                let entry = self.entry(frame.unit, *offset)?;
                if let Some(origin) = entry
                    .attr_value(gimli::DW_AT_abstract_origin)
                    .and_then(|v| self.reference(frame.unit, v))
                {
                    seen_origins.push(origin);
                }
                here.push(Found {
                    unit: frame.unit,
                    offset: *offset,
                    inherited: false,
                    parameter: entry.tag() == gimli::DW_TAG_formal_parameter,
                });
            }
            let scope_entry = self.entry(frame.unit, scope.offset)?;
            if let Some((unit, origin)) = scope_entry
                .attr_value(gimli::DW_AT_abstract_origin)
                .and_then(|v| self.reference(frame.unit, v))
            {
                for child in self.children(unit, origin)? {
                    let entry = self.entry(unit, child)?;
                    let tag = entry.tag();
                    if (tag == gimli::DW_TAG_variable || tag == gimli::DW_TAG_formal_parameter)
                        && !seen_origins.contains(&(unit, child))
                    {
                        here.push(Found {
                            unit,
                            offset: child,
                            inherited: true,
                            parameter: tag == gimli::DW_TAG_formal_parameter,
                        });
                    }
                }
            }
            for found in here {
                if depth == 0 && found.parameter {
                    parameters.push(found);
                } else {
                    locals.push(found);
                }
            }
        }
        // Keep each scope's declaration order for parameters.
        parameters.sort_by_key(|f| f.offset.0);
        parameters.extend(locals);
        Ok(parameters)
    }

    /// Globals named `name` (or `ns::name`), preferring the definition in `unit`.
    fn global(&self, unit: usize, name: &str) -> io::Result<Option<(usize, UnitOffset)>> {
        let order = std::iter::once(unit).chain((0..self.units.len()).filter(|u| *u != unit));
        for candidate in order {
            let mut cursor = self.units[candidate].entries();
            let mut namespaces: Vec<(isize, String)> = Vec::new();
            while let Some(entry) = cursor.next_dfs().map_err(other)? {
                let depth = entry.depth();
                while namespaces.last().is_some_and(|(d, _)| *d >= depth) {
                    namespaces.pop();
                }
                let tag = entry.tag();
                let offset = entry.offset();
                let has_children = entry.has_children();
                let located = entry.attr_value(gimli::DW_AT_location).is_some()
                    || entry.attr_value(gimli::DW_AT_const_value).is_some();
                let top = depth == 1 || namespaces.last().is_some_and(|(d, _)| *d == depth - 1);
                if tag == gimli::DW_TAG_namespace && has_children {
                    let label = self
                        .name(candidate, offset)?
                        .unwrap_or_else(|| "(anonymous namespace)".into());
                    namespaces.push((depth, label));
                    continue;
                }
                if tag != gimli::DW_TAG_variable || !located || !top {
                    continue;
                }
                let Some(simple) = self.name(candidate, offset)? else {
                    continue;
                };
                let qualified = namespaces
                    .iter()
                    .map(|(_, n)| n.as_str())
                    .chain(std::iter::once(simple.as_str()))
                    .collect::<Vec<_>>()
                    .join("::");
                if qualified == name || (!name.contains("::") && simple == name) {
                    return Ok(Some((candidate, offset)));
                }
            }
        }
        Ok(None)
    }
}

impl<M: Memory> Cx<'_, '_, M> {
    /// Recover r0-r15 of the caller frame from the CFA rules. Returns the
    /// recovered core registers. Never panics; unreadable words stay .
    async fn recover_core(
        &mut self,
        row: &UnwindRow,
        current: &Concrete,
        cfa: u32,
    ) -> [Option<u32>; 16] {
        let rule = |register: u16| {
            row.rules
                .iter()
                .find(|entry| entry.register == register)
                .map(|entry| entry.rule)
        };
        let mut core = [None; 16];
        for (index, slot) in core.iter_mut().enumerate() {
            let register = index as u16;
            *slot = match rule(register) {
                Some(RegisterRule::Offset(offset)) => {
                    self.reads.word((i64::from(cfa) + offset) as u32).await.ok()
                }
                Some(RegisterRule::ValOffset(offset)) => Some((i64::from(cfa) + offset) as u32),
                Some(RegisterRule::Register(other)) => current
                    .registers
                    .core
                    .get(usize::from(other))
                    .copied()
                    .flatten(),
                Some(RegisterRule::SameValue) => current.registers.core[index],
                Some(RegisterRule::Undefined | RegisterRule::Unsupported) => None,
                None if (4..=11).contains(&index) => current.registers.core[index],
                None => None,
            };
        }
        core
    }

    pub(super) async fn unwind(&mut self, registers: Registers, thumb: bool) -> String {
        let Some(pc) = registers.core[15] else {
            return "the worker reported no PC".into();
        };
        self.frames.push(Concrete {
            pc: pc & !1,
            thumb,
            registers,
            cfa: None,
            caller: false,
        });
        loop {
            if self.frames.len() >= MAX_FRAMES {
                return format!("stopped after {MAX_FRAMES} frames");
            }
            if let Err(message) = self.unwind_step().await {
                return message;
            }
        }
    }

    /// Recover one caller frame; an error is the message that stops the walk.
    async fn unwind_step(&mut self) -> Result<(), String> {
        let current = self.frames.last().expect("unwind pushed a frame").clone();
        let row = match self.symbols.unwind_row(current.lookup()) {
            Ok(Some(row)) => row,
            Ok(None) => {
                return Err(format!(
                    "no call-frame information covers 0x{:08x}",
                    current.pc
                ))
            }
            Err(error) => return Err(error.to_string()),
        };
        let cfa = self.frame_cfa(&row, &current)?;
        let mut core = self.recover_core(&row, &current, cfa).await;
        let return_address = return_address(&row, &current, &core)?;
        if current.caller && current.registers.core[13].is_some_and(|sp| cfa < sp) {
            return Err(format!("the CFA 0x{cfa:08x} does not move up the stack"));
        }
        core[13] = Some(cfa);
        core[14] = None;
        core[15] = Some(return_address & !1);
        let vfp = self.recover_vfp(&row, &current, cfa).await;
        self.frames.push(Concrete {
            pc: return_address & !1,
            thumb: return_address & 1 == 1,
            registers: Registers { core, vfp },
            cfa: None,
            caller: true,
        });
        Ok(())
    }

    /// This frame's CFA from the row's register rule, recorded on the frame.
    fn frame_cfa(&mut self, row: &UnwindRow, current: &Concrete) -> Result<u32, String> {
        let Some(base) = current
            .registers
            .core
            .get(usize::from(row.cfa_register))
            .copied()
            .flatten()
        else {
            return Err(format!(
                "the CFA register {} is unavailable",
                register_name(row.cfa_register)
            ));
        };
        let cfa = (i64::from(base) + row.cfa_offset) as u32;
        self.frames
            .last_mut()
            .expect("just read from this slot")
            .cfa = Some(cfa);
        Ok(cfa)
    }

    /// Callee-saved d8-d15 (DWARF 264-271) for the caller.
    async fn recover_vfp(
        &mut self,
        row: &UnwindRow,
        current: &Concrete,
        cfa: u32,
    ) -> Vec<Option<u32>> {
        let mut vfp = vec![None; current.registers.vfp.len()];
        for word in 16..32.min(vfp.len()) {
            // d8-d15 (DWARF 264-271) are callee-saved.
            let d = 256 + (word / 2) as u16;
            vfp[word] = match register_rule(row, d) {
                Some(RegisterRule::Offset(offset)) => {
                    let at = (i64::from(cfa) + offset) as u32 + (word as u32 % 2) * 4;
                    self.reads.word(at).await.ok()
                }
                Some(
                    RegisterRule::Undefined
                    | RegisterRule::Unsupported
                    | RegisterRule::ValOffset(_),
                ) => None,
                _ => current.registers.vfp[word],
            };
        }
        vfp
    }

    pub(super) async fn variable(&mut self, frame: &Virtual, found: &Found, depth: u32) -> Value {
        let lvalue = self
            .lvalue(frame.concrete, Some(frame.subprogram), found)
            .await;
        let mut node = super::node::node(self, lvalue, depth).await;
        node["kind"] = if found.parameter {
            "parameter"
        } else {
            "local"
        }
        .into();
        node
    }

    async fn lvalue(
        &mut self,
        concrete: usize,
        subprogram: Option<UnitOffset>,
        found: &Found,
    ) -> Lvalue {
        let name = self
            .debug
            .name(found.unit, found.offset)
            .ok()
            .flatten()
            .unwrap_or_else(|| "<anonymous>".into());
        let ty = self
            .debug
            .type_of(found.unit, found.offset)
            .unwrap_or(Ty::Void);
        let size = self.debug.size_of(&ty).ok().flatten();
        let (place, location) = self.locate(concrete, subprogram, found, size).await;
        Lvalue {
            name,
            ty,
            place,
            location,
            via_pointer: false,
            bits: None,
        }
    }

    pub(super) async fn named(&mut self, frame: &Virtual, name: &str) -> io::Result<Lvalue> {
        if !name.contains("::") {
            // Locals from the innermost block outward shadow parameters.
            let (parameters, locals): (Vec<_>, Vec<_>) = self
                .debug
                .frame_variables(frame)?
                .into_iter()
                .partition(|found| found.parameter);
            for found in locals.into_iter().chain(parameters) {
                if self.debug.name(found.unit, found.offset)?.as_deref() == Some(name) {
                    return Ok(self
                        .lvalue(frame.concrete, Some(frame.subprogram), &found)
                        .await);
                }
            }
        }
        match self.debug.global(frame.unit, name)? {
            Some((unit, offset)) => {
                let found = Found {
                    unit,
                    offset,
                    inherited: false,
                    parameter: false,
                };
                let mut value = self.lvalue(frame.concrete, None, &found).await;
                value.location["scope"] = "global".into();
                Ok(value)
            }
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no variable {name} is in scope or global"),
            )),
        }
    }

    pub(super) fn expression<'a>(
        &'a mut self,
        frame: &'a Virtual,
        expr: &'a Expr,
    ) -> Boxed<'a, io::Result<Lvalue>>
    where
        M: 'a,
    {
        Box::pin(async move {
            Ok(match expr {
                Expr::Name(name) => self.named(frame, name).await?,
                Expr::Member(base, member) => {
                    let base = self.expression(frame, base).await?;
                    self.member(base, member)?
                }
                Expr::Arrow(base, member) => {
                    let base = self.expression(frame, base).await?;
                    let target = self.deref(base, &format!("->{member}")).await?;
                    self.member(target, member)?
                }
                Expr::Deref(base) => {
                    let base = self.expression(frame, base).await?;
                    self.deref(base, "*").await?
                }
                Expr::Index(base, index) => {
                    let base = self.expression(frame, base).await?;
                    self.index(base, *index).await?
                }
                Expr::AddressOf(base) => {
                    let base = self.expression(frame, base).await?;
                    address_of(base)?
                }
            })
        })
    }

    /// Index a base through an array (offset in place) or a pointer (deref first).
    async fn index(&mut self, base: Lvalue, index: u64) -> io::Result<Lvalue> {
        let name = format!("{}[{index}]", base.name);
        match self.debug.shape(&base.ty)? {
            Shape::Array { element, count } => {
                if count.is_some_and(|count| index >= count) {
                    return Err(invalid(format!(
                        "index {index} is outside {}",
                        self.debug.type_name(&base.ty)
                    )));
                }
                let size = self
                    .debug
                    .size_of(&element)?
                    .ok_or_else(|| invalid("element without a size"))?;
                Ok(Lvalue {
                    name,
                    ty: element,
                    place: base.place.map(|p| p.offset(index * size)),
                    location: Value::Null,
                    via_pointer: base.via_pointer,
                    bits: None,
                })
            }
            Shape::Pointer { target, .. } => {
                let size = self
                    .debug
                    .size_of(&target)?
                    .ok_or_else(|| invalid("pointee without a size"))?;
                let mut target = self.deref(base, "[]").await?;
                target.name = name;
                target.place = target.place.map(|p| p.offset(index * size));
                Ok(target)
            }
            _ => Err(invalid(format!("{} is not an array or pointer", base.name))),
        }
    }

    fn member(&self, base: Lvalue, member: &str) -> io::Result<Lvalue> {
        let Shape::Composite {
            kind, unit, offset, ..
        } = self.debug.shape(&base.ty)?
        else {
            return Err(invalid(format!(
                "{} is not a struct, class or union",
                base.name
            )));
        };
        let found = self
            .debug
            .members(unit, offset, kind == "union")?
            .into_iter()
            .find(|m| m.name == member)
            .ok_or_else(|| {
                invalid(format!(
                    "{} has no member {member}",
                    self.debug.type_name(&base.ty)
                ))
            })?;
        let place = match (&found.offset, base.place) {
            (Ok(by), Ok(place)) => Ok(place.offset(*by)),
            (Err(reason), _) => Err(Missing::Unsupported(reason.clone())),
            (_, Err(missing)) => Err(missing),
        };
        Ok(Lvalue {
            name: format!("{}.{member}", base.name),
            ty: found.ty,
            place,
            location: Value::Null,
            via_pointer: base.via_pointer,
            bits: found.bits,
        })
    }

    async fn deref(&mut self, base: Lvalue, how: &str) -> io::Result<Lvalue> {
        let Shape::Pointer { target, .. } = self.debug.shape(&base.ty)? else {
            return Err(invalid(format!("{} is not a pointer", base.name)));
        };
        if matches!(self.debug.shape(&target)?, Shape::Void | Shape::Function) {
            return Err(invalid(format!(
                "{} points to {}",
                base.name,
                self.debug.type_name(&target)
            )));
        }
        let place = match base.place {
            Ok(place) => place,
            Err(missing) => {
                let mut out = json!({});
                missing.write(&mut out);
                return Err(invalid(format!(
                    "{}: {}",
                    base.name,
                    out["reason"].as_str().unwrap_or("")
                )));
            }
        };
        let address = match self.load(&place, 4, base.via_pointer).await {
            Ok(bytes) => le(&bytes) as u32,
            Err(missing) => {
                let mut out = json!({});
                missing.write(&mut out);
                return Err(invalid(format!(
                    "{}: {}",
                    base.name,
                    out["reason"].as_str().unwrap_or("")
                )));
            }
        };
        if address == 0 {
            return Err(invalid(format!("{} is a null pointer", base.name)));
        }
        Ok(Lvalue {
            name: if how == "*" {
                format!("*{}", base.name)
            } else {
                base.name
            },
            ty: target,
            place: Ok(Place::Memory(address)),
            location: Value::Null,
            via_pointer: true,
            bits: None,
        })
    }
}
