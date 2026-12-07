//! The symbols the dynamic loader resolves: the dynamic symbol table the `PT_DYNAMIC`
//! names, its names from the string table `DT_STRTAB` bounded by `DT_STRSZ`, and the
//! number of symbols the loader's hash table reaches.
//!
//! The loader finds the table through `DT_SYMTAB`, reads each name from `DT_STRTAB`,
//! and learns how many symbols exist from the hash table it searches: `DT_GNU_HASH`
//! when present (the loader prefers it), else `DT_HASH`. A SysV table's `nchain` is
//! not what the loader trusts: it follows every bucket's chain to `STN_UNDEF`, so the
//! count is the larger of `nchain` and the highest symbol those chains reach. This
//! module reads those tables and nothing else, so a spoofed section header cannot add
//! an export or hide one. Every address is mapped through its `PT_LOAD` (the
//! file-backed part only), every length is checked against the caller's limit before
//! it is read, and every table is strided by its class's own width.

use std::io::{Read, Seek};

use super::dynamic::{DT_GNU_HASH, DT_HASH, DT_STRSZ, DT_STRTAB, DT_SYMTAB, LoaderView};
use super::{
    Class, DynSymbol, Elf, ElfError, ElfSymbol, MAX_DYNAMIC_STRING_BYTES, SHN_UNDEF, STB_LOCAL,
    STV_HIDDEN, le_u16, le_u32, le_u64,
};

/// The mark a SysV chain index carries during the walks: not reached yet.
const FRESH: u8 = 0;

/// The mark a chain index carries while the walk in progress is on it.
const IN_WALK: u8 = 1;

/// The mark a chain index carries once an earlier walk has followed it to its end.
const DONE: u8 = 2;

impl<F: Read + Seek> Elf<F> {
    /// Every symbol the loader resolves, with `st_shndx` honoured: `defined` is false for
    /// `SHN_UNDEF`, so an object that merely **imports** a name is never reported as
    /// exporting it.
    ///
    /// The symbol count comes from the loader's hash table, the table is strided by the
    /// class's `Elf*_Sym` width (24 bytes for ELF64, 16 for ELF32), and the table and its
    /// names are read under `limit`: the table is at most `limit` bytes, and the names
    /// together may spend at most `limit` bytes of the string table.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoDynamic`] for no dynamic segment; [`ElfError::NoSymbolTable`],
    /// [`ElfError::NoDynamicStringTable`] and [`ElfError::NoStringTableSize`] for a tag
    /// the loader needs and the array does not name, the `Duplicate*` variants for two of
    /// one; [`ElfError::NoSymbolHash`], [`ElfError::DuplicateSymbolHash`],
    /// [`ElfError::HashTableTruncated`] and [`ElfError::CyclicHashChain`] for the hash
    /// table; [`ElfError::SectionTooLarge`] when the table or its string table exceeds
    /// `limit`; [`ElfError::OverlappingDynamicTables`] when the symbol table and the
    /// names share a byte; [`ElfError::SymbolNameOutOfRange`] when a name is not a
    /// NUL-terminated string within `DT_STRSZ` and [`MAX_DYNAMIC_STRING_BYTES`];
    /// [`ElfError::SymbolNamesTooLarge`] when the names spend `limit`; and the placement
    /// and read failures.
    pub fn dynsym_symbols(&mut self, limit: u64) -> Result<Vec<ElfSymbol>, ElfError> {
        let view = self.loader_view(limit)?;
        let symtab = view.single(
            DT_SYMTAB,
            ElfError::NoSymbolTable,
            ElfError::DuplicateSymbolTable,
        )?;
        let strtab = view.single(
            DT_STRTAB,
            ElfError::NoDynamicStringTable,
            ElfError::DuplicateStringTable,
        )?;
        let strsz = view.single(
            DT_STRSZ,
            ElfError::NoStringTableSize,
            ElfError::DuplicateStringTableSize,
        )?;
        let count = self.symbol_count(&view, limit)?;
        let width = u64::try_from(self.class.symbol_entry_size())
            .map_err(|_| ElfError::SectionTooLargeToAddress)?;
        let table_len = count
            .checked_mul(width)
            .ok_or(ElfError::SectionTooLarge { size: u64::MAX })?;
        if table_len > limit {
            return Err(ElfError::SectionTooLarge { size: table_len });
        }
        if strsz > limit {
            return Err(ElfError::SectionTooLarge { size: strsz });
        }
        if overlaps(symtab, table_len, strtab, strsz) {
            return Err(ElfError::OverlappingDynamicTables);
        }
        let table_at = view.file_offset(symtab, table_len)?;
        let strings_at = view.file_offset(strtab, strsz)?;
        let table = self.read(table_at, to_usize(table_len)?)?;
        let strings = self.read(strings_at, to_usize(strsz)?)?;
        decode(self.class, &table, &strings, limit)
    }

    /// [`Elf::dynsym_symbols`] without the body fields: the shape a gate that only asks
    /// "is this name exported here?" needs.
    ///
    /// # Errors
    ///
    /// Everything [`Elf::dynsym_symbols`] reports.
    pub fn dynsym_names(&mut self, limit: u64) -> Result<Vec<DynSymbol>, ElfError> {
        Ok(self
            .dynsym_symbols(limit)?
            .into_iter()
            .map(|symbol| DynSymbol {
                name: symbol.name,
                defined: symbol.defined,
            })
            .collect())
    }

    /// The number of symbols the loader's hash table says the dynamic table holds.
    ///
    /// `DT_GNU_HASH` is what the loader searches when it is present; otherwise
    /// `DT_HASH`. A table with neither is refused rather than counted some other way.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSymbolHash`] when neither tag is named, [`ElfError::DuplicateSymbolHash`]
    /// for two of one kind, and the failures of the walk over the chosen table.
    fn symbol_count(&mut self, view: &LoaderView, limit: u64) -> Result<u64, ElfError> {
        let gnu = view.optional(DT_GNU_HASH, ElfError::DuplicateSymbolHash)?;
        let sysv = view.optional(DT_HASH, ElfError::DuplicateSymbolHash)?;
        match (gnu, sysv) {
            (Some(table), _) => self.gnu_symbol_count(view, table, limit),
            (None, Some(table)) => self.sysv_symbol_count(view, table, limit),
            (None, None) => Err(ElfError::NoSymbolHash),
        }
    }

    /// The symbol count a SysV `.hash` implies, the way the loader walks it.
    ///
    /// The loader ignores `nchain` for lookups: it starts at each non-empty bucket and
    /// follows the chain word of every symbol it reaches until one is `STN_UNDEF`. So the
    /// count is the larger of `nchain` and one past the highest symbol any chain reaches,
    /// and a symbol the chains reach past `nchain` is one the loader resolves. Each chain
    /// index is visited once across all walks, so the work is linear in the table: a walk
    /// that comes back to a symbol it already passed is [`ElfError::CyclicHashChain`],
    /// and a symbol or chain word outside the hash bytes this walk may read is
    /// [`ElfError::HashTableTruncated`].
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSymbolHash`] for an empty bucket array, [`ElfError::HashTableTruncated`]
    /// when the header, the buckets or a chain index lie outside the readable bytes,
    /// [`ElfError::CyclicHashChain`] for a chain that loops, and the placement and read
    /// failures.
    fn sysv_symbol_count(
        &mut self,
        view: &LoaderView,
        table: u64,
        limit: u64,
    ) -> Result<u64, ElfError> {
        let (at, available) = view.file_span(table)?;
        let bytes = self.read(at, to_usize(available.min(limit))?)?;
        let nbucket = le_u32(&bytes, 0).ok_or(ElfError::HashTableTruncated)?;
        let nchain = le_u32(&bytes, 4).ok_or(ElfError::HashTableTruncated)?;
        if nbucket == 0 {
            return Err(ElfError::NoSymbolHash);
        }
        let chain_at = u64::from(nbucket)
            .checked_mul(4)
            .and_then(|buckets| buckets.checked_add(8))
            .ok_or(ElfError::HashTableTruncated)?;
        let chain_at = to_usize(chain_at)?;
        let buckets = bytes.get(8..chain_at).ok_or(ElfError::HashTableTruncated)?;
        let chains = bytes.get(chain_at..).ok_or(ElfError::HashTableTruncated)?;
        let mut marks = vec![FRESH; chains.len() / 4];
        let mut highest: Option<usize> = None;
        for bucket in buckets.as_chunks::<4>().0 {
            let first = u32::from_le_bytes(*bucket);
            if first == 0 {
                continue;
            }
            let mut index = to_index(first)?;
            let mut walk = Vec::new();
            loop {
                let mark = marks.get_mut(index).ok_or(ElfError::HashTableTruncated)?;
                match *mark {
                    FRESH => *mark = IN_WALK,
                    IN_WALK => return Err(ElfError::CyclicHashChain),
                    _ => break,
                }
                walk.push(index);
                highest = highest.max(Some(index));
                let next = index
                    .checked_mul(4)
                    .and_then(|at| le_u32(chains, at))
                    .ok_or(ElfError::HashTableTruncated)?;
                if next == 0 {
                    break;
                }
                index = to_index(next)?;
            }
            for reached in walk {
                if let Some(mark) = marks.get_mut(reached) {
                    *mark = DONE;
                }
            }
        }
        let reached = highest.map_or(0, |index| {
            u64::try_from(index).map_or(u64::MAX, |index| index.saturating_add(1))
        });
        Ok(u64::from(nchain).max(reached))
    }

    /// The symbol count a `DT_GNU_HASH` implies, the way the loader's chains say it.
    ///
    /// The loader's count is the end of the highest bucket's chain: the walk runs from
    /// the highest bucket's first symbol until a chain word carries its end bit, and the
    /// symbol that word belongs to is the table's last. A table whose buckets hold no
    /// hashed symbol holds exactly `symoffset` symbols. Every chain word is read inside
    /// the one window of hash-table bytes this walk takes, so a chain that never ends
    /// inside it is [`ElfError::HashTableTruncated`], never an unbounded walk.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSymbolHash`] for an empty bucket array, [`ElfError::HashTableTruncated`]
    /// when the header, the buckets or a chain word lie outside the window, and the
    /// placement and read failures.
    fn gnu_symbol_count(
        &mut self,
        view: &LoaderView,
        table: u64,
        limit: u64,
    ) -> Result<u64, ElfError> {
        let at = view.file_offset(table, 16)?;
        let head = self.read(at, 16)?;
        let buckets = le_u32(&head, 0).ok_or(ElfError::HashTableTruncated)?;
        let symoffset = u64::from(le_u32(&head, 4).ok_or(ElfError::HashTableTruncated)?);
        let bloom_words = u64::from(le_u32(&head, 8).ok_or(ElfError::HashTableTruncated)?);
        if buckets == 0 {
            return Err(ElfError::NoSymbolHash);
        }
        let word = if self.class.is_64() { 8 } else { 4 };
        let bloom_len = bloom_words
            .checked_mul(word)
            .ok_or(ElfError::HashTableTruncated)?;
        let buckets_vaddr = table
            .checked_add(16)
            .and_then(|after| after.checked_add(bloom_len))
            .ok_or(ElfError::HashTableTruncated)?;
        let bucket_len = u64::from(buckets)
            .checked_mul(4)
            .ok_or(ElfError::HashTableTruncated)?;
        let (buckets_at, available) = view.file_span(buckets_vaddr)?;
        let window = available.min(limit);
        if window < bucket_len {
            return Err(ElfError::HashTableTruncated);
        }
        let bytes = self.read(buckets_at, to_usize(window)?)?;
        let bucket_bytes = to_usize(bucket_len)?;
        let mut highest = 0_u64;
        let buckets_window = bytes
            .get(..bucket_bytes)
            .ok_or(ElfError::HashTableTruncated)?;
        for bucket in buckets_window.as_chunks::<4>().0 {
            highest = highest.max(u64::from(u32::from_le_bytes(*bucket)));
        }
        if highest < symoffset {
            return Ok(symoffset);
        }
        let chains = bytes
            .get(bucket_bytes..)
            .ok_or(ElfError::HashTableTruncated)?;
        let mut index = highest;
        loop {
            let slot = to_usize(
                index
                    .checked_sub(symoffset)
                    .and_then(|slot| slot.checked_mul(4))
                    .ok_or(ElfError::HashTableTruncated)?,
            )?;
            let chain = le_u32(chains, slot).ok_or(ElfError::HashTableTruncated)?;
            if chain & 1 == 1 {
                return index.checked_add(1).ok_or(ElfError::HashTableTruncated);
            }
            index = index.checked_add(1).ok_or(ElfError::HashTableTruncated)?;
        }
    }
}

/// Whether `[a, a + a_len)` and `[b, b + b_len)` share a byte.
fn overlaps(a: u64, a_len: u64, b: u64, b_len: u64) -> bool {
    a_len > 0 && b_len > 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

/// `len` as this build's `usize`.
pub(super) fn to_usize(len: u64) -> Result<usize, ElfError> {
    usize::try_from(len).map_err(|_| ElfError::SectionTooLargeToAddress)
}

/// A SysV chain index as this build's `usize`.
fn to_index(index: u32) -> Result<usize, ElfError> {
    usize::try_from(index).map_err(|_| ElfError::HashTableTruncated)
}

/// Decodes `table` (strided by the class's width) into symbols, naming each from
/// `strings`, and spending at most `limit` bytes of names across the whole walk.
///
/// A name the string table does not hold as a NUL-terminated string refuses the whole
/// object: the loader would compare bytes this walk cannot name, so no list of symbols
/// it returned would be the loader's.
fn decode(
    class: Class,
    table: &[u8],
    strings: &[u8],
    limit: u64,
) -> Result<Vec<ElfSymbol>, ElfError> {
    let mut budget = limit;
    let mut symbols = Vec::new();
    for symbol in table.chunks_exact(class.symbol_entry_size()) {
        let offset = le_u32(symbol, 0).ok_or(ElfError::SymbolNameOutOfRange)?;
        let name = name_at(strings, offset, &mut budget)?;
        symbols.push(symbol_of(class, symbol, name));
    }
    Ok(symbols)
}

/// The name at `offset` in `strings`.
///
/// The name is searched for inside the at most [`MAX_DYNAMIC_STRING_BYTES`] bytes that
/// follow `offset`, so a name with no NUL in that window, or one that is not inside the
/// string table, is [`ElfError::SymbolNameOutOfRange`]. A name that is found is charged
/// its length against `budget` before it is returned, so the scan of every name, taken
/// together, costs at most the budget: a table of many symbols naming long strings is
/// [`ElfError::SymbolNamesTooLarge`], never a copy of each one.
///
/// # Errors
///
/// [`ElfError::SymbolNameOutOfRange`] and [`ElfError::SymbolNamesTooLarge`] as above.
pub(super) fn name_at<'a>(
    strings: &'a [u8],
    offset: u32,
    budget: &mut u64,
) -> Result<&'a [u8], ElfError> {
    let start = usize::try_from(offset).map_err(|_| ElfError::SymbolNameOutOfRange)?;
    let rest = strings.get(start..).ok_or(ElfError::SymbolNameOutOfRange)?;
    let cap = usize::try_from(MAX_DYNAMIC_STRING_BYTES).unwrap_or(usize::MAX);
    let window = rest
        .get(..rest.len().min(cap))
        .ok_or(ElfError::SymbolNameOutOfRange)?;
    let end = window
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(ElfError::SymbolNameOutOfRange)?;
    let charge = u64::try_from(end + 1).map_err(|_| ElfError::SymbolNamesTooLarge)?;
    *budget = budget
        .checked_sub(charge)
        .ok_or(ElfError::SymbolNamesTooLarge)?;
    window.get(..end).ok_or(ElfError::SymbolNameOutOfRange)
}

/// The offset of `st_info` in one `Elf*_Sym`: byte 4 in ELF64, byte 12 in ELF32.
fn info_offset(class: Class) -> usize {
    match class {
        Class::Elf64 => 4,
        Class::Elf32 => 12,
    }
}

/// The offset of `st_shndx` in one `Elf*_Sym`: byte 6 in ELF64, byte 14 in ELF32.
fn shndx_offset(class: Class) -> usize {
    match class {
        Class::Elf64 => 6,
        Class::Elf32 => 14,
    }
}

/// The offset of `st_other` in one `Elf*_Sym`: byte 5 in ELF64, byte 13 in ELF32.
fn other_offset(class: Class) -> usize {
    match class {
        Class::Elf64 => 5,
        Class::Elf32 => 13,
    }
}

/// The binding (`st_info >> 4`) of one `Elf*_Sym`. A symbol whose bytes do not hold it
/// reads as [`STB_LOCAL`], which the lookup never returns.
pub(super) fn bind_of(class: Class, symbol: &[u8]) -> u8 {
    symbol
        .get(info_offset(class))
        .map_or(STB_LOCAL, |info| info >> 4)
}

/// The visibility (`st_other & 3`) of one `Elf*_Sym`. A symbol whose bytes do not hold
/// it reads as [`STV_HIDDEN`], which the lookup refuses.
pub(super) fn visibility_of(class: Class, symbol: &[u8]) -> u8 {
    symbol
        .get(other_offset(class))
        .map_or(STV_HIDDEN, |other| other & 0x3)
}

/// `st_shndx` of one `Elf*_Sym`: [`SHN_UNDEF`] when the bytes do not hold it.
pub(super) fn shndx_of(class: Class, symbol: &[u8]) -> u16 {
    le_u16(symbol, shndx_offset(class)).unwrap_or(SHN_UNDEF)
}

/// The symbol one `Elf*_Sym` (`symbol`) names `name`, with the fields a gate reads.
///
/// `defined` is `st_shndx != SHN_UNDEF`, so an import is never a definition here; `kind`
/// is the `st_info` type nibble.
pub(super) fn symbol_of(class: Class, symbol: &[u8], name: &[u8]) -> ElfSymbol {
    ElfSymbol {
        name: String::from_utf8_lossy(name).into_owned(),
        defined: shndx_of(class, symbol) != SHN_UNDEF,
        kind: symbol.get(info_offset(class)).copied().unwrap_or(0) & 0x0f,
        value: symbol_value(class, symbol),
        size: symbol_size(class, symbol),
    }
}

/// `st_value` of one `Elf*_Sym`.
fn symbol_value(class: Class, symbol: &[u8]) -> u64 {
    match class {
        Class::Elf64 => le_u64(symbol, 8).unwrap_or(0),
        Class::Elf32 => le_u32(symbol, 4).map(u64::from).unwrap_or(0),
    }
}

/// `st_size` of one `Elf*_Sym`.
fn symbol_size(class: Class, symbol: &[u8]) -> u64 {
    match class {
        Class::Elf64 => le_u64(symbol, 16).unwrap_or(0),
        Class::Elf32 => le_u32(symbol, 8).map(u64::from).unwrap_or(0),
    }
}
