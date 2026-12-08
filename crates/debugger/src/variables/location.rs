//! Register and memory location evaluation: frame bases, DWARF
//! expressions, and bounded reads that turn an lvalue into bytes.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use gimli::{AttributeValue, UnitOffset};
use serde_json::{json, Value};

use super::dwarf::{
    Concrete, Debug, Missing, Place, Shape, Ty, MAX_ELEMENTS, MAX_ENTRY_DEPTH, MAX_MEMBERS,
    MAX_NODES, MAX_READ_BYTES, MAX_STRING, PAGE,
};
use super::materialize::float;
use super::variable_inspector::Memory;
use crate::symbols::{Reader, Symbols};

/// A boxed future returned by the recursive `Cx` traversals.
pub(super) type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) fn register_name(register: u16) -> String {
    match register {
        13 => "sp".into(),
        14 => "lr".into(),
        15 => "pc".into(),
        0..=12 => format!("r{register}"),
        64..=95 => format!("s{}", register - 64),
        256..=287 => format!("d{}", register - 256),
        _ => format!("DWARF register {register}"),
    }
}

/// The ARM DWARF register numbers of the VFP registers this host reads: `s0`-`s31` (64-95)
/// and `d0`-`d31` (256-287), per the AADWARF32 register table.
pub(crate) fn vfp_words(register: u16) -> Option<(usize, usize)> {
    match register {
        64..=95 => Some((usize::from(register - 64), 1)),
        256..=287 => Some((usize::from(register - 256) * 2, 2)),
        _ => None,
    }
}

/// Page-cached reads of the stopped guest, bounded per request.
pub(crate) struct Reads<'m, M> {
    pub(crate) memory: &'m mut M,
    pub(crate) pages: BTreeMap<u32, Result<Vec<u8>, String>>,
    pub(crate) bytes: usize,
}

pub(crate) enum Failure {
    Unreadable(String),
    Budget,
}

impl<M: Memory> Reads<'_, M> {
    pub(crate) async fn bytes(&mut self, address: u32, length: u32) -> Result<Vec<u8>, Failure> {
        let mut out = Vec::with_capacity(length as usize);
        let end = u64::from(address) + u64::from(length);
        let mut at = u64::from(address);
        while at < end {
            let page = (at as u32) & !(PAGE - 1);
            if !self.pages.contains_key(&page) {
                if self.bytes + PAGE as usize > MAX_READ_BYTES {
                    return Err(Failure::Budget);
                }
                self.bytes += PAGE as usize;
                let read = self
                    .memory
                    .read(page, PAGE)
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|data| {
                        if data.len() == PAGE as usize {
                            Ok(data)
                        } else {
                            Err("short read".into())
                        }
                    });
                self.pages.insert(page, read);
            }
            let data = match &self.pages[&page] {
                Ok(data) => data,
                Err(error) => {
                    return Err(Failure::Unreadable(format!("0x{:08x}: {error}", at as u32)))
                }
            };
            let from = (at as u32 - page) as usize;
            let take = ((end - at) as usize).min(PAGE as usize - from);
            out.extend_from_slice(&data[from..from + take]);
            at += take as u64;
        }
        Ok(out)
    }

    pub(crate) async fn word(&mut self, address: u32) -> Result<u32, Failure> {
        let bytes = self.bytes(address, 4).await?;
        Ok(u32::from_le_bytes(bytes[..4].try_into().unwrap()))
    }
}

pub(crate) fn le(bytes: &[u8]) -> u64 {
    let mut raw = [0u8; 8];
    let n = bytes.len().min(8);
    raw[..n].copy_from_slice(&bytes[..n]);
    u64::from_le_bytes(raw)
}

pub(crate) fn value_bits(value: gimli::Value) -> Result<u64, Missing> {
    match value {
        gimli::Value::F32(v) => Ok(u64::from(v.to_bits())),
        gimli::Value::F64(v) => Ok(v.to_bits()),
        value => value.to_u64(u64::MAX).map_err(Missing::from),
    }
}

pub(crate) struct Cx<'s, 'm, M> {
    pub(crate) symbols: &'s Symbols,
    pub(crate) debug: &'s Debug,
    pub(crate) reads: Reads<'m, M>,
    pub(crate) frames: Vec<Concrete>,
    pub(crate) nodes: usize,
    pub(crate) entry_depth: u32,
    pub(crate) path: HashSet<(u32, Ty)>,
}

/// A variable found by name, ready to be located.
pub(crate) struct Found {
    pub(crate) unit: usize,
    pub(crate) offset: UnitOffset,
    /// Present in the abstract instance only: the inlined copy dropped it.
    pub(crate) inherited: bool,
    pub(crate) parameter: bool,
}

/// A located value: its type and where its bytes are.
pub(crate) struct Lvalue {
    pub(crate) name: String,
    pub(crate) ty: Ty,
    pub(crate) place: Result<Place, Missing>,
    pub(crate) location: Value,
    pub(crate) via_pointer: bool,
    pub(crate) bits: Option<(u64, u64)>,
}

impl<M: Memory> Cx<'_, '_, M> {
    pub(crate) fn register(&self, frame: usize, register: u16) -> Result<u64, Missing> {
        let concrete = &self.frames[frame];
        if let Some((word, count)) = vfp_words(register) {
            let words: Option<Vec<u32>> = (word..word + count)
                .map(|i| concrete.registers.vfp.get(i).copied().flatten())
                .collect();
            return words
                .map(|words| {
                    words
                        .iter()
                        .rev()
                        .fold(0u64, |acc, w| (acc << 32) | u64::from(*w))
                })
                .ok_or_else(|| {
                    Missing::Unavailable(format!(
                        "{} is not available in this frame",
                        register_name(register)
                    ))
                });
        }
        let Some(slot) = concrete.registers.core.get(usize::from(register)) else {
            return Err(Missing::Unsupported(register_name(register)));
        };
        slot.map(u64::from).ok_or_else(|| {
            Missing::Unavailable(format!(
                "{} is not preserved across calls (AAPCS 6.1.1), and the call-frame information does not record it",
                register_name(register)
            ))
        })
    }

    pub(crate) fn register_bytes(
        &self,
        frame: usize,
        register: u16,
        size: u64,
    ) -> Result<Vec<u8>, Missing> {
        let value = self.register(frame, register)?;
        let width = vfp_words(register).map_or(4, |(_, count)| count * 4);
        let mut bytes = value.to_le_bytes()[..width].to_vec();
        bytes.truncate(size.max(1) as usize);
        Ok(bytes)
    }

    pub(crate) fn evaluate<'a>(
        &'a mut self,
        frame: usize,
        unit: usize,
        subprogram: Option<UnitOffset>,
        expression: gimli::Expression<Reader>,
    ) -> Boxed<'a, Result<Vec<gimli::Piece<Reader>>, Missing>>
    where
        M: 'a,
    {
        Box::pin(async move {
            let encoding = self.debug.units[unit].encoding();
            let mut evaluation = expression.evaluation(encoding);
            evaluation.set_max_iterations(10_000);
            let mut state = evaluation.evaluate()?;
            loop {
                state = match state {
                    gimli::EvaluationResult::Complete => return Ok(evaluation.result()),
                    gimli::EvaluationResult::RequiresMemory {
                        address,
                        size,
                        base_type,
                        ..
                    } => {
                        let address = u32::try_from(address).map_err(|_| {
                            Missing::InvalidPointer(format!("address {address:#x}"))
                        })?;
                        let bytes = match self.reads.bytes(address, u32::from(size)).await {
                            Ok(bytes) => bytes,
                            Err(Failure::Unreadable(error)) => {
                                return Err(Missing::Unavailable(error))
                            }
                            Err(Failure::Budget) => {
                                return Err(Missing::Truncated("read budget".into()))
                            }
                        };
                        let raw = le(&bytes);
                        let value = if base_type.0 == 0 {
                            gimli::Value::Generic(raw)
                        } else {
                            gimli::Value::from_u64(self.debug.value_type(unit, base_type)?, raw)?
                        };
                        evaluation.resume_with_memory(value)?
                    }
                    gimli::EvaluationResult::RequiresRegister {
                        register,
                        base_type,
                    } => {
                        let raw = self.register(frame, register.0)?;
                        let value = if base_type.0 == 0 {
                            gimli::Value::Generic(raw)
                        } else {
                            gimli::Value::from_u64(self.debug.value_type(unit, base_type)?, raw)?
                        };
                        evaluation.resume_with_register(value)?
                    }
                    gimli::EvaluationResult::RequiresFrameBase => {
                        let base = self.frame_base(frame, unit, subprogram).await?;
                        evaluation.resume_with_frame_base(base)?
                    }
                    gimli::EvaluationResult::RequiresCallFrameCfa => {
                        let cfa = self.frames[frame].cfa.ok_or_else(|| {
                            Missing::Unavailable(
                                "no call-frame information gives this frame's CFA".into(),
                            )
                        })?;
                        evaluation.resume_with_call_frame_cfa(u64::from(cfa))?
                    }
                    // 3DSX code is loaded at its link address (lotus#76): no relocation.
                    gimli::EvaluationResult::RequiresRelocatedAddress(address) => {
                        evaluation.resume_with_relocated_address(address)?
                    }
                    gimli::EvaluationResult::RequiresIndexedAddress { index, .. } => {
                        let address = self.debug.dwarf.address(&self.debug.units[unit], index)?;
                        evaluation.resume_with_indexed_address(address)?
                    }
                    // Offset 0 names the generic type (DWARF 5, 2.5.1.6, DW_OP_convert).
                    gimli::EvaluationResult::RequiresBaseType(offset) if offset.0 == 0 => {
                        evaluation.resume_with_base_type(gimli::ValueType::Generic)?
                    }
                    gimli::EvaluationResult::RequiresBaseType(offset) => {
                        evaluation.resume_with_base_type(self.debug.value_type(unit, offset)?)?
                    }
                    gimli::EvaluationResult::RequiresEntryValue(inner) => {
                        let value = self.entry_value(frame, unit, inner).await?;
                        evaluation.resume_with_entry_value(gimli::Value::Generic(value))?
                    }
                    gimli::EvaluationResult::RequiresTls(_) => {
                        return Err(Missing::Unsupported("thread-local storage".into()))
                    }
                    gimli::EvaluationResult::RequiresAtLocation(_) => {
                        return Err(Missing::Unsupported("DW_OP_call".into()))
                    }
                    gimli::EvaluationResult::RequiresParameterRef(_) => {
                        return Err(Missing::Unsupported("DW_OP_GNU_parameter_ref".into()))
                    }
                    _ => return Err(Missing::Unsupported("WebAssembly location".into())),
                };
            }
        })
    }

    pub(crate) async fn frame_base(
        &mut self,
        frame: usize,
        unit: usize,
        subprogram: Option<UnitOffset>,
    ) -> Result<u64, Missing> {
        let subprogram = subprogram
            .ok_or_else(|| Missing::Unsupported("DW_OP_fbreg outside a function".into()))?;
        let (unit, value) = self
            .debug
            .inherited(unit, subprogram, gimli::DW_AT_frame_base)?
            .ok_or_else(|| Missing::Unsupported("the function has no DW_AT_frame_base".into()))?;
        let pc = self.frames[frame].lookup();
        let Some(expression) = self.expression_at(unit, value, pc)? else {
            return Err(Missing::Unavailable("no frame base at this address".into()));
        };
        let pieces = self.evaluate(frame, unit, None, expression).await?;
        match pieces.as_slice() {
            [piece] => match &piece.location {
                gimli::Location::Register { register } => self.register(frame, register.0),
                gimli::Location::Address { address } => Ok(*address),
                gimli::Location::Value { value } => value_bits(*value),
                _ => Err(Missing::Unsupported("frame base location".into())),
            },
            _ => Err(Missing::Unsupported("frame base location".into())),
        }
    }

    /// A location attribute's expression at `pc`: an expression, or the location-list entry
    /// covering `pc` (`None` when no entry does).
    pub(crate) fn expression_at(
        &self,
        unit: usize,
        value: AttributeValue<Reader>,
        pc: u32,
    ) -> Result<Option<gimli::Expression<Reader>>, Missing> {
        if let AttributeValue::Exprloc(expression) = value {
            return Ok(Some(expression));
        }
        let Some(mut entries) = self.debug.unit_ref(unit).attr_locations(value)? else {
            return Err(Missing::Unsupported("location attribute form".into()));
        };
        let pc = u64::from(pc & !1);
        while let Some(entry) = entries.next()? {
            if entry.range.begin <= pc && pc < entry.range.end {
                return Ok(Some(entry.data));
            }
        }
        Ok(None)
    }

    /// `DW_OP_entry_value` of a register: the value the caller passed, from the call
    /// site's `DW_AT_call_value` evaluated in the caller frame, as gdb resolves entry
    /// values through `DW_TAG_call_site` parameters (DWARF 5, 3.4.2).
    pub(crate) fn entry_value<'a>(
        &'a mut self,
        frame: usize,
        unit: usize,
        inner: gimli::Expression<Reader>,
    ) -> Boxed<'a, Result<u64, Missing>>
    where
        M: 'a,
    {
        Box::pin(async move {
            if self.entry_depth >= MAX_ENTRY_DEPTH {
                return Err(Missing::Unavailable(
                    "entry values nest more than 8 calls deep".into(),
                ));
            }
            let encoding = self.debug.units[unit].encoding();
            let mut ops = inner.operations(encoding);
            let (register, offset) = match (ops.next()?, ops.next()?) {
                (Some(gimli::Operation::Register { register }), None) => (register, 0),
                (
                    Some(gimli::Operation::RegisterOffset {
                        register, offset, ..
                    }),
                    None,
                ) => (register, offset),
                _ => {
                    return Err(Missing::Unsupported(
                        "DW_OP_entry_value of a non-register expression".into(),
                    ))
                }
            };
            let name = register_name(register.0);
            let caller = frame + 1;
            let Some(concrete) = self.frames.get(caller) else {
                return Err(Missing::Unavailable(format!(
                    "{name} at function entry needs the caller frame, which was not unwound"
                )));
            };
            let return_pc = concrete.pc;
            let Some(chain) = self.debug.chain(u64::from(concrete.lookup()))? else {
                return Err(Missing::Unavailable(format!(
                    "{name} at function entry: the caller has no debug information"
                )));
            };
            let mut value_expression = None;
            'sites: for scope in &chain.scopes {
                for site in &scope.call_sites {
                    let entry = self.debug.entry(chain.unit, *site)?;
                    let returns = entry
                        .attr_value(gimli::DW_AT_call_return_pc)
                        .or_else(|| {
                            (entry.tag() == gimli::DW_TAG_GNU_call_site)
                                .then(|| entry.attr_value(gimli::DW_AT_low_pc))
                                .flatten()
                        })
                        .map(|value| self.debug.unit_ref(chain.unit).attr_address(value))
                        .transpose()?
                        .flatten();
                    if returns != Some(u64::from(return_pc)) {
                        continue;
                    }
                    for parameter in self.debug.children(chain.unit, *site)? {
                        let entry = self.debug.entry(chain.unit, parameter)?;
                        let Some(AttributeValue::Exprloc(location)) =
                            entry.attr_value(gimli::DW_AT_location)
                        else {
                            continue;
                        };
                        let mut ops = location.operations(self.debug.units[chain.unit].encoding());
                        let names_register = matches!(
                            (ops.next(), ops.next()),
                            (Ok(Some(gimli::Operation::Register { register: r })), Ok(None)) if r == register
                        );
                        if !names_register {
                            continue;
                        }
                        if let Some(AttributeValue::Exprloc(value)) = entry
                            .attr_value(gimli::DW_AT_call_value)
                            .or_else(|| entry.attr_value(gimli::DW_AT_GNU_call_site_value))
                        {
                            value_expression = Some(value);
                        }
                        break 'sites;
                    }
                    break 'sites;
                }
            }
            let Some(expression) = value_expression else {
                return Err(Missing::Unavailable(format!(
                    "{name} at function entry: the call site returning to 0x{return_pc:08x} records no value for it"
                )));
            };
            let subprogram = chain.scopes[0].offset;
            self.entry_depth += 1;
            let pieces = self
                .evaluate(caller, chain.unit, Some(subprogram), expression)
                .await;
            self.entry_depth -= 1;
            let value = match pieces?.as_slice() {
                [piece] => match &piece.location {
                    gimli::Location::Address { address } => *address,
                    gimli::Location::Value { value } => value_bits(*value)?,
                    gimli::Location::Register { register } => self.register(caller, register.0)?,
                    _ => return Err(Missing::Unsupported("call-site value form".into())),
                },
                _ => return Err(Missing::Unsupported("call-site value form".into())),
            };
            Ok(value.wrapping_add(offset as u64))
        })
    }

    /// Where a variable's bytes are in `frame`, with the location's provenance.
    pub(crate) async fn locate(
        &mut self,
        frame: usize,
        subprogram: Option<UnitOffset>,
        found: &Found,
        size: Option<u64>,
    ) -> (Result<Place, Missing>, Value) {
        if found.inherited {
            return (
                Err(Missing::OptimizedOut(
                    "the inlined copy of this function has no entry for it".into(),
                )),
                json!({"kind": "none"}),
            );
        }
        let entry = match self.debug.entry(found.unit, found.offset) {
            Ok(entry) => entry,
            Err(error) => return (Err(error.into()), json!({"kind": "none"})),
        };
        if let Some(value) = entry.attr_value(gimli::DW_AT_location) {
            let pc = self.frames[frame].lookup();
            let expression = match self.expression_at(found.unit, value, pc) {
                Ok(Some(expression)) => expression,
                Ok(None) => {
                    return (
                        Err(Missing::OptimizedOut(format!(
                            "no location-list entry covers 0x{:08x}",
                            pc & !1
                        ))),
                        json!({"kind": "location_list"}),
                    )
                }
                Err(missing) => return (Err(missing), json!({"kind": "none"})),
            };
            let pieces = match self
                .evaluate(frame, found.unit, subprogram, expression)
                .await
            {
                Ok(pieces) => pieces,
                Err(missing) => return (Err(missing), json!({"kind": "expression"})),
            };
            return self.materialize(frame, pieces, size.unwrap_or(4)).await;
        }
        if let Ok(Some((_, value))) =
            self.debug
                .inherited(found.unit, found.offset, gimli::DW_AT_const_value)
        {
            let bytes = match value {
                AttributeValue::Block(block) => {
                    use gimli::Reader as _;
                    block.to_slice().map(|b| b.to_vec()).unwrap_or_default()
                }
                AttributeValue::Sdata(value) => value.to_le_bytes().to_vec(),
                value => value.udata_value().unwrap_or(0).to_le_bytes().to_vec(),
            };
            let mut bytes = bytes;
            bytes.truncate(size.unwrap_or(bytes.len() as u64) as usize);
            return (Ok(Place::known(bytes)), json!({"kind": "constant"}));
        }
        (
            Err(Missing::OptimizedOut(
                "the variable has no DW_AT_location".into(),
            )),
            json!({"kind": "none"}),
        )
    }

    pub(crate) async fn materialize(
        &mut self,
        frame: usize,
        pieces: Vec<gimli::Piece<Reader>>,
        size: u64,
    ) -> (Result<Place, Missing>, Value) {
        if let [piece] = pieces.as_slice() {
            if piece.size_in_bits.is_none() {
                return match &piece.location {
                    gimli::Location::Empty => (
                        Err(Missing::OptimizedOut("the location is empty".into())),
                        json!({"kind": "none"}),
                    ),
                    gimli::Location::Address { address } => match u32::try_from(*address) {
                        Ok(address) => (
                            Ok(Place::Memory(address)),
                            json!({"kind": "memory", "address": address}),
                        ),
                        Err(_) => (
                            Err(Missing::InvalidPointer(format!("{address:#x}"))),
                            json!({"kind": "memory"}),
                        ),
                    },
                    gimli::Location::Register { register } => (
                        self.register_bytes(frame, register.0, size)
                            .map(Place::known),
                        json!({"kind": "register", "register": register_name(register.0)}),
                    ),
                    gimli::Location::Value { value } => (
                        value_bits(*value).map(|raw| {
                            let mut bytes = raw.to_le_bytes().to_vec();
                            bytes.truncate(size.clamp(1, 8) as usize);
                            Place::known(bytes)
                        }),
                        json!({"kind": "computed"}),
                    ),
                    gimli::Location::Bytes { value } => {
                        use gimli::Reader as _;
                        (
                            Ok(Place::known(
                                value.to_slice().map(|b| b.to_vec()).unwrap_or_default(),
                            )),
                            json!({"kind": "implicit_value"}),
                        )
                    }
                    gimli::Location::ImplicitPointer { .. } => (
                        Err(Missing::Unsupported("DW_OP_implicit_pointer".into())),
                        json!({"kind": "implicit_pointer"}),
                    ),
                };
            }
        }
        // Composite location (DWARF 5, 2.6.1.2): assemble the pieces, keeping which bytes
        // are known.
        let size = size.min(4096) as usize;
        let mut data = vec![0u8; size];
        let mut known = vec![false; size];
        let mut at = 0usize;
        let mut described = Vec::new();
        for piece in pieces {
            let Some(bits) = piece.size_in_bits else {
                return (
                    Err(Missing::Unsupported("piece without a size".into())),
                    json!({"kind": "pieces"}),
                );
            };
            if bits % 8 != 0 || piece.bit_offset.is_some_and(|offset| offset != 0) {
                return (
                    Err(Missing::Unsupported("bit pieces".into())),
                    json!({"kind": "pieces"}),
                );
            }
            let length = (bits / 8) as usize;
            let (bytes, description): (Option<Vec<u8>>, Value) = match &piece.location {
                gimli::Location::Empty => (None, json!({"bytes": length, "kind": "none"})),
                gimli::Location::Address { address } => {
                    let bytes = match u32::try_from(*address) {
                        Ok(address) => self.reads.bytes(address, length as u32).await.ok(),
                        Err(_) => None,
                    };
                    (
                        bytes,
                        json!({"bytes": length, "kind": "memory", "address": address}),
                    )
                }
                gimli::Location::Register { register } => (
                    self.register_bytes(frame, register.0, length as u64).ok(),
                    json!({"bytes": length, "kind": "register", "register": register_name(register.0)}),
                ),
                gimli::Location::Value { value } => (
                    value_bits(*value)
                        .ok()
                        .map(|raw| raw.to_le_bytes().to_vec()),
                    json!({"bytes": length, "kind": "computed"}),
                ),
                gimli::Location::Bytes { value } => {
                    use gimli::Reader as _;
                    (
                        value.to_slice().ok().map(|b| b.to_vec()),
                        json!({"bytes": length, "kind": "implicit_value"}),
                    )
                }
                gimli::Location::ImplicitPointer { .. } => {
                    (None, json!({"bytes": length, "kind": "implicit_pointer"}))
                }
            };
            if let Some(bytes) = bytes {
                for i in 0..length.min(bytes.len()) {
                    if at + i < size {
                        data[at + i] = bytes[i];
                        known[at + i] = true;
                    }
                }
            }
            described.push(description);
            at += length;
        }
        (
            Ok(Place::Bytes { data, known }),
            json!({"kind": "pieces", "pieces": described}),
        )
    }

    pub(crate) async fn load(
        &mut self,
        place: &Place,
        size: u64,
        via_pointer: bool,
    ) -> Result<Vec<u8>, Missing> {
        match place {
            Place::Memory(address) => match self.reads.bytes(*address, size as u32).await {
                Ok(bytes) => Ok(bytes),
                Err(Failure::Budget) => {
                    Err(Missing::Truncated("read budget of 128 KiB reached".into()))
                }
                Err(Failure::Unreadable(error)) if via_pointer => {
                    Err(Missing::InvalidPointer(error))
                }
                Err(Failure::Unreadable(error)) => Err(Missing::Unavailable(error)),
            },
            Place::Bytes { data, known } => {
                let size = size as usize;
                if size > data.len() || known[..size].iter().any(|k| !k) {
                    Err(Missing::OptimizedOut(
                        "part of the value is optimized out".into(),
                    ))
                } else {
                    Ok(data[..size].to_vec())
                }
            }
        }
    }

    pub(crate) async fn string(&mut self, address: u32) -> Result<String, Missing> {
        let mut text = Vec::new();
        let mut at = address;
        while text.len() < MAX_STRING {
            let chunk = (PAGE - at % PAGE).min((MAX_STRING - text.len()) as u32);
            let bytes = self
                .load(&Place::Memory(at), u64::from(chunk), true)
                .await?;
            if let Some(end) = bytes.iter().position(|b| *b == 0) {
                text.extend_from_slice(&bytes[..end]);
                return Ok(String::from_utf8_lossy(&text).into_owned());
            }
            text.extend_from_slice(&bytes);
            at = at.wrapping_add(chunk);
        }
        Ok(format!("{}…", String::from_utf8_lossy(&text)))
    }

    pub(crate) fn is_char(&self, ty: &Ty) -> bool {
        matches!(
            self.debug.shape(ty),
            Ok(Shape::Base {
                encoding: gimli::DW_ATE_signed_char | gimli::DW_ATE_unsigned_char,
                size: 1
            })
        )
    }

    pub(crate) fn node<'a>(&'a mut self, value: Lvalue, depth: u32) -> Boxed<'a, Value>
    where
        M: 'a,
    {
        Box::pin(async move {
            self.nodes += 1;
            let mut out = json!({"name": value.name, "type": self.debug.type_name(&value.ty)});
            if self.nodes > MAX_NODES {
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
            let shape = match self.debug.shape(&value.ty) {
                Ok(shape) => shape,
                Err(error) => {
                    Missing::Unsupported(error.to_string()).write(&mut out);
                    return out;
                }
            };
            if let Some((start, size)) = value.bits {
                out["bits"] = json!({"offset": start, "size": size});
                let first = start / 8;
                let last = (start + size.max(1) - 1) / 8;
                match self
                    .load(&place.offset(first), last - first + 1, value.via_pointer)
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
                        out["value"] =
                            if signed && size > 0 && size < 64 && raw >> (size - 1) & 1 == 1 {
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
                        out["state"] = "ok".into();
                    }
                    Err(missing) => missing.write(&mut out),
                }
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
                    match self.load(&place, size, value.via_pointer).await {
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
                                (gimli::DW_ATE_float, 4) => {
                                    float(f64::from(f32::from_bits(raw as u32)))
                                }
                                (gimli::DW_ATE_float, 8) => float(f64::from_bits(raw)),
                                _ => {
                                    Missing::Unsupported(format!(
                                        "base type {encoding} of {size} bytes"
                                    ))
                                    .write(&mut out);
                                    return out;
                                }
                            };
                            if matches!(
                                encoding,
                                gimli::DW_ATE_signed_char | gimli::DW_ATE_unsigned_char
                            ) && size == 1
                            {
                                let byte = raw as u8;
                                out["char"] = std::ascii::escape_default(byte).to_string().into();
                            }
                            out["value"] = decoded;
                            out["state"] = "ok".into();
                        }
                        Err(missing) => missing.write(&mut out),
                    }
                }
                Shape::Enum { size, unit, offset } => {
                    match self.load(&place, size, value.via_pointer).await {
                        Ok(bytes) => {
                            let raw = le(&bytes);
                            let shift = 64 - 8 * size.clamp(1, 8);
                            let signed = ((raw << shift) as i64) >> shift;
                            let name = self
                                .debug
                                .enumerator(unit, offset, signed)
                                .ok()
                                .flatten()
                                .or_else(|| {
                                    self.debug
                                        .enumerator(unit, offset, raw as i64)
                                        .ok()
                                        .flatten()
                                });
                            out["raw"] = json!(signed);
                            out["value"] = name.map_or(json!(signed), Value::from);
                            out["state"] = "ok".into();
                        }
                        Err(missing) => missing.write(&mut out),
                    }
                }
                Shape::Pointer { target, reference } => {
                    let address = match self.load(&place, 4, value.via_pointer).await {
                        Ok(bytes) => le(&bytes) as u32,
                        Err(missing) => {
                            missing.write(&mut out);
                            return out;
                        }
                    };
                    out["value"] = format!("0x{address:08x}").into();
                    out["points_to"] = address.into();
                    out["state"] = "ok".into();
                    if let Some((symbol, offset)) = self.symbols.symbol_at(address) {
                        out["symbol"] = if offset == 0 {
                            symbol.to_string()
                        } else {
                            format!("{symbol}+{offset:#x}")
                        }
                        .into();
                    }
                    if address == 0 {
                        out["null"] = true.into();
                        return out;
                    }
                    let target_shape = self.debug.shape(&target).ok();
                    if matches!(target_shape, Some(Shape::Void | Shape::Function) | None) {
                        return out;
                    }
                    if self.is_char(&target) {
                        match self.string(address).await {
                            Ok(text) => out["string"] = text.into(),
                            Err(missing) => {
                                let mut error = json!({});
                                missing.write(&mut error);
                                out["string_error"] = error;
                            }
                        }
                    }
                    if depth == 0 {
                        out["truncated"] = true.into();
                        return out;
                    }
                    let key = (address, target.clone());
                    let child = if self.path.contains(&key) {
                        json!({"name": "*", "type": self.debug.type_name(&target), "address": address,
                               "state": "cycle", "reason": "already expanded on this path"})
                    } else {
                        self.path.insert(key.clone());
                        let child = self
                            .node(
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
                        self.path.remove(&key);
                        child
                    };
                    if reference {
                        out["kind"] = "reference".into();
                    }
                    out["children"] = json!([child]);
                }
                Shape::Composite {
                    kind,
                    size,
                    unit,
                    offset,
                } => {
                    out["kind"] = kind.into();
                    if size.is_none() {
                        Missing::Unsupported(
                            "incomplete type: the ELF declares it without a definition".into(),
                        )
                        .write(&mut out);
                        return out;
                    }
                    out["state"] = "ok".into();
                    if depth == 0 {
                        out["truncated"] = true.into();
                        return out;
                    }
                    let members = match self.debug.members(unit, offset, kind == "union") {
                        Ok(members) => members,
                        Err(error) => {
                            Missing::Unsupported(error.to_string()).write(&mut out);
                            return out;
                        }
                    };
                    if members.len() > MAX_MEMBERS {
                        out["truncated"] = true.into();
                    }
                    let mut children = Vec::new();
                    for member in members.into_iter().take(MAX_MEMBERS) {
                        let place = match &member.offset {
                            Ok(offset) => Ok(place.offset(*offset)),
                            Err(reason) => Err(Missing::Unsupported(reason.clone())),
                        };
                        children.push(
                            self.node(
                                Lvalue {
                                    name: member.name,
                                    ty: member.ty,
                                    place,
                                    location: Value::Null,
                                    via_pointer: value.via_pointer,
                                    bits: member.bits,
                                },
                                depth - 1,
                            )
                            .await,
                        );
                    }
                    out["children"] = children.into();
                }
                Shape::Array { element, count } => {
                    out["kind"] = "array".into();
                    out["count"] = count.into();
                    out["state"] = "ok".into();
                    let element_size = self.debug.size_of(&element).ok().flatten();
                    if self.is_char(&element) {
                        let length = count.unwrap_or(0).min(MAX_STRING as u64);
                        if let Ok(bytes) = self.load(&place, length, value.via_pointer).await {
                            let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                            out["string"] =
                                String::from_utf8_lossy(&bytes[..end]).into_owned().into();
                        }
                    }
                    if depth == 0 {
                        out["truncated"] = true.into();
                        return out;
                    }
                    let Some(element_size) = element_size else {
                        Missing::Unsupported("array element without a size".into()).write(&mut out);
                        return out;
                    };
                    let shown = count.unwrap_or(0).min(MAX_ELEMENTS);
                    if count.is_some_and(|count| count > shown) {
                        out["truncated"] = true.into();
                    }
                    let mut children = Vec::new();
                    for index in 0..shown {
                        children.push(
                            self.node(
                                Lvalue {
                                    name: format!("[{index}]"),
                                    ty: element.clone(),
                                    place: Ok(place.offset(index * element_size)),
                                    location: Value::Null,
                                    via_pointer: value.via_pointer,
                                    bits: None,
                                },
                                depth - 1,
                            )
                            .await,
                        );
                    }
                    out["children"] = children.into();
                }
            }
            if !value.location.is_null() {
                out["location"] = value.location;
            }
            out
        })
    }
}
