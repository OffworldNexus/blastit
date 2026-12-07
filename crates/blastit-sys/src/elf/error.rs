//! Why an object could not be read: [`ElfError`], one variant per refusal, each one a
//! case this build refuses to inspect rather than a guess about the object.

use std::io;

/// Why an object could not be read.
///
/// Every case is an object this build refuses to inspect, so every case is an `Err`
/// at the caller's boundary; none of them is ever a panic and none of them is ever
/// read as "no such symbol" or "no such segment".
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ElfError {
    /// The first four bytes are not `\x7fELF`, or there are fewer than four.
    #[error("no ELF magic")]
    NoMagic,

    /// The magic is there, but `e_ident` is cut short.
    #[error("it is shorter than an ELF identification")]
    IdentTooShort,

    /// `e_ident[EI_CLASS]` is neither 1 (32-bit) nor 2 (64-bit). The byte stays in
    /// the error for a caller that wants it; the sentence both callers print leaves
    /// it out, because a number a broken file carried is not actionable.
    #[error("not an ELF file: unknown class")]
    UnknownClass(u8),

    /// `e_ident[EI_DATA]` says big-endian.
    #[error("a big-endian ELF object: only little-endian objects are embedded")]
    BigEndian,

    /// The file ends before the header does.
    #[error("the header is truncated")]
    HeaderTruncated,

    /// `e_phentsize` is not the size of one program header of this class. glibc
    /// refuses any other size, so the table is refused rather than read at a stride
    /// the loader would not use.
    #[error("a program header table whose entries are not program headers")]
    ProgramEntriesWrongSize,

    /// `e_phentsize * e_phnum` does not fit a `u64`.
    #[error("the program header table is too large")]
    ProgramTableTooLarge,

    /// `e_phoff + e_phentsize * e_phnum` is past the end of the file.
    #[error("the program header table is past the end of the file")]
    ProgramTablePastEnd,

    /// The bytes read at a program header do not hold every field.
    #[error("a program header is truncated")]
    ProgramHeaderTruncated,

    /// The object has more than one `PT_DYNAMIC`: the loader reads one of them and
    /// this build cannot tell which, so it reads neither.
    #[error("it has more than one dynamic segment")]
    MultipleDynamic,

    /// No `PT_LOAD` maps an address the loader reads from.
    #[error("an address the loader reads from is not mapped by any segment")]
    UnmappedAddress,

    /// More than one `PT_LOAD` maps an address the loader reads from.
    #[error("an address the loader reads from is mapped by more than one segment")]
    AmbiguousAddress,

    /// Dynamic data the loader reads lies outside the file-backed part of its
    /// `PT_LOAD`, in the zero-filled memory the file does not hold.
    #[error("dynamic data lies outside the file-backed part of its segment")]
    OutsideLoadSegment,

    /// Two `PT_LOAD` segments share a page. The loader maps each on whole pages in
    /// order, so the later one replaces the earlier one's bytes in that page.
    #[error("two loadable segments share a page, so the loader maps one over the other")]
    OverlappingLoad,

    /// A `PT_LOAD`'s `p_vaddr` and `p_offset` disagree within a page, which the loader
    /// refuses.
    #[error("a loadable segment's address and file offset are not congruent within a page")]
    UnalignedLoad,

    /// The dynamic array has no `DT_NULL` inside its `PT_DYNAMIC`.
    #[error("its dynamic array has no DT_NULL terminator")]
    UnterminatedDynamic,

    /// The object has no `PT_DYNAMIC` segment: it is static, so the loader resolves no
    /// symbol and has no search path.
    #[error("it has no dynamic segment")]
    NoDynamic,

    /// `e_shentsize` is smaller than a section header.
    #[error("a section header table whose entries are too small")]
    SectionEntriesTooSmall,

    /// `e_shentsize * e_shnum` does not fit a `u64`.
    #[error("the section header table is too large")]
    SectionTableTooLarge,

    /// `e_shoff + e_shentsize * e_shnum` is past the end of the file.
    #[error("the section header table is past the end of the file")]
    SectionTablePastEnd,

    /// A table the walk reads (a dynamic array, a symbol or hash table, a string
    /// table) is larger than the caller's own limit.
    #[error("a {size}-byte table is larger than this build will inspect")]
    SectionTooLarge {
        /// The size the object states.
        size: u64,
    },

    /// A read of `offset + len` overflowed or ran past the end of the file.
    #[error("a table or name runs past the end of the file")]
    SectionPastEnd,

    /// A table's length does not fit this build's `usize`.
    #[error("a table is larger than this build can address")]
    SectionTooLargeToAddress,

    /// The dynamic array names no `DT_STRTAB`.
    #[error("it names no string table")]
    NoDynamicStringTable,

    /// The dynamic array names two `DT_STRTAB` entries.
    #[error("its dynamic array names more than one string table")]
    DuplicateStringTable,

    /// The dynamic array names no `DT_SYMTAB`, so the loader has no symbol table.
    #[error("its dynamic array names no symbol table")]
    NoSymbolTable,

    /// The dynamic array names two `DT_SYMTAB` entries.
    #[error("its dynamic array names more than one symbol table")]
    DuplicateSymbolTable,

    /// The dynamic array names no `DT_STRSZ`, so the loader has no bound for its
    /// string table.
    #[error("its dynamic array names no string table size")]
    NoStringTableSize,

    /// The dynamic array names two `DT_STRSZ` entries.
    #[error("its dynamic array names more than one string table size")]
    DuplicateStringTableSize,

    /// The dynamic array names neither `DT_GNU_HASH` nor `DT_HASH`, so the loader
    /// cannot say how many symbols there are.
    #[error("its dynamic array names no symbol hash table")]
    NoSymbolHash,

    /// The dynamic array names two `DT_GNU_HASH` or two `DT_HASH` entries.
    #[error("its dynamic array names more than one symbol hash table of a kind")]
    DuplicateSymbolHash,

    /// The dynamic array names two `DT_VERSYM` entries, so there is no one symbol
    /// version table the loader could mean.
    #[error("its dynamic array names more than one symbol version table")]
    DuplicateVersionTable,

    /// The symbol version table (`DT_VERSYM`) has no entry for a symbol the walk
    /// reaches, so the loader's version check for that symbol cannot be made.
    #[error("its symbol version table is too short for a symbol the loader reaches")]
    VersionTableTruncated,

    /// The hash table's header, buckets or chain run past the bytes the walk may read,
    /// or a chain never reaches its end inside them.
    #[error("its symbol hash table is truncated")]
    HashTableTruncated,

    /// A SysV `.hash` chain leads back to a symbol it already passed: the loader's walk
    /// for that bucket never reaches `STN_UNDEF`.
    #[error("its symbol hash chain is cyclic")]
    CyclicHashChain,

    /// The `DT_GNU_HASH` bloom filter has a word count that is zero or not a power of
    /// two, so the loader's mask over it is not one this walk can reproduce.
    #[error(
        "its symbol hash table has a malformed Bloom filter size: its word count is zero or not a power of two"
    )]
    BloomFilterNotPowerOfTwo,

    /// The `DT_GNU_HASH` header's Bloom shift is 32 or more. The loader shifts the hash by
    /// this count and the hardware masks it, so the bit it tests is one this walk cannot
    /// reproduce, and the object is refused rather than guessed at.
    #[error("its symbol hash table has a Bloom filter shift of 32 or more")]
    BadBloomShift,

    /// The symbol table and the string table overlap, so one set of bytes would be
    /// read as both.
    #[error("its symbol table and string table overlap")]
    OverlappingDynamicTables,

    /// A symbol's name offset is not a NUL-terminated name inside `DT_STRSZ`: the
    /// walk cannot say which name the loader would compare, so the object is refused.
    #[error("a symbol's name is not inside its string table")]
    SymbolNameOutOfRange,

    /// The symbol names the walk has read have spent the caller's limit: many symbols
    /// name long strings, and the walk refuses rather than copy them all.
    #[error("the symbol names are larger than this build will inspect")]
    SymbolNamesTooLarge,

    /// A dynamic entry's `d_tag` value does not name a string this build can read, or
    /// the names the walk has read so far have spent its
    /// [`super::MAX_DYNAMIC_STRING_TOTAL_BYTES`].
    #[error("a dynamic string entry is not a string this build can read")]
    DynamicString,

    /// `seek`/`read` on the file the caller opened failed.
    #[error("the file could not be read ({0})")]
    Io(#[from] io::Error),
}
