//! What the bounded, load-free walk reads from a host `libphp` (`ADR-0010` §3):
//! the `.dynsym` names, the `php_version` body and the string it returns. No
//! `dlopen`, no `mmap`: every read goes through `blastit_sys::elf`.

use std::io::{Read, Seek};

use blastit_sys::elf::{Elf, MAX_SECTION_BYTES, SHF_ALLOC, SHF_WRITE, STT_FUNC};

use super::version::PhpVersion;

/// `SHT_DYNSYM`: the dynamic symbol table.
///
/// Spelled once, in [`blastit_sys::elf`], and re-exported here because the
/// boot's fixtures build objects out of these names.
pub const SHT_DYNSYM: u32 = blastit_sys::elf::SHT_DYNSYM;
/// `SHT_STRTAB`: a string table.
pub const SHT_STRTAB: u32 = blastit_sys::elf::SHT_STRTAB;
/// `EM_X86_64`: the machine whose `lea`-based `php_version` body is read.
pub const EM_X86_64: u16 = 62;
/// `EM_AARCH64`: the machine whose `adrp`/`add` body is read.
pub const EM_AARCH64: u16 = 183;

/// What the static `.dynsym` inspection says about one shared object
/// (`ADR-0010` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZendAbi {
    /// `executor_globals` is exported and `tsrm_startup` is not: the
    /// Non-Thread-Safe build, the only one an embedded worker may load.
    Nts,
    /// `tsrm_startup` is exported: a thread-safe (ZTS) build.
    Zts,
    /// Neither symbol is exported: not a `libphp` at all.
    NotLibphp,
}

/// What the bounded, load-free walk says about one object (`ADR-0010` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ObjectFacts {
    /// Which Zend build the `.dynsym` names.
    pub(super) abi: ZendAbi,
    /// Whether `php_version` is exported — the symbol the worker resolves before
    /// `php_module_startup`.
    ///
    /// Presence comes from the **name** in the `.dynsym` and nothing else: an
    /// object that exports it as `STT_NOTYPE`, or with `st_size == 0`, does
    /// export it, and refusing it as "exports no `php_version`" was a false
    /// sentence. What the body says is [`ObjectFacts::version`].
    pub(super) exports_php_version: bool,
    /// The compile-time version `php_version()` returns, read from the string
    /// its body points at; `None` when the body is not the shape this walk
    /// understands.
    pub(super) version: Option<PhpVersion>,
}

/// Reads the `.dynsym` of `file` and — when the path stated no minor — the
/// compile-time version the object carries (`ADR-0010` §3).
///
/// No `dlopen`, no `mmap`: [`blastit_sys::elf`] `seek`s/`read`s the header, the
/// section header table and one section at a time with every offset and length
/// bounds-checked, and this walk adds only what a Zend object means — the
/// `.dynsym`, its linked string table, the `php_version` body (bounded) and the
/// string it returns (bounded). A file that is not a little-endian ELF, has no
/// `.dynsym`, or is truncated is an `Err` naming what was wrong.
pub(super) fn inspect_object(file: &mut std::fs::File) -> Result<ObjectFacts, String> {
    let mut elf = Elf::parse(file).map_err(|err| err.to_string())?;
    let symbols = elf
        .dynsym_symbols(MAX_SECTION_BYTES)
        .map_err(|err| err.to_string())?;
    // `blastit_sys::elf` owns the walk and the `st_shndx` rule; what is left here
    // is only "which Zend names matter". PHP's documented rule is presence of
    // the name  — a synthetic gate fixture may state it without a
    // section index — so this filter deliberately does not consult `defined`;
    // the Python loader's gate does.
    let exported = |name: &str| symbols.iter().any(|symbol| symbol.name == name);
    let abi = match (exported("executor_globals"), exported("tsrm_startup")) {
        (true, false) => ZendAbi::Nts,
        (false, false) => ZendAbi::NotLibphp,
        (_, true) => ZendAbi::Zts,
    };
    let body = symbols
        .iter()
        .find(|symbol| symbol.name == "php_version" && symbol.kind == STT_FUNC)
        .map(|symbol| (symbol.value, symbol.size));
    let version = body.and_then(|symbol| php_version_string(&mut elf, symbol));
    Ok(ObjectFacts {
        abi,
        exports_php_version: exported("php_version"),
        version,
    })
}

/// `st_size`: how many bytes the symbol's body occupies.
/// The compile-time version `php_version()` returns, read statically.
///
/// The function is `return PHP_VERSION;` in every PHP 8.3+ build: one
/// PC-relative `lea` (`x86_64`) or `adrp`/`add` pair (`aarch64`) whose target
/// is the string in the object's own read-only data — on Alpine it is the
/// `8.4.27` inside the `X-Powered-By: PHP/8.4.27` literal, which is why a
/// search for a bare version string would miss it. Decoding the body is
/// precise: it reads exactly the constant the loader will receive, and
/// anything this walk does not understand is `None` (a refusal), never a guess
/// at a neighbouring library's version.
fn php_version_string(
    elf: &mut Elf<impl Read + Seek>,
    (value, size): (u64, u64),
) -> Option<PhpVersion> {
    // 32 bytes is more than the longest body either decoder reads; a bigger
    // symbol is not a `return <constant>;` and is left to the refusal.
    let len = usize::try_from(size.min(32)).ok().filter(|len| *len > 0)?;
    let body_offset = vaddr_to_offset(elf, value)?;
    let body = elf.read(body_offset, len).ok()?;
    let string_vaddr = match elf.machine() {
        EM_X86_64 => decode_x86_64(&body, value)?,
        EM_AARCH64 => decode_aarch64(&body, value)?,
        _ => return None,
    };
    let string_offset = vaddr_to_offset(elf, string_vaddr)?;
    let available = usize::try_from(elf.file_len().checked_sub(string_offset)?).ok()?;
    let wanted = available.min(32);
    if wanted == 0 {
        return None;
    }
    let bytes = elf.read(string_offset, wanted).ok()?;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let text = std::str::from_utf8(bytes.get(..end)?).ok()?;
    version_prefix(text)
}

/// The file offset of `vaddr`, from the section that contains it.
///
/// A section's `sh_addr` is its load address and `sh_offset` its file offset;
/// the difference is the mapping, so no program header is needed.
fn vaddr_to_offset(elf: &mut Elf<impl Read + Seek>, vaddr: u64) -> Option<u64> {
    for index in 0..elf.section_count() {
        let section = elf.section(index).ok()?;
        // A body and the constant it returns live in mapped, read-only
        // sections; a pointer into `.data` or `.bss` is not the shape this
        // walk understands.
        if section.flags & SHF_ALLOC == 0 || section.flags & SHF_WRITE != 0 {
            continue;
        }
        let end = section.addr.checked_add(section.size)?;
        if vaddr >= section.addr && vaddr < end {
            return section.offset.checked_add(vaddr.checked_sub(section.addr)?);
        }
    }
    None
}

/// `"8.4.27"` -> PHP 8.4: the first two dot-separated components.
fn version_prefix(text: &str) -> Option<PhpVersion> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse::<u8>().ok()?;
    let minor = parts.next()?.parse::<u8>().ok()?;
    Some(PhpVersion::new(major, minor))
}

/// The target of `php_version`'s body on `x86_64`, when it is the
/// `lea reg,[rip+disp]` a `return <constant>;` compiles to.
pub fn decode_x86_64(body: &[u8], at: u64) -> Option<u64> {
    // `endbr64` is what `-fcf-protection` prefixes to the function.
    let cursor = if body.starts_with(&[0xf3, 0x0f, 0x1e, 0xfa]) {
        4
    } else {
        0
    };
    let rex = *body.get(cursor)?;
    if rex & 0xf8 != 0x48 {
        return None;
    }
    if *body.get(cursor.checked_add(1)?)? != 0x8d {
        return None;
    }
    let modrm = *body.get(cursor.checked_add(2)?)?;
    // mod = 00, rm = 101: `[rip + disp32]`.
    if modrm & 0xc7 != 0x05 {
        return None;
    }
    let at_disp = cursor.checked_add(3)?;
    let disp = i32::from_le_bytes(
        body.get(at_disp..at_disp.checked_add(4)?)?
            .try_into()
            .ok()?,
    );
    let next = at.checked_add(u64::try_from(at_disp.checked_add(4)?).ok()?)?;
    Some(next.wrapping_add_signed(i64::from(disp)))
}

/// The target of `php_version`'s body on `aarch64`: `adrp` + `add` with the
/// low 12 bits, the PIC sequence a `return <constant>;` compiles to.
pub fn decode_aarch64(body: &[u8], at: u64) -> Option<u64> {
    // `bti c` is what `-mbranch-protection` prefixes to the function.
    let mut cursor: usize = if u32::from_le_bytes(body.get(..4)?.try_into().ok()?) == 0xd503_245f {
        4
    } else {
        0
    };
    let adrp = u32::from_le_bytes(body.get(cursor..cursor.checked_add(4)?)?.try_into().ok()?);
    // ADRP: op=1, 10000 in bits 28..24, Rd, immhi, immlo.
    if adrp & 0x9f00_0000 != 0x9000_0000 {
        return None;
    }
    let rd = adrp & 0x1f;
    let immlo = i64::from((adrp >> 29) & 0x3);
    let immhi = i64::from((adrp >> 5) & 0x7_ffff);
    let pages = sign_extend((immhi << 2) | immlo, 21) << 12;
    let page = at.checked_add(u64::try_from(cursor).ok()?)? & !0xfff;
    let base = page.wrapping_add_signed(pages);
    cursor = cursor.checked_add(4)?;
    let add = u32::from_le_bytes(body.get(cursor..cursor.checked_add(4)?)?.try_into().ok()?);
    // ADD (immediate), 64-bit: sf=1, op=0, S=0, 100010, sh, imm12, Rn, Rd.
    if add & 0x7f80_0000 != 0x1100_0000 {
        return None;
    }
    if add & 0x1f != rd || (add >> 5) & 0x1f != rd {
        return None;
    }
    let shift = (add >> 22) & 1;
    let imm12 = u64::from((add >> 10) & 0xfff);
    base.checked_add(imm12.checked_shl(12 * shift)?)
}

/// `value` as a `bits`-wide two's-complement integer.
fn sign_extend(value: i64, bits: u32) -> i64 {
    let shift = 64u32.saturating_sub(bits);
    (value << shift) >> shift
}
