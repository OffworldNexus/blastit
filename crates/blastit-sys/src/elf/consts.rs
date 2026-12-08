//! The fixed numbers of the ELF format this reader names: the identification bytes,
//! the symbol types, bindings and visibilities, the reserved section indices, and the
//! bounds every walk keeps. Each value is the one `elf.h` and the loader use.

/// The four bytes every ELF object starts with.
pub(super) const MAGIC: &[u8; 4] = b"\x7fELF";

/// The size of `e_ident`: the part of the header both classes spell identically.
pub(super) const IDENT_LEN: usize = 16;

/// `EI_CLASS`: a 32-bit object.
pub(super) const ELFCLASS32: u8 = 1;

/// `EI_CLASS`: a 64-bit object.
pub(super) const ELFCLASS64: u8 = 2;

/// `EI_DATA`: little-endian. The only byte order this build reads.
pub(super) const ELFDATA2LSB: u8 = 1;

/// `STT_NOTYPE`: a symbol whose type the object does not state.
pub const STT_NOTYPE: u8 = 0;

/// `STT_OBJECT`: a symbol whose value is data.
pub const STT_OBJECT: u8 = 1;

/// `STT_FUNC`: a symbol whose value is code.
pub const STT_FUNC: u8 = 2;

/// `STT_SECTION`: a section's own symbol; a lookup never returns it.
pub const STT_SECTION: u8 = 3;

/// `STT_FILE`: the source file's name; a lookup never returns it.
pub const STT_FILE: u8 = 4;

/// `STT_COMMON`: an uninitialised common symbol.
pub const STT_COMMON: u8 = 5;

/// `STT_TLS`: a thread-local symbol, whose value is an offset into the TLS block.
pub const STT_TLS: u8 = 6;

/// `STT_GNU_IFUNC`: a symbol whose value is a resolver that returns the function.
pub const STT_GNU_IFUNC: u8 = 10;

/// `STB_LOCAL`: a symbol only its own object can bind to; the loader's lookup never
/// returns one.
pub const STB_LOCAL: u8 = 0;

/// `STB_GLOBAL`: a symbol every object in the process can bind to.
pub const STB_GLOBAL: u8 = 1;

/// `STB_WEAK`: a global symbol another definition may override.
pub const STB_WEAK: u8 = 2;

/// `STB_GNU_UNIQUE`: a global symbol the loader binds once per process.
pub const STB_GNU_UNIQUE: u8 = 10;

/// `STV_INTERNAL`: a visibility the object's own code may use, never exported.
pub const STV_INTERNAL: u8 = 1;

/// `STV_HIDDEN`: a visibility no other object in the process can bind to.
pub const STV_HIDDEN: u8 = 2;

/// `SHN_UNDEF`: the symbol is imported, not defined by this object.
pub const SHN_UNDEF: u16 = 0;

/// `SHN_ABS`: the symbol's value is absolute, not an address in a section.
pub const SHN_ABS: u16 = 0xfff1;

/// The largest table any walk in blastit reads into memory: a dynamic array, a
/// symbol table or its string table, or a hash table.
///
/// A `libphp`/`libpython` symbol table is tens of kilobytes; this is the bound that
/// keeps a hostile file from being an allocation.
pub const MAX_TABLE_BYTES: u64 = 64 * 1024 * 1024;

/// The longest name a dynamic entry may point at (`DT_RPATH`, `DT_RUNPATH`,
/// `DT_NEEDED`, `DT_SONAME`).
///
/// A dynamic walk never reads a whole string table: it reads the one NUL-terminated
/// name each entry points at, at most this many bytes of it. A search-path element
/// is a directory name and `PATH_MAX` is 4096, so a name with no NUL inside that
/// window is refused, never read on.
pub const MAX_DYNAMIC_STRING_BYTES: u64 = 4096;

/// The most bytes one dynamic walk may read from its string table, summed over every
/// entry it matches.
///
/// Each matching entry costs a seek and a read of up to
/// [`MAX_DYNAMIC_STRING_BYTES`], and a 1 MiB dynamic array holds about 65 000
/// `DT_RUNPATH` entries: without a total the walk would pay for all of them. A real
/// object carries a handful of search paths, so the budget admits sixteen full
/// windows and refuses the seventeenth.
pub const MAX_DYNAMIC_STRING_TOTAL_BYTES: u64 = 64 * 1024;
