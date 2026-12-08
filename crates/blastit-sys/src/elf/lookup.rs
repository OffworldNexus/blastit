//! The loader's `dlsym`: which definition a name resolves to in one object.
//!
//! [`Elf::resolve`] answers the question a gate asks of a library: does the loader
//! resolve this name to a definition here? It reads the same `PT_DYNAMIC` the symbol list
//! reads (the `dynamic` module's [`LoaderView`]), searches the hash table the loader
//! searches (`DT_GNU_HASH` when present, else `DT_HASH`, the choice `symbol_count` makes),
//! and walks **only the chain of the name's own bucket**, as `ld.so` does. A chain member
//! whose name matches must pass the binding, visibility and version rules below and
//! glibc's `check_match` ([`loader_accepts`]); the first one that passes is the answer.
//! Nothing else in the table decides it.
//!
//! Two rules here are stricter than the loader's, and both refuse rather than admit:
//!
//! * A winner whose `st_shndx` is `SHN_UNDEF` is **not a definition**, so
//!   [`Elf::resolve`] returns `None` for it. The loader may accept a nonzero-valued
//!   import at that point; refusing it is the safe direction.
//! * A winner whose `st_other` visibility is `STV_HIDDEN` or `STV_INTERNAL` is passed
//!   over. glibc does not clearly skip these in every path, so this build refuses them
//!   rather than admit a name the loader may not export; that is the safe direction.
//!   Only the global, weak and unique bindings are admitted: a `STB_LOCAL` symbol the
//!   chain reaches first is passed over, as glibc's lookup never binds to one.
//!
//! The `DT_VERSYM` rule follows glibc: an entry with the `0x8000` hidden bit is passed
//! over for the unversioned lookup `dlsym` makes. A version table too short for an entry
//! the walk reaches is [`ElfError::VersionTableTruncated`], never an admission.
//!
//! The name-only list ([`Elf::dynsym_names`]) is not a resolution. The PHP gate reads
//! `tsrm_startup` by name alone on purpose: an imported `tsrm_startup` still refuses the
//! object as a thread-safe build, which is the safe direction, so that gate does not
//! need the loader's chain for it.
//!
//! Every read is bounded and one word, one symbol or one name at a time: a GNU chain
//! that never reaches its end inside the file-backed part of its segment is
//! [`ElfError::HashTableTruncated`], and a SysV chain that loops is
//! [`ElfError::CyclicHashChain`]: neither is walked on.

use std::io::{Read, Seek};

use super::dynamic::{DT_GNU_HASH, DT_HASH, DT_STRSZ, DT_STRTAB, DT_SYMTAB, DT_VERSYM, LoaderView};
use super::dynsym::{bind_of, shndx_of, symbol_of, to_usize, visibility_of};
use super::{
    Class, Elf, ElfError, ElfSymbol, SHN_ABS, STB_GLOBAL, STB_GNU_UNIQUE, STB_WEAK, STT_COMMON,
    STT_FUNC, STT_GNU_IFUNC, STT_NOTYPE, STT_OBJECT, STT_TLS, STV_HIDDEN, STV_INTERNAL, le_u16,
    le_u32, le_u64,
};

/// The bit of a `DT_VERSYM` entry that marks a hidden version.
const VERSYM_HIDDEN: u16 = 0x8000;

/// What one lookup searches: the loader's view, the string and symbol tables it names,
/// the name, the `DT_VERSYM` table if the object has one, and the budget its reads may
/// still spend.
struct Scan<'a> {
    class: Class,
    view: &'a LoaderView,
    symtab: u64,
    strtab: u64,
    strsz: u64,
    versym: Option<u64>,
    name: &'a [u8],
    budget: u64,
}

impl<F: Read + Seek> Elf<F> {
    /// The definition the loader resolves `name` to, as `dlsym` would return it.
    ///
    /// `None` when the loader resolves `name` to nothing, **or** to an import
    /// (`SHN_UNDEF`): a gate reads `None` as "not resolved", and an import is never a
    /// definition here. The returned symbol is the first chain member that matched the
    /// name and passed the loader's checks.
    ///
    /// # Errors
    ///
    /// The failures [`Elf::dynsym_symbols`] reports for the dynamic table and its
    /// string table; [`ElfError::NoSymbolHash`], [`ElfError::DuplicateSymbolHash`],
    /// [`ElfError::BloomFilterNotPowerOfTwo`], [`ElfError::BadBloomShift`],
    /// [`ElfError::HashTableTruncated`] and [`ElfError::CyclicHashChain`] for the hash
    /// table; [`ElfError::DuplicateVersionTable`] and [`ElfError::VersionTableTruncated`]
    /// for the version table; and [`ElfError::SymbolNameOutOfRange`] and
    /// [`ElfError::SymbolNamesTooLarge`] for a chain member whose name the walk cannot read
    /// or a walk that has spent `limit` on its reads.
    pub fn resolve(&mut self, name: &str, limit: u64) -> Result<Option<ElfSymbol>, ElfError> {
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
        if strsz > limit {
            return Err(ElfError::SectionTooLarge { size: strsz });
        }
        // The names are read one at a time, from inside this table; checking the whole
        // table is in the file-backed part of its segment here keeps the refusal the same.
        view.file_offset(strtab, strsz)?;
        let versym = view.optional(DT_VERSYM, ElfError::DuplicateVersionTable)?;
        let gnu = view.optional(DT_GNU_HASH, ElfError::DuplicateSymbolHash)?;
        let sysv = view.optional(DT_HASH, ElfError::DuplicateSymbolHash)?;
        let mut scan = Scan {
            class: self.class,
            view: &view,
            symtab,
            strtab,
            strsz,
            versym,
            name: name.as_bytes(),
            budget: limit,
        };
        let winner = match (gnu, sysv) {
            (Some(table), _) => self.gnu_winner(&mut scan, table)?,
            (None, Some(table)) => self.sysv_winner(&mut scan, table, limit)?,
            (None, None) => return Err(ElfError::NoSymbolHash),
        };
        Ok(winner.filter(|symbol| symbol.defined))
    }

    /// The first chain member of the `DT_GNU_HASH` bucket for `scan.name` that the loader
    /// admits, after the bloom filter has said the name may be present at all. Each
    /// header, bloom, bucket and chain word is read on its own, inside the file-backed
    /// part of the table's segment.
    fn gnu_winner(
        &mut self,
        scan: &mut Scan<'_>,
        table: u64,
    ) -> Result<Option<ElfSymbol>, ElfError> {
        let head = self.mapped(scan.view, table, 16)?;
        let buckets = u32_at(&head, 0).ok_or(ElfError::HashTableTruncated)?;
        let symoffset = u32_at(&head, 4).ok_or(ElfError::HashTableTruncated)?;
        let bloom_words = u32_at(&head, 8).ok_or(ElfError::HashTableTruncated)?;
        let shift = u32_at(&head, 12).ok_or(ElfError::HashTableTruncated)?;
        if buckets == 0 {
            return Err(ElfError::NoSymbolHash);
        }
        if !bloom_words.is_power_of_two() {
            return Err(ElfError::BloomFilterNotPowerOfTwo);
        }
        if shift >= 32 {
            return Err(ElfError::BadBloomShift);
        }
        let hash = gnu_hash(scan.name);
        let word_len = if scan.class.is_64() { 8_u64 } else { 4_u64 };
        let bits = if scan.class.is_64() { 64_u32 } else { 32_u32 };
        // The bloom filter: one word, then two bits of it must both be set for the name.
        let word_index = u64::from((hash / bits) & (bloom_words - 1));
        let bloom_at = word_index
            .checked_mul(word_len)
            .and_then(|relative| relative.checked_add(16))
            .and_then(|relative| table.checked_add(relative))
            .ok_or(ElfError::HashTableTruncated)?;
        let word = self.bloom_word(scan.view, bloom_at, scan.class)?;
        let first = hash & (bits - 1);
        let second = (hash >> shift) & (bits - 1);
        if ((word >> first) & (word >> second) & 1) == 0 {
            return Ok(None);
        }
        let buckets_at = u64::from(bloom_words)
            .checked_mul(word_len)
            .and_then(|bloom| bloom.checked_add(16))
            .and_then(|relative| table.checked_add(relative))
            .ok_or(ElfError::HashTableTruncated)?;
        let chains_at = word_offset(buckets_at, u64::from(buckets))?;
        let bucket = self.word32(
            scan.view,
            word_offset(buckets_at, u64::from(hash % buckets))?,
        )?;
        if bucket == 0 {
            return Ok(None);
        }
        let first_chain = bucket
            .checked_sub(symoffset)
            .ok_or(ElfError::HashTableTruncated)?;
        // One step per chain word the file-backed part holds from the bucket's word on: a
        // chain that runs past them is truncated, never walked on.
        let (_, chain_bytes) = scan
            .view
            .file_span(chains_at)
            .map_err(|_| ElfError::HashTableTruncated)?;
        let mut steps_left = (chain_bytes / 4).saturating_sub(u64::from(first_chain));
        let mut index = u64::from(bucket);
        loop {
            if steps_left == 0 {
                return Err(ElfError::HashTableTruncated);
            }
            steps_left -= 1;
            charge(scan, 4)?;
            let chain_index = index
                .checked_sub(u64::from(symoffset))
                .ok_or(ElfError::HashTableTruncated)?;
            let chain = self.word32(scan.view, word_offset(chains_at, chain_index)?)?;
            if (chain ^ hash) >> 1 == 0
                && let Some(symbol) = self.candidate(scan, index)?
            {
                return Ok(Some(symbol));
            }
            if chain & 1 == 1 {
                return Ok(None);
            }
            index = index.checked_add(1).ok_or(ElfError::HashTableTruncated)?;
        }
    }

    /// The first chain member of the `DT_HASH` bucket for `scan.name` that the loader
    /// admits. The chain is walked from its bucket only; each index is one step, and a
    /// walk longer than the table's chain words has looped.
    fn sysv_winner(
        &mut self,
        scan: &mut Scan<'_>,
        table: u64,
        limit: u64,
    ) -> Result<Option<ElfSymbol>, ElfError> {
        let (at, available) = scan.view.file_span(table)?;
        let bytes = self.read(at, to_usize(available.min(limit))?)?;
        let buckets = u32_at(&bytes, 0).ok_or(ElfError::HashTableTruncated)?;
        if buckets == 0 {
            return Err(ElfError::NoSymbolHash);
        }
        let buckets_at = 8;
        let chains_at = word_offset(buckets_at, u64::from(buckets))?;
        let bucket_at = word_offset(buckets_at, u64::from(elf_hash(scan.name) % buckets))?;
        let mut index = u32_at(&bytes, bucket_at).ok_or(ElfError::HashTableTruncated)?;
        let steps_allowed = bytes.len() / 4;
        let mut steps = 0_usize;
        while index != 0 {
            steps += 1;
            if steps > steps_allowed {
                return Err(ElfError::CyclicHashChain);
            }
            if let Some(symbol) = self.candidate(scan, u64::from(index))? {
                return Ok(Some(symbol));
            }
            index = u32_at(&bytes, word_offset(chains_at, u64::from(index))?)
                .ok_or(ElfError::HashTableTruncated)?;
        }
        Ok(None)
    }

    /// The symbol at `index` of the dynamic symbol table, when its name is `scan.name`,
    /// its binding and visibility are ones the loader binds, its version is not hidden
    /// and [`loader_accepts`] admits it. `None` for another name and for a symbol the
    /// loader's checks skip.
    fn candidate(
        &mut self,
        scan: &mut Scan<'_>,
        index: u64,
    ) -> Result<Option<ElfSymbol>, ElfError> {
        let width = scan.class.symbol_entry_size();
        let width_u64 = u64::try_from(width).map_err(|_| ElfError::SectionTooLargeToAddress)?;
        let at = index
            .checked_mul(width_u64)
            .and_then(|relative| scan.symtab.checked_add(relative))
            .ok_or(ElfError::SectionPastEnd)?;
        let file_at = scan.view.file_offset(at, width_u64)?;
        charge(scan, width_u64)?;
        let bytes = self.read(file_at, width)?;
        let offset = le_u32(&bytes, 0).ok_or(ElfError::SymbolNameOutOfRange)?;
        if !self.name_matches(scan, offset)? {
            return Ok(None);
        }
        if !matches!(
            bind_of(scan.class, &bytes),
            STB_GLOBAL | STB_WEAK | STB_GNU_UNIQUE
        ) {
            return Ok(None);
        }
        if matches!(visibility_of(scan.class, &bytes), STV_INTERNAL | STV_HIDDEN) {
            return Ok(None);
        }
        if let Some(table) = scan.versym
            && self.version_hidden(scan, table, index)?
        {
            return Ok(None);
        }
        let shndx = shndx_of(scan.class, &bytes);
        let symbol = symbol_of(scan.class, &bytes, scan.name);
        Ok(loader_accepts(shndx, symbol.value, symbol.kind).then_some(symbol))
    }

    /// Whether the name at `offset` in the string table is `scan.name`, compared the way
    /// glibc's `strcmp` compares it: byte by byte until the first difference, so the wanted
    /// name and its NUL are the only bytes read, and a non-matching name is decided by its
    /// first differing byte. A table that ends before the comparison is decided is
    /// [`ElfError::SymbolNameOutOfRange`]. A wanted name with a NUL in it matches nothing,
    /// as a C string lookup never sees past one.
    fn name_matches(&mut self, scan: &mut Scan<'_>, offset: u32) -> Result<bool, ElfError> {
        if scan.name.contains(&0) {
            return Ok(false);
        }
        let start = u64::from(offset);
        let left = scan
            .strsz
            .checked_sub(start)
            .ok_or(ElfError::SymbolNameOutOfRange)?;
        let want = u64::try_from(scan.name.len())
            .ok()
            .and_then(|len| len.checked_add(1))
            .ok_or(ElfError::SymbolNamesTooLarge)?;
        let len = left.min(want);
        charge(scan, len)?;
        let vaddr = scan
            .strtab
            .checked_add(start)
            .ok_or(ElfError::SymbolNameOutOfRange)?;
        let at = scan.view.file_offset(vaddr, len)?;
        let bytes = self.read(at, to_usize(len)?)?;
        for (index, expected) in scan.name.iter().copied().chain([0]).enumerate() {
            let found = bytes.get(index).ok_or(ElfError::SymbolNameOutOfRange)?;
            if *found != expected {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the `DT_VERSYM` entry of symbol `index` carries the hidden bit. An entry
    /// the table does not hold is [`ElfError::VersionTableTruncated`], never a reason to
    /// admit the symbol.
    fn version_hidden(
        &mut self,
        scan: &Scan<'_>,
        table: u64,
        index: u64,
    ) -> Result<bool, ElfError> {
        let at = index
            .checked_mul(2)
            .and_then(|relative| table.checked_add(relative))
            .ok_or(ElfError::VersionTableTruncated)?;
        let file_at = scan
            .view
            .file_offset(at, 2)
            .map_err(|_| ElfError::VersionTableTruncated)?;
        let bytes = self.read(file_at, 2)?;
        let entry = le_u16(&bytes, 0).ok_or(ElfError::VersionTableTruncated)?;
        Ok(entry & VERSYM_HIDDEN != 0)
    }

    /// `len` bytes at the loader's address `vaddr`, inside the file-backed part of the
    /// `PT_LOAD` that holds them. An address the segment does not hold is
    /// [`ElfError::HashTableTruncated`]: the table it belongs to is cut short.
    fn mapped(&mut self, view: &LoaderView, vaddr: u64, len: u64) -> Result<Vec<u8>, ElfError> {
        let at = view
            .file_offset(vaddr, len)
            .map_err(|_| ElfError::HashTableTruncated)?;
        self.read(at, to_usize(len)?)
    }

    /// The 32-bit hash word at the loader's address `vaddr`.
    fn word32(&mut self, view: &LoaderView, vaddr: u64) -> Result<u32, ElfError> {
        let bytes = self.mapped(view, vaddr, 4)?;
        le_u32(&bytes, 0).ok_or(ElfError::HashTableTruncated)
    }

    /// The bloom word at the loader's address `vaddr`, read at the class's own width.
    fn bloom_word(&mut self, view: &LoaderView, vaddr: u64, class: Class) -> Result<u64, ElfError> {
        if class.is_64() {
            let bytes = self.mapped(view, vaddr, 8)?;
            le_u64(&bytes, 0).ok_or(ElfError::HashTableTruncated)
        } else {
            self.word32(view, vaddr).map(u64::from)
        }
    }
}

/// Spends `len` bytes of the lookup's budget on one read. A walk that has spent all of
/// it is [`ElfError::SymbolNamesTooLarge`], so the reads one lookup makes are bounded by
/// its limit however long the chain is.
fn charge(scan: &mut Scan<'_>, len: u64) -> Result<(), ElfError> {
    scan.budget = scan
        .budget
        .checked_sub(len)
        .ok_or(ElfError::SymbolNamesTooLarge)?;
    Ok(())
}

/// glibc's `check_match` for an unversioned lookup, as `dlsym` makes one.
///
/// A symbol with no value is refused unless it is absolute (`SHN_ABS`) or thread-local
/// (`STT_TLS`): the loader does not map it anywhere. Only the types a lookup returns are
/// admitted (`NOTYPE`, `OBJECT`, `FUNC`, `COMMON`, `TLS`, `GNU_IFUNC`), so a section or a
/// file symbol with the name is never the answer. Whether an undefined symbol is accepted
/// is not decided here: [`Elf::resolve`] refuses every import as a definition.
fn loader_accepts(shndx: u16, value: u64, kind: u8) -> bool {
    let mapped = value != 0 || shndx == SHN_ABS || kind == STT_TLS;
    let allowed = matches!(
        kind,
        STT_NOTYPE | STT_OBJECT | STT_FUNC | STT_COMMON | STT_TLS | STT_GNU_IFUNC
    );
    mapped && allowed
}

/// The `DT_GNU_HASH` of `name`: `h * 33 + c` from 5381, in 32 bits.
fn gnu_hash(name: &[u8]) -> u32 {
    name.iter().fold(5381_u32, |hash, byte| {
        hash.wrapping_mul(33).wrapping_add(u32::from(*byte))
    })
}

/// The `DT_HASH` (SysV ELF) hash of `name`.
fn elf_hash(name: &[u8]) -> u32 {
    let mut hash: u32 = 0;
    for byte in name {
        hash = (hash << 4).wrapping_add(u32::from(*byte));
        let high = hash & 0xf000_0000;
        if high != 0 {
            hash ^= high >> 24;
        }
        hash &= !high;
    }
    hash
}

/// The byte offset of the 32-bit word `index` in an array at `base`.
fn word_offset(base: u64, index: u64) -> Result<u64, ElfError> {
    index
        .checked_mul(4)
        .and_then(|relative| base.checked_add(relative))
        .ok_or(ElfError::HashTableTruncated)
}

/// The little-endian `u32` at a `u64` offset, `None` past the end.
fn u32_at(bytes: &[u8], offset: u64) -> Option<u32> {
    le_u32(bytes, usize::try_from(offset).ok()?)
}
