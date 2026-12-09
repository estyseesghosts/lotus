//! The variable-inspection entry point (lotus#78): frame listing and the
//! three query kinds over a bound image's DWARF.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::io;

use serde_json::{json, Value};

use super::dwarf::{virtuals, Concrete, Virtual};
use super::expression::{invalid, parse_expression};
use super::location::{Cx, Reads};
use super::materialize::{named, unwind, variable};
use super::node::node;
use crate::symbols::Symbols;

/// Guest memory of the stopped process.
pub trait Memory: Send {
    /// Read `length` bytes, at most one 4 KiB page.
    fn read(
        &mut self,
        address: u32,
        length: u32,
    ) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
}

/// Registers of the innermost frame: r0-r15 and the VFP single-precision words.
#[derive(Debug, Clone)]
pub struct Registers {
    /// r0-r15 values, when read.
    pub core: [Option<u32>; 16],
    /// VFP register words, when read.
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
/// What `inspect` answers: the frame, depth and variable query.
pub struct Inspect {
    /// Frame index, 0 is innermost.
    pub frame: u32,
    /// Inlined frames hidden at the innermost frame, as the last source stop showed it.
    pub hidden: u32,
    /// Maximum expansion depth.
    pub depth: u32,
    /// Variable or expression to show.
    pub query: Query,
}

/// Deepest expansion a request may ask for.
pub const MAX_DEPTH: u32 = 8;

/// Frames, variables and values of the stopped guest (lotus#78) for one
/// bound image. The caller guarantees the guest stays stopped.
pub struct VariableInspector<'a> {
    symbols: &'a Symbols,
}

impl<'a> VariableInspector<'a> {
    /// Inspect variables of `symbols`' bound ELF.
    pub fn new(symbols: &'a Symbols) -> Self {
        Self { symbols }
    }

    /// Frames, variables and values of the stopped guest. `registers` and
    /// `thumb` describe the innermost frame; the caller guarantees the guest
    /// stays stopped.
    ///
    /// # Panics
    ///
    /// If an expression query reached the expression arm without a parsed
    /// expression; parsing runs first and returns its error instead.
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
            symbols: self.symbols,
            debug: &self.symbols.debug,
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
        let end = unwind(&mut cx, registers, thumb).await;
        let listed = listed_frames(self.symbols, &cx.frames, request.hidden)?;
        let frames: Vec<Value> = listed
            .iter()
            .enumerate()
            .map(|(index, frame)| describe_frame(self.symbols, &cx.frames, frame, index))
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
        let Some(frame) = &selected.frame else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "frame {} at 0x{:08x} has no DWARF debugging information",
                    request.frame, cx.frames[selected.concrete].pc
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
                for found in super::materialize::frame_variables(&self.symbols.debug, frame)? {
                    let node = variable(&mut cx, frame, &found, request.depth).await;
                    variables.push(node);
                }
                reply["variables"] = variables.into();
            }
            Query::Name(name) => {
                let value = named(&mut cx, frame, name).await?;
                reply["value"] = node(&mut cx, value, request.depth).await;
            }
            Query::Expression(_) => {
                let value = super::materialize::expression(
                    &mut cx,
                    frame,
                    expression
                        .as_ref()
                        .expect("the Expression query arm runs only when parsing produced Some"),
                )
                .await?;
                reply["value"] = node(&mut cx, value, request.depth).await;
            }
        }
        reply["budget"] = json!({"nodes": cx.nodes, "bytes_read": cx.reads.bytes});
        Ok(reply)
    }
}

/// One frame as the reply lists it: function, position and inline state.
/// Returns the JSON object; DWARF lookup failures propagate as .
fn describe_frame(
    symbols: &Symbols,
    frames: &[Concrete],
    frame: &ListedFrame,
    index: usize,
) -> io::Result<Value> {
    let ListedFrame {
        frame,
        concrete,
        level,
    } = frame;
    let pc = frames[*concrete].pc;
    let lookup = frames[*concrete].lookup();
    let function = match frame {
        Some(frame) => symbols.debug.name(frame.unit, frame.function)?,
        None => symbols
            .function_at(pc)
            .map(|location| location.name.to_string()),
    };
    let position = symbols.frame_view(lookup, *level)?;
    Ok(json!({
        "index": index,
        "function": function,
        "pc": pc,
        "thumb": frames[*concrete].thumb,
        "inline": frame.as_ref().is_some_and(|f| f.inline),
        "file": position.as_ref().map(|p| p.file.clone()),
        "line": position.as_ref().map(|p| p.line),
        "debug_information": frame.is_some(),
    }))
}

/// One listed frame: its inline frame (if any), the concrete frame it came
/// from and the inline level.
struct ListedFrame {
    frame: Option<Virtual>,
    concrete: usize,
    level: u32,
}

/// Frames as a user counts them: each inlined subroutine is a frame.
///  inlined frames are dropped at the innermost concrete frame.
/// Returns (frame, concrete index, level) per listed frame. Never panics.
fn listed_frames(
    symbols: &Symbols,
    frames: &[Concrete],
    hidden: u32,
) -> io::Result<Vec<ListedFrame>> {
    // Frames as a user counts them: each inlined subroutine is a frame.
    let mut listed: Vec<ListedFrame> = Vec::new();
    for (index, concrete) in frames.iter().enumerate() {
        let chain = symbols.debug.chain(u64::from(concrete.lookup()))?;
        match chain {
            Some(chain) => {
                let mut frames = virtuals(index, chain);
                if index == 0 {
                    let hidden = (hidden as usize).min(frames.len().saturating_sub(1));
                    frames.drain(..hidden);
                }
                listed.extend(frames.into_iter().map(|frame| {
                    let level = frame.level;
                    ListedFrame {
                        frame: Some(frame),
                        concrete: index,
                        level,
                    }
                }));
            }
            None => listed.push(ListedFrame {
                frame: None,
                concrete: index,
                level: 0,
            }),
        }
    }
    Ok(listed)
}
