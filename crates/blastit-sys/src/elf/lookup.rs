//! The loader's `dlsym`: which definition a name resolves to in one object.
//!
//! [`Elf::resolve`] answers the question a gate asks of a library: does the loader
//! resolve this name to a definition here? It reads the same `PT_DYNAMIC` the symbol list
//! reads (the `dynamic` module's [`LoaderView`]), searches the hash table the loader
//! searches (`DT_GNU_HASH` when present, else `DT_HASH`, the choice `symbol_count` makes),
//! and walks **only the chain of the name's own bucket**, as `ld.so` does. A chain member
//! whose name matches goes through glibc's `check_match` ([`loader_accepts`]); the first
//! one the loader admits is the answer. Nothing else in the table decides it.
//!
//! Two rules here are stricter than the loader's, and both refuse rather than admit:
//!
//! * A winner whose `st_shndx` is `SHN_UNDEF` is **not a definition**, so
//!   [`Elf::resolve`] returns `None` for it. The loader may accept a nonzero-valued
//!   import at that point; refusing it is the safe direction.
//! * The name-only list ([`Elf::dynsym_names`]) is not a resolution. The PHP gate reads
//!   `tsrm_startup` by name alone on purpose: an imported `tsrm_startup` still refuses the
//!   object as a thread-safe build, which is the safe direction, so that gate does not
//!   need the loader's chain for it.
//!
//! Every read is bounded. The hash table is read under the caller's limit, a GNU chain
//! that never reaches its end inside that window is [`ElfError::HashTableTruncated`], and
//! a SysV chain that loops is [`ElfError::CyclicHashChain`]: neither is walked on.

use std::io::{Read, Seek};

use super::dynamic::{DT_GNU_HASH, DT_HASH, DT_STRSZ, DT_STRTAB, DT_SYMTAB, LoaderView};
use super::dynsym::{name_at, shndx_of, symbol_of, to_usize};
use super::{
    Class, Elf, ElfError, ElfSymbol, SHN_ABS, STT_COMMON, STT_FUNC, STT_GNU_IFUNC, STT_NOTYPE,
    STT_OBJECT, STT_TLS, le_u32, le_u64,
};

/// What one lookup searches: the loader's view, the symbol and string tables it names,
/// the name, and the budget the names it compares may still spend.
struct Scan<'a> {
    class: Class,
    view: &'a LoaderView,
    symtab: u64,
    strings: &'a [u8],
    name: &'a [u8],
    budget: u64,
}

impl<F: Read + Seek> Elf<F> {
    /// The definition the loader resolves `name` to, as `dlsym` would return it.
    ///
    /// `None` when the loader resolves `name` to nothing, **or** to an import
    /// (`SHN_UNDEF`): a gate reads `None` as "not resolved", and an import is never a
    /// definition here. The returned symbol is the first chain member that matched the
    /// name and passed the loader's check.
    ///
    /// # Errors
    ///
    /// The failures [`Elf::dynsym_symbols`] reports for the dynamic table and its
    /// string table; [`ElfError::NoSymbolHash`], [`ElfError::DuplicateSymbolHash`],
    /// [`ElfError::BloomFilterNotPowerOfTwo`], [`ElfError::HashTableTruncated`] and
    /// [`ElfError::CyclicHashChain`] for the hash table; and
    /// [`ElfError::SymbolNameOutOfRange`] and [`ElfError::SymbolNamesTooLarge`] for a
    /// chain member whose name the walk cannot read.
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
        let strings_at = view.file_offset(strtab, strsz)?;
        let strings = self.read(strings_at, to_usize(strsz)?)?;
        let gnu = view.optional(DT_GNU_HASH, ElfError::DuplicateSymbolHash)?;
        let sysv = view.optional(DT_HASH, ElfError::DuplicateSymbolHash)?;
        let mut scan = Scan {
            class: self.class,
            view: &view,
            symtab,
            strings: &strings,
            name: name.as_bytes(),
            budget: limit,
        };
        let winner = match (gnu, sysv) {
            (Some(table), _) => self.gnu_winner(&mut scan, table, limit)?,
            (None, Some(table)) => self.sysv_winner(&mut scan, table, limit)?,
            (None, None) => return Err(ElfError::NoSymbolHash),
        };
        Ok(winner.filter(|symbol| symbol.defined))
    }

    /// The first chain member of the `DT_GNU_HASH` bucket for `scan.name` that the loader
    /// admits, after the bloom filter has said the name may be present at all.
    fn gnu_winner(
        &mut self,
        scan: &mut Scan<'_>,
        table: u64,
        limit: u64,
    ) -> Result<Option<ElfSymbol>, ElfError> {
        let (at, available) = scan.view.file_span(table)?;
        let bytes = self.read(at, to_usize(available.min(limit))?)?;
        let buckets = u32_at(&bytes, 0).ok_or(ElfError::HashTableTruncated)?;
        let symoffset = u32_at(&bytes, 4).ok_or(ElfError::HashTableTruncated)?;
        let bloom_words = u32_at(&bytes, 8).ok_or(ElfError::HashTableTruncated)?;
        let shift = u32_at(&bytes, 12).ok_or(ElfError::HashTableTruncated)?;
        if buckets == 0 {
            return Err(ElfError::NoSymbolHash);
        }
        if !bloom_words.is_power_of_two() {
            return Err(ElfError::BloomFilterNotPowerOfTwo);
        }
        let hash = gnu_hash(scan.name);
        let (word_len, bits) = if scan.class.is_64() {
            (8_u64, 64_u32)
        } else {
            (4_u64, 32_u32)
        };
        // The bloom filter: one word, then two bits of it must both be set for the name.
        let word_index = u64::from((hash / bits) & (bloom_words - 1));
        let bloom_at = word_index
            .checked_mul(word_len)
            .and_then(|relative| relative.checked_add(16))
            .ok_or(ElfError::HashTableTruncated)?;
        let word = if scan.class.is_64() {
            u64_at(&bytes, bloom_at)
        } else {
            u32_at(&bytes, bloom_at).map(u64::from)
        }
        .ok_or(ElfError::HashTableTruncated)?;
        let first = hash & (bits - 1);
        let second = hash.checked_shr(shift).unwrap_or(0) & (bits - 1);
        if ((word >> first) & (word >> second) & 1) == 0 {
            return Ok(None);
        }
        let buckets_at = u64::from(bloom_words)
            .checked_mul(word_len)
            .and_then(|bloom| bloom.checked_add(16))
            .ok_or(ElfError::HashTableTruncated)?;
        let chains_at = word_offset(buckets_at, u64::from(buckets))?;
        let bucket = u32_at(&bytes, word_offset(buckets_at, u64::from(hash % buckets))?)
            .ok_or(ElfError::HashTableTruncated)?;
        if bucket == 0 {
            return Ok(None);
        }
        if bucket < symoffset {
            return Err(ElfError::HashTableTruncated);
        }
        let mut index = u64::from(bucket);
        loop {
            let chain_index = index
                .checked_sub(u64::from(symoffset))
                .ok_or(ElfError::HashTableTruncated)?;
            let chain = u32_at(&bytes, word_offset(chains_at, chain_index)?)
                .ok_or(ElfError::HashTableTruncated)?;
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

    /// The symbol at `index` of the dynamic symbol table, when its name is `scan.name` and
    /// [`loader_accepts`] admits it. `None` for another name and for a symbol the loader's
    /// check skips.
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
        let bytes = self.read(file_at, width)?;
        let offset = le_u32(&bytes, 0).ok_or(ElfError::SymbolNameOutOfRange)?;
        let name = name_at(scan.strings, offset, &mut scan.budget)?;
        if name != scan.name {
            return Ok(None);
        }
        let shndx = shndx_of(scan.class, &bytes);
        let symbol = symbol_of(scan.class, &bytes, name);
        Ok(loader_accepts(shndx, symbol.value, symbol.kind).then_some(symbol))
    }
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

/// The little-endian `u64` at a `u64` offset, `None` past the end.
fn u64_at(bytes: &[u8], offset: u64) -> Option<u64> {
    le_u64(bytes, usize::try_from(offset).ok()?)
}
