//! The static half of design `R7`: the search paths an ELF object names in its
//! dynamic section, read from the file without loading it.

use std::path::{Path, PathBuf};

use blastit_sys::elf::{Elf, ElfError};

/// `DT_RPATH`: the search path the legacy linker writes for the loader.
const DT_RPATH: u64 = 15;

/// `DT_RUNPATH`: the same for the modern linker (`--enable-new-dtags`).
const DT_RUNPATH: u64 = 29;

/// The largest `PT_DYNAMIC` array this walk will read into memory: a few hundred
/// bytes for a real object. The string table is not bounded here: each name is
/// read on its own (`blastit_sys::elf`), so a stock Node's 7.8 MB `.dynstr` is
/// read as the two search paths it holds.
const MAX_DYNAMIC_ARRAY: u64 = 1024 * 1024;

/// The directories an ELF object's `DT_RPATH`/`DT_RUNPATH` add to the dynamic
/// loader's search path, read from the file itself.
///
/// This is the static half of design `R7`: an object whose search path names a
/// directory a route uid can write is one that uid chooses the `DT_NEEDED`
/// resolution of, so the boot refuses it. The walk reads what the loader reads:
/// the `PT_DYNAMIC` segment, and the `DT_STRTAB` both mapped through their
/// `PT_LOAD`. The section header table is never consulted, so a stripped object
/// is read and a spoofed one cannot hide its search path behind a clean section
/// table. **Nothing is loaded** — no `dlopen`, no `mmap`: the header, the program
/// headers and the dynamic array are `seek`/`read` through [`blastit_sys::elf`],
/// which bounds-checks every offset and length against the file's own length and
/// refuses a truncated or hostile object instead of panicking.
///
/// An object with no `PT_DYNAMIC` is static: it has no search path, and the
/// result is empty.
///
/// # Errors
///
/// A sentence naming what could not be read: a file that is not a little-endian
/// ELF, a program header table that does not fit the file, a dynamic segment the
/// loader's addresses cannot place, and one that is truncated. A search path that
/// cannot be read must never be read as "no search path" — that is the difference
/// between a check and an assumption.
pub fn dynamic_search_paths(path: &Path) -> Result<Vec<String>, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|err| format!("{}: it cannot be read ({err})", path.display()))?;
    let mut elf = Elf::parse(&mut file).map_err(|err| object_error(path, &err))?;
    let entries = match elf.dynamic_strings_any(&[DT_RPATH, DT_RUNPATH], MAX_DYNAMIC_ARRAY) {
        Ok(entries) => entries,
        // A static object has no dynamic segment and so no search path at all; a
        // dynamic entry that is not a string is a refusal, never "nothing".
        Err(ElfError::NoDynamic) => return Ok(Vec::new()),
        Err(err) => return Err(object_error(path, &err)),
    };
    let mut paths = Vec::new();
    for entry in entries {
        paths.extend(entry.split(':').map(ToOwned::to_owned));
    }
    Ok(paths)
}

/// The sentence [`dynamic_search_paths`] prints for a failure in the shared
/// reader.
///
/// The wording of a provenance refusal is this module's: an operator reads "its
/// dynamic section lies outside its segment", and the shared layer's `Display` is
/// only the generic spelling of the same fact.
fn object_error(path: &Path, err: &ElfError) -> String {
    let detail = match err {
        ElfError::Io(err) => return format!("{}: it cannot be read ({err})", path.display()),
        ElfError::NoMagic => "it is not an ELF object (no ELF magic)",
        ElfError::IdentTooShort => "its ELF identification is truncated",
        ElfError::UnknownClass(_) => "it is not an ELF object (unknown class)",
        ElfError::BigEndian => {
            "it is a big-endian ELF object, and only little-endian objects are embedded"
        }
        ElfError::HeaderTruncated => "its ELF header is truncated",
        ElfError::ProgramEntriesWrongSize => {
            "its program header table's entries are not program headers"
        }
        ElfError::OverlappingLoad => {
            "two of its loadable segments share a page, so the loader maps one over the other"
        }
        ElfError::UnalignedLoad => {
            "a loadable segment's address and file offset are not congruent within a page"
        }
        ElfError::ProgramTableTooLarge => "its program header table is too large",
        ElfError::ProgramTablePastEnd => "its program header table is past the end of the file",
        ElfError::ProgramHeaderTruncated => "a program header is truncated",
        ElfError::SectionEntriesTooSmall => {
            "its section header table's entries are too small to be section headers"
        }
        ElfError::SectionTableTooLarge => "its section header table is too large",
        ElfError::SectionTablePastEnd => "its section header table is past the end of the file",
        ElfError::MultipleDynamic => {
            "it has more than one dynamic segment, so its search path is ambiguous"
        }
        ElfError::UnmappedAddress => {
            "its dynamic section is at an address that no loadable segment maps"
        }
        ElfError::AmbiguousAddress => {
            "its dynamic section is at an address that more than one loadable segment maps"
        }
        ElfError::OutsideLoadSegment => {
            "its dynamic section lies outside the file-backed part of its segment"
        }
        ElfError::UnterminatedDynamic => "its dynamic section has no DT_NULL terminator",
        ElfError::NoDynamicStringTable => "its dynamic section names no string table",
        ElfError::DuplicateStringTable => "its dynamic section names more than one string table",
        ElfError::DynamicString => {
            "a DT_RPATH/DT_RUNPATH entry is not a string this build can read"
        }
        other => return format!("{}: {other}", path.display()),
    };
    format!("{}: {detail}", path.display())
}

/// Where one `DT_RPATH`/`DT_RUNPATH` element points, or `None` when the boot
/// cannot resolve it without the loader.
///
/// `$ORIGIN` (and `${ORIGIN}`) is the one token that is decidable statically —
/// it is the directory the object itself was loaded from — so it is expanded.
/// Everything else is refused rather than guessed: `$LIB`, `$PLATFORM`, a bare
/// relative path and the empty element are all resolved by the dynamic loader
/// against state the stage-0 process does not share with the worker.
pub(super) fn resolve_search_entry(entry: &str, origin: Option<&Path>) -> Option<PathBuf> {
    let mut text = entry.to_owned();
    if let Some(origin) = origin {
        let origin = origin.to_string_lossy();
        text = text.replace("${ORIGIN}", &origin);
        text = text.replace("$ORIGIN", &origin);
    }
    if text.is_empty() || text.contains('$') || !Path::new(&text).is_absolute() {
        return None;
    }
    Some(PathBuf::from(text))
}
