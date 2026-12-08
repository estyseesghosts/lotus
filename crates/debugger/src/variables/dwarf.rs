//! DWARF unit and type lookup and the bounded type traversal.

use std::io;

use gimli::{AttributeValue, UnitOffset};
use serde_json::Value;

use super::variable_inspector::Registers;
use crate::symbols::Reader;

/// Budgets shared by the variable leaves. Checked at the traversal points in
/// `dwarf.rs` and `location.rs`; moving a check changes the error a corrupt
/// type produces.
pub(super) const MAX_NODES: usize = 2048;
pub(super) const MAX_READ_BYTES: usize = 128 << 10;
pub(super) const MAX_ELEMENTS: u64 = 64;
pub(super) const MAX_MEMBERS: usize = 256;
pub(super) const MAX_FRAMES: usize = 32;
pub(super) const MAX_STRING: usize = 256;
/// Typedef, qualifier and abstract-origin chains longer than this are corrupt.
const MAX_CHAIN: usize = 32;
pub(super) const MAX_ENTRY_DEPTH: u32 = 8;
pub(super) const PAGE: u32 = 4096;

/// Parsed units for variable lookup.
pub(crate) struct Debug {
    pub(super) dwarf: gimli::Dwarf<Reader>,
    pub(super) units: Vec<gimli::Unit<Reader>>,
    ranges: Vec<Vec<(u64, u64)>>,
}

pub(super) fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

impl Debug {
    pub(crate) fn parse(dwarf: gimli::Dwarf<Reader>) -> io::Result<Self> {
        let mut units = Vec::new();
        let mut ranges = Vec::new();
        let mut headers = dwarf.units();
        while let Some(header) = headers.next().map_err(other)? {
            let unit = dwarf.unit(header).map_err(other)?;
            let mut list = Vec::new();
            let mut iter = dwarf.unit_ranges(&unit).map_err(other)?;
            while let Some(range) = iter.next().map_err(other)? {
                if range.begin < range.end {
                    list.push((range.begin, range.end));
                }
            }
            units.push(unit);
            ranges.push(list);
            if units.len() > 1 << 16 {
                return Err(io::Error::other("DWARF units exceed budget"));
            }
        }
        Ok(Self {
            dwarf,
            units,
            ranges,
        })
    }

    pub(super) fn entry(
        &self,
        unit: usize,
        offset: UnitOffset,
    ) -> io::Result<gimli::DebuggingInformationEntry<Reader>> {
        self.units[unit].entry(offset).map_err(other)
    }

    pub(super) fn unit_ref(&self, unit: usize) -> gimli::UnitRef<'_, Reader> {
        self.units[unit].unit_ref(&self.dwarf)
    }

    pub(super) fn reference(
        &self,
        unit: usize,
        value: AttributeValue<Reader>,
    ) -> Option<(usize, UnitOffset)> {
        match value {
            AttributeValue::UnitRef(offset) => Some((unit, offset)),
            AttributeValue::DebugInfoRef(offset) => {
                self.units
                    .iter()
                    .enumerate()
                    .find_map(|(index, candidate)| {
                        offset
                            .to_unit_offset(&candidate.header)
                            .map(|offset| (index, offset))
                    })
            }
            _ => None,
        }
    }

    /// An attribute of a DIE, else of the DIEs it completes (`DW_AT_abstract_origin`,
    /// `DW_AT_specification`), with the unit it was found in.
    pub(super) fn inherited(
        &self,
        unit: usize,
        offset: UnitOffset,
        name: gimli::DwAt,
    ) -> io::Result<Option<(usize, AttributeValue<Reader>)>> {
        let (mut unit, mut offset) = (unit, offset);
        for _ in 0..MAX_CHAIN {
            let entry = self.entry(unit, offset)?;
            if let Some(value) = entry.attr_value(name) {
                return Ok(Some((unit, value)));
            }
            let next = entry
                .attr_value(gimli::DW_AT_abstract_origin)
                .or_else(|| entry.attr_value(gimli::DW_AT_specification));
            match next.and_then(|value| self.reference(unit, value)) {
                Some(next) => (unit, offset) = next,
                None => return Ok(None),
            }
        }
        Ok(None)
    }

    fn string(&self, unit: usize, value: AttributeValue<Reader>) -> io::Result<String> {
        use gimli::Reader as _;
        Ok(self
            .unit_ref(unit)
            .attr_string(value)
            .map_err(other)?
            .to_string_lossy()
            .map_err(other)?
            .into_owned())
    }

    pub(super) fn name(&self, unit: usize, offset: UnitOffset) -> io::Result<Option<String>> {
        match self.inherited(unit, offset, gimli::DW_AT_name)? {
            Some((unit, value)) => self.string(unit, value).map(Some),
            None => Ok(None),
        }
    }

    pub(super) fn type_of(&self, unit: usize, offset: UnitOffset) -> io::Result<Ty> {
        Ok(self
            .inherited(unit, offset, gimli::DW_AT_type)?
            .and_then(|(unit, value)| self.reference(unit, value))
            .map_or(Ty::Void, |(unit, offset)| Ty::Die(unit, offset)))
    }

    /// The scopes containing `pc`, outermost (a subprogram) first. A lexical block
    /// without PC bounds is processed as part of its parent, as gdb's
    /// `read_lexical_block_scope` does.
    pub(super) fn chain(&self, pc: u64) -> io::Result<Option<Chain>> {
        let Some(unit) = self
            .ranges
            .iter()
            .position(|ranges| ranges.iter().any(|&(b, e)| b <= pc && pc < e))
        else {
            return Ok(None);
        };
        let unit_ref = self.unit_ref(unit);
        let mut scopes: Vec<Option<Scope>> = Vec::new();
        let mut parents: Vec<Option<usize>> = Vec::new();
        // (depth, active, enclosing scope)
        let mut stack: Vec<(isize, bool, Option<usize>)> = Vec::new();
        let mut cursor = self.units[unit].entries();
        while let Some(entry) = cursor.next_dfs().map_err(other)? {
            let depth = entry.depth();
            while stack.last().is_some_and(|(d, _, _)| *d >= depth) {
                stack.pop();
            }
            let (active, scope) = stack.last().map_or((true, None), |(_, a, s)| (*a, *s));
            let tag = entry.tag();
            let inner = match tag {
                gimli::DW_TAG_subprogram
                | gimli::DW_TAG_inlined_subroutine
                | gimli::DW_TAG_lexical_block => {
                    let mut ranges = unit_ref.die_ranges(entry).map_err(other)?;
                    let (mut bounded, mut contains) = (false, false);
                    while let Some(range) = ranges.next().map_err(other)? {
                        bounded = true;
                        contains |= range.begin <= pc && pc < range.end;
                    }
                    if !active {
                        (false, None)
                    } else if !bounded && tag == gimli::DW_TAG_lexical_block {
                        (true, scope)
                    } else if contains {
                        scopes.push(Some(Scope {
                            offset: entry.offset(),
                            tag,
                            vars: Vec::new(),
                            call_sites: Vec::new(),
                        }));
                        parents.push(scope);
                        (true, Some(scopes.len() - 1))
                    } else {
                        (false, None)
                    }
                }
                gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter => {
                    if let (true, Some(scope)) = (active, scope) {
                        if let Some(scope) = scopes[scope].as_mut() {
                            scope.vars.push(entry.offset());
                        }
                    }
                    (false, None)
                }
                gimli::DW_TAG_call_site | gimli::DW_TAG_GNU_call_site => {
                    if let (true, Some(scope)) = (active, scope) {
                        if let Some(scope) = scopes[scope].as_mut() {
                            scope.call_sites.push(entry.offset());
                        }
                    }
                    (false, None)
                }
                gimli::DW_TAG_compile_unit
                | gimli::DW_TAG_partial_unit
                | gimli::DW_TAG_namespace => (active, scope),
                _ => (false, None),
            };
            if entry.has_children() {
                stack.push((depth, inner.0, inner.1));
            }
            if scopes.len() > 4096 {
                return Err(io::Error::other(
                    "DWARF scopes at this address exceed budget",
                ));
            }
        }
        let Some(mut index) = scopes.len().checked_sub(1) else {
            return Ok(None);
        };
        let mut path = vec![index];
        while let Some(parent) = parents[index] {
            path.push(parent);
            index = parent;
        }
        path.reverse();
        let scopes: Vec<Scope> = path.into_iter().filter_map(|i| scopes[i].take()).collect();
        if scopes.first().map(|s| s.tag) != Some(gimli::DW_TAG_subprogram) {
            return Ok(None);
        }
        Ok(Some(Chain { unit, scopes }))
    }

    /// Children of a DIE (one level).
    pub(super) fn children(&self, unit: usize, offset: UnitOffset) -> io::Result<Vec<UnitOffset>> {
        let mut cursor = self.units[unit].entries_at_offset(offset).map_err(other)?;
        let mut children = Vec::new();
        let mut first = true;
        while let Some(entry) = cursor.next_dfs().map_err(other)? {
            if first {
                first = false;
                if !entry.has_children() {
                    break;
                }
                continue;
            }
            if entry.depth() <= 0 {
                break;
            }
            if entry.depth() == 1 {
                children.push(entry.offset());
                if children.len() > 1 << 16 {
                    return Err(io::Error::other("DWARF children exceed budget"));
                }
            }
        }
        Ok(children)
    }

    pub(super) fn value_type(
        &self,
        unit: usize,
        offset: UnitOffset,
    ) -> Result<gimli::ValueType, Missing> {
        let entry = self.entry(unit, offset).map_err(Missing::from)?;
        let encoding = match entry.attr_value(gimli::DW_AT_encoding) {
            Some(AttributeValue::Encoding(encoding)) => encoding,
            _ => {
                return Err(Missing::Unsupported(
                    "typed DWARF operation without a base type".into(),
                ))
            }
        };
        let size = entry
            .attr_value(gimli::DW_AT_byte_size)
            .and_then(|v| v.udata_value())
            .unwrap_or(0);
        gimli::ValueType::from_encoding(encoding, size).ok_or_else(|| {
            Missing::Unsupported(format!("DWARF base type {encoding} of {size} bytes"))
        })
    }
}

#[derive(Debug)]
pub(super) struct Scope {
    pub(super) offset: UnitOffset,
    tag: gimli::DwTag,
    pub(super) vars: Vec<UnitOffset>,
    pub(super) call_sites: Vec<UnitOffset>,
}

#[derive(Debug)]
pub(super) struct Chain {
    pub(super) unit: usize,
    pub(super) scopes: Vec<Scope>,
}

/// One frame as a user sees it: a concrete function or an inlined subroutine.
#[derive(Debug)]
pub(super) struct Virtual {
    pub(super) concrete: usize,
    pub(super) unit: usize,
    /// The concrete subprogram, whose `DW_AT_frame_base` the frame uses.
    pub(super) subprogram: UnitOffset,
    /// The subprogram or inlined subroutine.
    pub(super) function: UnitOffset,
    pub(super) inline: bool,
    /// Outermost first, ending at the innermost lexical block of this frame.
    pub(super) scopes: Vec<Scope>,
    /// Position within the concrete frame's inline chain, innermost 0.
    pub(super) level: u32,
}

pub(super) fn virtuals(concrete: usize, chain: Chain) -> Vec<Virtual> {
    let subprogram = chain.scopes[0].offset;
    let mut frames: Vec<Virtual> = Vec::new();
    for scope in chain.scopes {
        if scope.tag == gimli::DW_TAG_lexical_block {
            if let Some(last) = frames.last_mut() {
                last.scopes.push(scope);
                continue;
            }
        }
        frames.push(Virtual {
            concrete,
            unit: chain.unit,
            subprogram,
            function: scope.offset,
            inline: scope.tag == gimli::DW_TAG_inlined_subroutine,
            scopes: vec![scope],
            level: 0,
        });
    }
    frames.reverse();
    for (level, frame) in frames.iter_mut().enumerate() {
        frame.level = level as u32;
    }
    frames
}

/// A concrete frame recovered by unwinding.
#[derive(Debug, Clone)]
pub(super) struct Concrete {
    pub(super) pc: u32,
    pub(super) thumb: bool,
    pub(super) registers: Registers,
    pub(super) cfa: Option<u32>,
    pub(super) caller: bool,
}

impl Concrete {
    pub(super) fn lookup(&self) -> u32 {
        if self.caller {
            self.pc.wrapping_sub(1)
        } else {
            self.pc
        }
    }
}

/// Why a value is not shown.
#[derive(Debug, Clone)]
pub(super) enum Missing {
    OptimizedOut(String),
    Unavailable(String),
    InvalidPointer(String),
    Unsupported(String),
    Truncated(String),
}

impl From<io::Error> for Missing {
    fn from(error: io::Error) -> Self {
        Missing::Unsupported(error.to_string())
    }
}

impl From<gimli::Error> for Missing {
    fn from(error: gimli::Error) -> Self {
        Missing::Unsupported(format!("DWARF expression: {error}"))
    }
}

impl Missing {
    pub(super) fn write(&self, out: &mut Value) {
        let (state, reason) = match self {
            Missing::OptimizedOut(reason) => ("optimized_out", reason),
            Missing::Unavailable(reason) => ("unavailable", reason),
            Missing::InvalidPointer(reason) => ("invalid_pointer", reason),
            Missing::Unsupported(reason) => ("unsupported", reason),
            Missing::Truncated(reason) => ("truncated", reason),
        };
        out["state"] = state.into();
        out["reason"] = reason.as_str().into();
    }
}

#[derive(Debug, Clone)]
pub(super) enum Place {
    Memory(u32),
    Bytes { data: Vec<u8>, known: Vec<bool> },
}

impl Place {
    pub(super) fn offset(&self, by: u64) -> Place {
        match self {
            Place::Memory(address) => Place::Memory(address.wrapping_add(by as u32)),
            Place::Bytes { data, known } => {
                let start = (by as usize).min(data.len());
                Place::Bytes {
                    data: data[start..].to_vec(),
                    known: known[start..].to_vec(),
                }
            }
        }
    }

    pub(super) fn known(data: Vec<u8>) -> Place {
        let known = vec![true; data.len()];
        Place::Bytes { data, known }
    }
}

/// A type: a DIE, or one built by an expression (`&x`, a slice of a multi-dimensional
/// array).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Ty {
    Void,
    Die(usize, UnitOffset),
    Pointer(Box<Ty>),
    Array(Box<Ty>, Vec<Option<u64>>),
}

#[derive(Debug)]
pub(super) enum Shape {
    Void,
    Base {
        encoding: gimli::DwAte,
        size: u64,
    },
    Pointer {
        target: Ty,
        reference: bool,
    },
    Composite {
        kind: &'static str,
        size: Option<u64>,
        unit: usize,
        offset: UnitOffset,
    },
    Array {
        element: Ty,
        count: Option<u64>,
    },
    Enum {
        size: u64,
        unit: usize,
        offset: UnitOffset,
    },
    Function,
    Unknown(String),
}

#[derive(Debug, Clone)]
pub(super) struct Member {
    pub(super) name: String,
    pub(super) ty: Ty,
    pub(super) offset: Result<u64, String>,
    /// Bit position from the start of the containing object, and width.
    pub(super) bits: Option<(u64, u64)>,
}

impl Debug {
    pub(super) fn shape(&self, ty: &Ty) -> io::Result<Shape> {
        let mut ty = ty.clone();
        for _ in 0..MAX_CHAIN {
            let (unit, offset) = match &ty {
                Ty::Void => return Ok(Shape::Void),
                Ty::Pointer(target) => {
                    return Ok(Shape::Pointer {
                        target: (**target).clone(),
                        reference: false,
                    })
                }
                Ty::Array(element, dims) => {
                    let element = if dims.len() > 1 {
                        Ty::Array(element.clone(), dims[1..].to_vec())
                    } else {
                        (**element).clone()
                    };
                    return Ok(Shape::Array {
                        element,
                        count: dims.first().copied().flatten(),
                    });
                }
                Ty::Die(unit, offset) => (*unit, *offset),
            };
            let entry = self.entry(unit, offset)?;
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)
                .and_then(|v| v.udata_value());
            let inner = || self.type_of(unit, offset);
            match entry.tag() {
                gimli::DW_TAG_typedef
                | gimli::DW_TAG_const_type
                | gimli::DW_TAG_volatile_type
                | gimli::DW_TAG_restrict_type
                | gimli::DW_TAG_atomic_type => ty = inner()?,
                gimli::DW_TAG_base_type => {
                    let encoding = match entry.attr_value(gimli::DW_AT_encoding) {
                        Some(AttributeValue::Encoding(encoding)) => encoding,
                        _ => return Ok(Shape::Unknown("base type without an encoding".into())),
                    };
                    return Ok(Shape::Base {
                        encoding,
                        size: size.unwrap_or(0),
                    });
                }
                gimli::DW_TAG_pointer_type => {
                    return Ok(Shape::Pointer {
                        target: inner()?,
                        reference: false,
                    })
                }
                gimli::DW_TAG_reference_type | gimli::DW_TAG_rvalue_reference_type => {
                    return Ok(Shape::Pointer {
                        target: inner()?,
                        reference: true,
                    })
                }
                tag @ (gimli::DW_TAG_structure_type
                | gimli::DW_TAG_class_type
                | gimli::DW_TAG_union_type) => {
                    let declaration = entry.attr_value(gimli::DW_AT_declaration).is_some();
                    return Ok(Shape::Composite {
                        kind: match tag {
                            gimli::DW_TAG_union_type => "union",
                            gimli::DW_TAG_class_type => "class",
                            _ => "struct",
                        },
                        size: size.filter(|_| !declaration),
                        unit,
                        offset,
                    });
                }
                gimli::DW_TAG_array_type => {
                    let mut dims = Vec::new();
                    for child in self.children(unit, offset)? {
                        let range = self.entry(unit, child)?;
                        if range.tag() != gimli::DW_TAG_subrange_type {
                            continue;
                        }
                        let count = range
                            .attr_value(gimli::DW_AT_count)
                            .and_then(|v| v.udata_value());
                        let upper = range
                            .attr_value(gimli::DW_AT_upper_bound)
                            .and_then(|v| v.udata_value());
                        let lower = range
                            .attr_value(gimli::DW_AT_lower_bound)
                            .and_then(|v| v.udata_value())
                            .unwrap_or(0);
                        dims.push(
                            count.or_else(|| {
                                upper.and_then(|u| u.checked_add(1)?.checked_sub(lower))
                            }),
                        );
                    }
                    if dims.is_empty() {
                        dims.push(None);
                    }
                    ty = Ty::Array(Box::new(inner()?), dims);
                }
                gimli::DW_TAG_enumeration_type => {
                    return Ok(Shape::Enum {
                        size: size.unwrap_or(4),
                        unit,
                        offset,
                    })
                }
                gimli::DW_TAG_subroutine_type => return Ok(Shape::Function),
                gimli::DW_TAG_unspecified_type => return Ok(Shape::Void),
                tag => return Ok(Shape::Unknown(format!("DWARF type {tag}"))),
            }
        }
        Ok(Shape::Unknown("type chain exceeds 32 links".into()))
    }

    pub(super) fn size_of(&self, ty: &Ty) -> io::Result<Option<u64>> {
        self.size_bounded(ty, 0)
    }

    fn size_bounded(&self, ty: &Ty, depth: usize) -> io::Result<Option<u64>> {
        if depth > MAX_CHAIN {
            return Ok(None);
        }
        Ok(match self.shape(ty)? {
            Shape::Base { size, .. } | Shape::Enum { size, .. } => Some(size),
            Shape::Pointer { .. } => Some(4),
            Shape::Composite { size, .. } => size,
            Shape::Array { element, count } => count
                .zip(self.size_bounded(&element, depth + 1)?)
                .and_then(|(count, size)| count.checked_mul(size)),
            _ => None,
        })
    }

    pub(super) fn type_name(&self, ty: &Ty) -> String {
        self.name_bounded(ty, 0)
            .unwrap_or_else(|error| format!("<{error}>"))
    }

    fn name_bounded(&self, ty: &Ty, depth: usize) -> io::Result<String> {
        if depth > MAX_CHAIN {
            return Ok("<type chain exceeds 32 links>".into());
        }
        let (unit, offset) = match ty {
            Ty::Void => return Ok("void".into()),
            Ty::Pointer(target) => {
                return Ok(format!("{} *", self.name_bounded(target, depth + 1)?))
            }
            Ty::Array(element, dims) => {
                let mut name = self.name_bounded(element, depth + 1)?;
                for dim in dims {
                    name += &dim.map_or("[]".into(), |n| format!("[{n}]"));
                }
                return Ok(name);
            }
            Ty::Die(unit, offset) => (*unit, *offset),
        };
        let entry = self.entry(unit, offset)?;
        let own = self.name(unit, offset)?;
        let inner =
            || -> io::Result<String> { self.name_bounded(&self.type_of(unit, offset)?, depth + 1) };
        Ok(match entry.tag() {
            gimli::DW_TAG_base_type | gimli::DW_TAG_typedef | gimli::DW_TAG_unspecified_type => {
                own.unwrap_or_else(|| "<unnamed>".into())
            }
            gimli::DW_TAG_structure_type => {
                format!("struct {}", own.as_deref().unwrap_or("<anonymous>"))
            }
            gimli::DW_TAG_class_type => {
                format!("class {}", own.as_deref().unwrap_or("<anonymous>"))
            }
            gimli::DW_TAG_union_type => {
                format!("union {}", own.as_deref().unwrap_or("<anonymous>"))
            }
            gimli::DW_TAG_enumeration_type => {
                format!("enum {}", own.as_deref().unwrap_or("<anonymous>"))
            }
            gimli::DW_TAG_const_type => format!("const {}", inner()?),
            gimli::DW_TAG_volatile_type => format!("volatile {}", inner()?),
            gimli::DW_TAG_restrict_type => format!("{} restrict", inner()?),
            gimli::DW_TAG_atomic_type => format!("_Atomic {}", inner()?),
            gimli::DW_TAG_reference_type => format!("{} &", inner()?),
            gimli::DW_TAG_rvalue_reference_type => format!("{} &&", inner()?),
            gimli::DW_TAG_pointer_type => {
                let target = self.type_of(unit, offset)?;
                if let Ty::Die(tu, to) = &target {
                    if self.entry(*tu, *to)?.tag() == gimli::DW_TAG_subroutine_type {
                        let (result, parameters) = self.signature(*tu, *to, depth)?;
                        return Ok(format!("{result} (*)({parameters})"));
                    }
                }
                format!("{} *", self.name_bounded(&target, depth + 1)?)
            }
            gimli::DW_TAG_array_type => self.name_bounded(
                &match self.shape(&Ty::Die(unit, offset))? {
                    Shape::Array { element, count } => Ty::Array(Box::new(element), vec![count]),
                    _ => Ty::Void,
                },
                depth + 1,
            )?,
            gimli::DW_TAG_subroutine_type => {
                let (result, parameters) = self.signature(unit, offset, depth)?;
                format!("{result} ({parameters})")
            }
            tag => format!("<{tag}>"),
        })
    }

    fn signature(
        &self,
        unit: usize,
        offset: UnitOffset,
        depth: usize,
    ) -> io::Result<(String, String)> {
        let result = self.name_bounded(&self.type_of(unit, offset)?, depth + 1)?;
        let mut parameters = Vec::new();
        for child in self.children(unit, offset)? {
            match self.entry(unit, child)?.tag() {
                gimli::DW_TAG_formal_parameter => {
                    parameters.push(self.name_bounded(&self.type_of(unit, child)?, depth + 1)?)
                }
                gimli::DW_TAG_unspecified_parameters => parameters.push("...".into()),
                _ => {}
            }
        }
        Ok((result, parameters.join(", ")))
    }

    pub(super) fn members(
        &self,
        unit: usize,
        offset: UnitOffset,
        union: bool,
    ) -> io::Result<Vec<Member>> {
        let mut members = Vec::new();
        for child in self.children(unit, offset)? {
            let entry = self.entry(unit, child)?;
            let inheritance = entry.tag() == gimli::DW_TAG_inheritance;
            if entry.tag() != gimli::DW_TAG_member && !inheritance {
                continue;
            }
            // A DWARF 4 C++ static data member is a declaration, not storage in the object.
            if entry.attr_value(gimli::DW_AT_external).is_some()
                && entry.attr_value(gimli::DW_AT_declaration).is_some()
            {
                continue;
            }
            let ty = self.type_of(unit, child)?;
            let name = match self.name(unit, child)? {
                Some(name) => name,
                None if inheritance => format!("<base {}>", self.type_name(&ty)),
                None => "<anonymous>".into(),
            };
            let offset = match entry.attr_value(gimli::DW_AT_data_member_location) {
                None if union => Ok(0),
                None => Ok(0),
                Some(AttributeValue::Exprloc(expression)) => {
                    // DWARF 2 style: a lone DW_OP_plus_uconst from the object address.
                    let mut ops = expression.operations(self.units[unit].encoding());
                    match (ops.next(), ops.next()) {
                        (Ok(Some(gimli::Operation::PlusConstant { value })), Ok(None)) => Ok(value),
                        _ => Err("member location is a DWARF expression".to_string()),
                    }
                }
                Some(value) => value
                    .udata_value()
                    .ok_or_else(|| "member location form".to_string()),
            };
            let bit_size = entry
                .attr_value(gimli::DW_AT_bit_size)
                .and_then(|v| v.udata_value());
            let bits = match bit_size {
                None => None,
                Some(size) => {
                    let start = if let Some(position) = entry
                        .attr_value(gimli::DW_AT_data_bit_offset)
                        .and_then(|v| v.udata_value())
                    {
                        position
                    } else {
                        // DWARF 3 DW_AT_bit_offset counts from the most significant bit of
                        // the storage unit; on a little-endian target that unit starts at
                        // the member offset.
                        let byte = *offset.as_ref().unwrap_or(&0);
                        let storage = entry
                            .attr_value(gimli::DW_AT_byte_size)
                            .and_then(|v| v.udata_value())
                            .or(self.size_of(&ty)?)
                            .unwrap_or(4);
                        let from_msb = entry
                            .attr_value(gimli::DW_AT_bit_offset)
                            .and_then(|v| v.udata_value())
                            .unwrap_or(0);
                        (byte * 8 + storage * 8).saturating_sub(from_msb + size)
                    };
                    Some((start, size))
                }
            };
            members.push(Member {
                name,
                ty,
                offset: if bits.is_some() { Ok(0) } else { offset },
                bits,
            });
            if members.len() > MAX_MEMBERS {
                break;
            }
        }
        Ok(members)
    }

    pub(super) fn enumerator(
        &self,
        unit: usize,
        offset: UnitOffset,
        raw: i64,
    ) -> io::Result<Option<String>> {
        for child in self.children(unit, offset)? {
            let entry = self.entry(unit, child)?;
            if entry.tag() != gimli::DW_TAG_enumerator {
                continue;
            }
            let value = entry.attr_value(gimli::DW_AT_const_value);
            let matches = value.as_ref().is_some_and(|value| {
                value.sdata_value() == Some(raw)
                    || value.udata_value().map(|u| u as i64) == Some(raw)
            });
            if matches {
                return self.name(unit, child);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hand-assembled DWARF 4: a typedef naming itself, a typedef/pointer loop, and an
    /// array whose element type is the array. Each lookup ends with a bounded error.
    #[test]
    fn corrupt_type_chains_are_bounded() {
        let abbrev: Vec<u8> = vec![
            1, 0x11, 1, 0, 0, // compile_unit, children
            2, 0x16, 0, 0x03, 0x08, 0x49, 0x13, 0, 0, // typedef: name string, type ref4
            3, 0x0f, 0, 0x49, 0x13, 0, 0, // pointer_type: type ref4
            4, 0x01, 1, 0x49, 0x13, 0, 0, // array_type, children: type ref4
            5, 0x21, 0, 0x37, 0x0b, 0, 0, // subrange_type: count data1
            0,
        ];
        let mut info: Vec<u8> = vec![0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 4];
        info.push(1); // 11: compile_unit
        info.extend([2, b't', 0, 12, 0, 0, 0]); // 12: typedef t -> 12
        info.extend([2, b'p', 0, 26, 0, 0, 0]); // 19: typedef p -> 26
        info.extend([3, 19, 0, 0, 0]); // 26: pointer -> 19
        info.extend([4, 31, 0, 0, 0, 5, 1, 0]); // 31: array of 31, count 1
        info.push(0);
        let length = (info.len() - 4) as u32;
        info[..4].copy_from_slice(&length.to_le_bytes());
        let dwarf = gimli::Dwarf::load(|id| -> Result<Reader, gimli::Error> {
            let data: &[u8] = match id {
                gimli::SectionId::DebugInfo => &info,
                gimli::SectionId::DebugAbbrev => &abbrev,
                _ => &[],
            };
            Ok(Reader::new(
                std::sync::Arc::from(data),
                gimli::RunTimeEndian::Little,
            ))
        })
        .unwrap();
        let debug = Debug::parse(dwarf).unwrap();
        let die = |offset| Ty::Die(0, UnitOffset(offset));
        assert!(matches!(
            debug.shape(&die(12)).unwrap(),
            Shape::Unknown(reason) if reason.contains("exceeds")
        ));
        assert_eq!(debug.size_of(&die(12)).unwrap(), None);
        assert_eq!(debug.type_name(&die(26)), "p *");
        assert!(
            matches!(debug.shape(&die(26)).unwrap(), Shape::Pointer { target, .. } if target == die(19))
        );
        assert_eq!(debug.size_of(&die(31)).unwrap(), None);
        assert!(
            debug.type_name(&die(31)).contains("exceeds"),
            "{}",
            debug.type_name(&die(31))
        );
    }
    /// Hand-assembled DWARF 4 debug info with one type per shape family
    /// `node` renders. DIE offsets are the running byte positions noted on
    /// each line: int 12, enum 19, struct 42, array 75, subroutine 83,
    /// unspecified 84.
    fn synthetic_debug() -> Debug {
        let abbrev: Vec<u8> = vec![
            1, 0x11, 1, 0, 0, // compile_unit, children
            2, 0x24, 0, 0x03, 0x08, 0x0b, 0x0b, 0x3e, 0x0b, 0,
            0, // base_type: name, byte_size, encoding
            3, 0x04, 1, 0x03, 0x08, 0x0b, 0x0b, 0,
            0, // enumeration_type, children: name, byte_size
            4, 0x28, 0, 0x03, 0x08, 0x1c, 0x0f, 0, 0, // enumerator: name, const_value udata
            5, 0x13, 1, 0x03, 0x08, 0x0b, 0x0b, 0,
            0, // structure_type, children: name, byte_size
            6, 0x0d, 0, 0x03, 0x08, 0x49, 0x13, 0x38, 0x0b, 0,
            0, // member: name, type, data_member_location
            7, 0x01, 1, 0x49, 0x13, 0, 0, // array_type, children: type ref4
            8, 0x21, 0, 0x37, 0x0b, 0, 0, // subrange_type: count data1
            9, 0x15, 0, 0, 0, // subroutine_type
            10, 0x3b, 0, 0x03, 0x08, 0, 0, // unspecified_type: name
            0,
        ];
        let mut info: Vec<u8> = vec![0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 4];
        info.push(1); // 11: compile_unit
        info.extend([2, b'i', b'n', b't', 0, 4, 5]); // 12: int, signed, 4 bytes
        info.extend([3, b'C', b'o', b'l', b'o', b'r', 0, 4]); // 19: enum Color, 4 bytes
        info.extend([4, b'r', b'e', b'd', 0, 1]); // 27: red = 1
        info.extend([4, b'g', b'r', b'e', b'e', b'n', 0, 2]); // 33: green = 2
        info.push(0); // 41: end of enumerators
        info.extend([5, b'P', b'a', b'i', b'r', 0, 8]); // 42: struct Pair, 8 bytes
        info.extend([6, b'f', b'i', b'r', b's', b't', 0, 12, 0, 0, 0, 0]); // 49: first: int @ 0
        info.extend([6, b's', b'e', b'c', b'o', b'n', b'd', 0, 12, 0, 0, 0, 4]); // 61: second: int @ 4
        info.push(0); // 74: end of members
        info.extend([7, 12, 0, 0, 0]); // 75: array of int
        info.extend([8, 3]); // 80: subrange count 3
        info.push(0); // 82: end of array children
        info.push(9); // 83: subroutine_type
        info.extend([10, b'v', b'o', b'i', b'd', 0]); // 84: unspecified void
        info.push(0); // 90: end of compile unit
        assert_eq!(info.len(), 91);
        let length = (info.len() - 4) as u32;
        info[..4].copy_from_slice(&length.to_le_bytes());
        let dwarf = gimli::Dwarf::load(|id| -> Result<Reader, gimli::Error> {
            let data: &[u8] = match id {
                gimli::SectionId::DebugInfo => &info,
                gimli::SectionId::DebugAbbrev => &abbrev,
                _ => &[],
            };
            Ok(Reader::new(
                std::sync::Arc::from(data),
                gimli::RunTimeEndian::Little,
            ))
        })
        .unwrap();
        Debug::parse(dwarf).unwrap()
    }

    /// Scalar shapes: signed base type, enumeration with enumerator lookup,
    /// subroutine (function) and unspecified (void) types.
    #[test]
    fn scalar_shapes_resolve() {
        let debug = synthetic_debug();
        let die = |offset| Ty::Die(0, UnitOffset(offset));
        assert!(matches!(
            debug.shape(&die(12)).unwrap(),
            Shape::Base { encoding, size: 4 } if encoding == gimli::DW_ATE_signed
        ));
        let enum_shape = debug.shape(&die(19)).unwrap();
        assert!(
            matches!(
                enum_shape,
                Shape::Enum {
                    size: 4,
                    offset: UnitOffset(19),
                    ..
                }
            ),
            "{enum_shape:?}"
        );
        assert_eq!(
            debug.enumerator(0, UnitOffset(19), 2).unwrap(),
            Some("green".to_string())
        );
        assert_eq!(debug.enumerator(0, UnitOffset(19), 9).unwrap(), None);
        assert!(matches!(debug.shape(&die(83)).unwrap(), Shape::Function));
        assert!(matches!(debug.shape(&die(84)).unwrap(), Shape::Void));
    }

    /// Composite shapes: a struct reports its kind, size and members with
    /// names, types and offsets; an array reports element type and count.
    /// The JSON rendering of these shapes needs a bound image and guest
    /// memory, which only the J1 fixture provides.
    #[test]
    fn composite_and_array_shapes_resolve() {
        let debug = synthetic_debug();
        let die = |offset| Ty::Die(0, UnitOffset(offset));
        assert!(matches!(
            debug.shape(&die(42)).unwrap(),
            Shape::Composite {
                kind: "struct",
                size: Some(8),
                offset: UnitOffset(42),
                ..
            }
        ));
        let members = debug.members(0, UnitOffset(42), false).unwrap();
        let found: Vec<(&str, Ty, u64)> = members
            .iter()
            .map(|member| {
                (
                    member.name.as_str(),
                    member.ty.clone(),
                    *member.offset.as_ref().unwrap(),
                )
            })
            .collect();
        assert_eq!(found, vec![("first", die(12), 0), ("second", die(12), 4)]);
        assert!(matches!(
            debug.shape(&die(75)).unwrap(),
            Shape::Array { element, count: Some(3) } if element == die(12)
        ));
    }
}
