//! DWARF variables of a stopped frame (lotus#78).
//!
//! Frames are unwound with `.debug_frame` (DWARF 5, 6.4). A caller frame looks up scopes
//! and location lists at its return address minus one, the call instruction, as gdb's
//! `get_frame_address_in_block` does. Each concrete frame splits into one frame per
//! inlined subroutine active at that address, innermost first, as gdb counts frames.
//! Locations are DWARF expressions evaluated with `gimli::Evaluation` against the
//! frame's registers, frame base and CFA, and values are rendered from their DWARF
//! types within node, byte and depth budgets. Nothing is guessed: a value the DWARF
//! cannot recover carries an explicit state and reason instead.
use crate::symbols::{Reader, RegisterRule, Symbols};
use gimli::{AttributeValue, UnitOffset};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    io,
    pin::Pin,
};

/// Deepest expansion a request may ask for.
pub const MAX_DEPTH: u32 = 8;
const MAX_NODES: usize = 2048;
const MAX_READ_BYTES: usize = 128 << 10;
const MAX_ELEMENTS: u64 = 64;
const MAX_MEMBERS: usize = 256;
const MAX_FRAMES: usize = 32;
const MAX_STRING: usize = 256;
/// Typedef, qualifier and abstract-origin chains longer than this are corrupt.
const MAX_CHAIN: usize = 32;
const MAX_ENTRY_DEPTH: u32 = 8;
const PAGE: u32 = 4096;

/// Guest memory of the stopped process.
pub trait Memory: Send {
    /// Read `length` bytes, at most one 4 KiB page.
    fn read(
        &mut self,
        address: u32,
        length: u32,
    ) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Registers of the innermost frame: r0-r15 and the VFP single-precision words.
#[derive(Debug, Clone)]
pub struct Registers {
    pub core: [Option<u32>; 16],
    pub vfp: Vec<Option<u32>>,
}

/// What to inspect in the selected frame.
#[derive(Debug, Clone)]
pub enum Query {
    /// Every parameter and local in scope.
    Frame,
    /// One variable: a local in scope, else a global.
    Name(String),
    /// A restricted typed expression (see [`parse_expression`]).
    Expression(String),
}

#[derive(Debug, Clone)]
pub struct Inspect {
    pub frame: u32,
    /// Inlined frames hidden at the innermost frame, as the last source stop showed it.
    pub hidden: u32,
    pub depth: u32,
    pub query: Query,
}

/// Parsed units for variable lookup.
pub(crate) struct Debug {
    dwarf: gimli::Dwarf<Reader>,
    units: Vec<gimli::Unit<Reader>>,
    ranges: Vec<Vec<(u64, u64)>>,
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

mod dwarf;
mod expression;
mod location;
mod materialize;

pub(crate) use dwarf::*;
pub(crate) use expression::*;
pub(crate) use location::*;
pub(crate) use materialize::*;

impl Symbols {
    /// Frames, variables and values of the stopped guest (lotus#78). `registers` and
    /// `thumb` describe the innermost frame; the caller guarantees the guest stays stopped.
    pub async fn inspect<M: Memory>(
        &self,
        memory: &mut M,
        registers: Registers,
        thumb: bool,
        request: Inspect,
    ) -> io::Result<Value> {
        if request.depth > MAX_DEPTH {
            return Err(invalid(format!("depth is at most {MAX_DEPTH}")));
        }
        let expression = match &request.query {
            Query::Expression(text) => Some(parse_expression(text).map_err(invalid)?),
            _ => None,
        };
        let mut cx = Cx {
            symbols: self,
            debug: &self.debug,
            reads: Reads {
                memory,
                pages: BTreeMap::new(),
                bytes: 0,
            },
            frames: Vec::new(),
            nodes: 0,
            entry_depth: 0,
            path: HashSet::new(),
        };
        let end = cx.unwind(registers, thumb).await;
        // Frames as a user counts them: each inlined subroutine is a frame.
        let mut listed: Vec<(Option<Virtual>, usize, u32)> = Vec::new();
        for (index, concrete) in cx.frames.iter().enumerate() {
            let chain = self.debug.chain(u64::from(concrete.lookup()))?;
            match chain {
                Some(chain) => {
                    let mut frames = virtuals(index, chain);
                    if index == 0 {
                        let hidden = (request.hidden as usize).min(frames.len().saturating_sub(1));
                        frames.drain(..hidden);
                    }
                    listed.extend(frames.into_iter().map(|frame| {
                        let level = frame.level;
                        (Some(frame), index, level)
                    }));
                }
                None => listed.push((None, index, 0)),
            }
        }
        let describe = |(frame, concrete, level): &(Option<Virtual>, usize, u32),
                        index: usize|
         -> io::Result<Value> {
            let pc = cx.frames[*concrete].pc;
            let lookup = cx.frames[*concrete].lookup();
            let function = match frame {
                Some(frame) => self.debug.name(frame.unit, frame.function)?,
                None => self.function_at(pc).map(|(_, _, name)| name.to_string()),
            };
            let position = self.frame_view(lookup, *level)?;
            Ok(json!({
                "index": index,
                "function": function,
                "pc": pc,
                "thumb": cx.frames[*concrete].thumb,
                "inline": frame.as_ref().is_some_and(|f| f.inline),
                "file": position.as_ref().map(|p| p.file.clone()),
                "line": position.as_ref().map(|p| p.line),
                "debug_information": frame.is_some(),
            }))
        };
        let frames: Vec<Value> = listed
            .iter()
            .enumerate()
            .map(|(index, frame)| describe(frame, index))
            .collect::<io::Result<_>>()?;
        let selected = listed.get(request.frame as usize).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "no frame {}; {} frames were unwound",
                    request.frame,
                    listed.len()
                ),
            )
        })?;
        let Some(frame) = &selected.0 else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "frame {} at 0x{:08x} has no DWARF debugging information",
                    request.frame, cx.frames[selected.1].pc
                ),
            ));
        };
        let mut reply = json!({
            "frame": frames[request.frame as usize],
            "frames": frames,
            "unwind": {"frames": cx.frames.len(), "end": end},
        });
        match &request.query {
            Query::Frame => {
                let mut variables = Vec::new();
                for found in self.debug.frame_variables(frame)? {
                    let node = cx.variable(frame, &found, request.depth).await;
                    variables.push(node);
                }
                reply["variables"] = variables.into();
            }
            Query::Name(name) => {
                let value = cx.named(frame, name).await?;
                reply["value"] = cx.node(value, request.depth).await;
            }
            Query::Expression(_) => {
                let value = cx.expression(frame, expression.as_ref().unwrap()).await?;
                reply["value"] = cx.node(value, request.depth).await;
            }
        }
        reply["budget"] = json!({"nodes": cx.nodes, "bytes_read": cx.reads.bytes});
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_parse_only_the_restricted_grammar() {
        assert_eq!(
            parse_expression("r->path[2].y").unwrap(),
            Expr::Member(
                Box::new(Expr::Index(
                    Box::new(Expr::Arrow(Box::new(Expr::Name("r".into())), "path".into())),
                    2
                )),
                "y".into()
            )
        );
        assert_eq!(
            parse_expression("*&(ns::value)").unwrap(),
            Expr::Deref(Box::new(Expr::AddressOf(Box::new(Expr::Name(
                "ns::value".into()
            )))))
        );
        assert_eq!(
            parse_expression("a[0x10]").unwrap(),
            Expr::Index(Box::new(Expr::Name("a".into())), 16)
        );
        for rejected in [
            "a + 1", "f()", "a = 1", "(int)a", "a[-1]", "a[b]", "", "a.", "**",
        ] {
            assert!(parse_expression(rejected).is_err(), "{rejected}");
        }
        assert!(parse_expression(&"*".repeat(100).to_string().replace("**", "* *")).is_err());
    }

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
}
