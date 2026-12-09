//! The parsed ELF image behind `Symbols`: DWARF sections, line table, symbols and the
//! read-only bytes compared with guest memory.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::Arc;

use object::elf::{SHF_ALLOC, SHF_EXECINSTR, SHF_TLS, SHF_WRITE};
use object::{Object, ObjectSection, ObjectSymbol, SectionFlags, SectionKind, SymbolKind};

use crate::lines::LineTable;
use crate::symbols::{ImageSection, Reader, MAX_VERIFIED_BYTES};

/// Everything `Symbols` reads out of an approved build artifact.
pub(super) struct ElfImage {
    pub(super) context: addr2line::Context<Reader>,
    pub(super) symbols: BTreeMap<u64, (String, u64)>,
    pub(super) functions: BTreeMap<u64, (u64, String)>,
    pub(super) modes: BTreeMap<u64, Option<bool>>,
    pub(super) lines: LineTable,
    pub(super) inline_entries: BTreeMap<u32, u32>,
    pub(super) debug_frame: Option<gimli::DebugFrame<Reader>>,
    pub(super) debug: crate::variables::Debug,
    pub(super) sections: Vec<ImageSection>,
    pub(super) verify: Vec<(u32, Arc<[u8]>)>,
    pub(super) build_id: Option<String>,
}

impl ElfImage {
    pub(super) fn parse(bytes: &[u8]) -> io::Result<Self> {
        let file = open_elf(bytes)?;
        let loaded = RefCell::new(HashMap::new());
        let debug = crate::variables::Debug::parse(gimli::Dwarf::load(|section| {
            load_section(&file, &loaded, section)
        })?)?;
        let dwarf = gimli::Dwarf::load(|section| load_section(&file, &loaded, section))?;
        let lines = LineTable::parse(&dwarf)?;
        let inline_entries = crate::lines::inline_entries(&dwarf)?;
        let debug_frame = debug_frame(&file)?;
        let context = addr2line::Context::from_dwarf(dwarf).map_err(io::Error::other)?;
        let image = image_sections(&file)?;
        let tables = symbol_tables(&file);
        Ok(Self {
            context,
            symbols: tables.symbols,
            functions: tables.functions,
            modes: tables.modes,
            lines,
            inline_entries,
            debug_frame,
            debug,
            sections: image.sections,
            verify: image.verify,
            build_id: build_id(&file),
        })
    }
}

/// Parse and sanity-check the ELF header before any section is read.
fn open_elf(bytes: &[u8]) -> io::Result<object::File<'_>> {
    if bytes.len() > 128 << 20 {
        return Err(io::Error::other("ELF exceeds 128 MiB"));
    }
    let file = object::File::parse(bytes).map_err(io::Error::other)?;
    if file.format() != object::BinaryFormat::Elf
        || file.architecture() != object::Architecture::Arm
        || !file.is_little_endian()
    {
        return Err(io::Error::other(
            "expected a little-endian ARM ELF build artifact",
        ));
    }
    Ok(file)
}

/// Load one DWARF section, caching the bytes when several consumers ask for it.
fn load_section(
    file: &object::File<'_>,
    loaded: &RefCell<HashMap<gimli::SectionId, Arc<[u8]>>>,
    section: gimli::SectionId,
) -> io::Result<Reader> {
    if let Some(data) = loaded.borrow().get(&section) {
        return Ok(Reader::new(Arc::clone(data), gimli::RunTimeEndian::Little));
    }
    let data = file
        .section_by_name(section.name())
        .map(|s| s.uncompressed_data())
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    if data.len() > 64 << 20 {
        return Err(io::Error::other("DWARF section exceeds budget"));
    }
    let data: Arc<[u8]> = Arc::from(data.as_ref());
    loaded.borrow_mut().insert(section, Arc::clone(&data));
    Ok(Reader::new(data, gimli::RunTimeEndian::Little))
}

fn debug_frame(file: &object::File<'_>) -> io::Result<Option<gimli::DebugFrame<Reader>>> {
    Ok(file
        .section_by_name(".debug_frame")
        .map(|section| section.uncompressed_data())
        .transpose()
        .map_err(io::Error::other)?
        .filter(|data| !data.is_empty())
        .map(|data| {
            let mut frame = gimli::DebugFrame::from(Reader::new(
                Arc::from(data.as_ref()),
                gimli::RunTimeEndian::Little,
            ));
            frame.set_address_size(4);
            frame
        }))
}

/// Allocated sections and the read-only bytes compared with guest memory.
pub(super) struct ImageSections {
    pub(super) sections: Vec<ImageSection>,
    pub(super) verify: Vec<(u32, Arc<[u8]>)>,
}

fn image_sections(file: &object::File<'_>) -> io::Result<ImageSections> {
    let mut sections = Vec::new();
    let mut verify = Vec::new();
    let mut verified_bytes = 0usize;
    for section in file.sections() {
        let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
            continue;
        };
        // A TLS template is copied per thread. Its .tbss can share a link
        // address with ordinary loaded sections (devkitARM's 3dsx linker script).
        if !sh_flags.contains(SHF_ALLOC) || sh_flags.contains(SHF_TLS) || section.size() == 0 {
            continue;
        }
        let (Ok(address), Ok(size)) = (
            u32::try_from(section.address()),
            u32::try_from(section.size()),
        ) else {
            return Err(io::Error::other(
                "allocated section outside the 32-bit space",
            ));
        };
        if u64::from(address) + u64::from(size) > 1 << 32 {
            return Err(io::Error::other(
                "allocated section outside the 32-bit space",
            ));
        }
        let writable = sh_flags.contains(SHF_WRITE);
        let loaded = section.kind() != SectionKind::UninitializedData;
        let verified = !writable && loaded;
        if verified {
            let data = section.data().map_err(io::Error::other)?;
            if data.len() != size as usize {
                return Err(io::Error::other("section data does not match its size"));
            }
            verified_bytes += data.len();
            if verified_bytes > MAX_VERIFIED_BYTES {
                return Err(io::Error::other(
                    "read-only sections exceed the 16 MiB verification budget",
                ));
            }
            verify.push((address, Arc::from(data)));
        }
        sections.push(ImageSection {
            name: section.name().unwrap_or_default().to_string(),
            address,
            size,
            writable,
            executable: sh_flags.contains(SHF_EXECINSTR),
            verified,
        });
    }
    if verify.is_empty() {
        return Err(io::Error::other(
            "ELF has no read-only loaded section to verify against the guest",
        ));
    }
    sections.sort_by_key(|s| s.address);
    if sections
        .windows(2)
        .any(|w| u64::from(w[0].address) + u64::from(w[0].size) > u64::from(w[1].address))
    {
        return Err(io::Error::other("allocated ELF sections overlap"));
    }
    Ok(ImageSections { sections, verify })
}

/// The symbol, function and ARM mapping-symbol tables.
pub(super) struct SymbolTables {
    pub(super) symbols: BTreeMap<u64, (String, u64)>,
    pub(super) functions: BTreeMap<u64, (u64, String)>,
    pub(super) modes: BTreeMap<u64, Option<bool>>,
}

fn symbol_tables(file: &object::File<'_>) -> SymbolTables {
    let mut symbols = BTreeMap::new();
    let mut functions = BTreeMap::new();
    let mut modes = BTreeMap::new();
    for symbol in file
        .symbols()
        .filter(|s| s.address() <= u64::from(u32::MAX))
    {
        let Ok(name) = symbol.name() else {
            continue;
        };
        // ARM ELF (AAELF32) 5.5.5: $a, $t and $d mark the instruction set that follows.
        let mapping = name.split('.').next().unwrap_or_default();
        if matches!(mapping, "$a" | "$t" | "$d") {
            modes.insert(
                symbol.address(),
                (mapping != "$d").then_some(mapping == "$t"),
            );
            continue;
        }
        if !symbol.is_definition() || name.is_empty() {
            continue;
        }
        let start = symbol.address() & !1;
        symbols.insert(start, (name.to_string(), symbol.size()));
        if symbol.kind() == SymbolKind::Text && symbol.size() > 0 {
            functions.insert(start, (start + symbol.size(), name.to_string()));
        }
    }
    SymbolTables {
        symbols,
        functions,
        modes,
    }
}

fn build_id(file: &object::File<'_>) -> Option<String> {
    file.build_id()
        .ok()
        .flatten()
        .map(|id| id.iter().map(|b| format!("{b:02x}")).collect())
}
