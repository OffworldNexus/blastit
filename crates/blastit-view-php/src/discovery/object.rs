//! What the bounded, load-free walk reads from a host `libphp` (`ADR-0010` §3): the
//! symbols the dynamic loader resolves, the `php_version` body and the string it
//! returns. No `dlopen`, no `mmap`: every read goes through `blastit_sys::elf`, and
//! no section header is consulted.

use std::io::{Read, Seek};

use blastit_sys::elf::{Elf, MAX_TABLE_BYTES, STT_FUNC};

use super::version::PhpVersion;

/// `EM_X86_64`: the machine whose `lea`-based `php_version` body is read.
pub const EM_X86_64: u16 = 62;
/// `EM_AARCH64`: the machine whose `adrp`/`add` body is read.
pub const EM_AARCH64: u16 = 183;

/// What the static symbol inspection says about one shared object (`ADR-0010` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZendAbi {
    /// `executor_globals` is defined where the loader resolves it and `tsrm_startup` is
    /// not named: the Non-Thread-Safe build, the only one an embedded worker may load.
    Nts,
    /// `tsrm_startup` is named: a thread-safe (ZTS) build.
    Zts,
    /// Neither symbol is named: not a `libphp` at all.
    NotLibphp,
    /// `executor_globals` is named but the loader does not resolve it to a definition here
    /// (an import, or a definition at an address the loader does not map). Not the NTS build.
    Unresolved,
}

/// What the bounded, load-free walk says about one object (`ADR-0010` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ObjectFacts {
    /// Which Zend build the loader resolves.
    pub(super) abi: ZendAbi,
    /// Whether the loader resolves `php_version` to a definition — the symbol the worker
    /// resolves before `php_module_startup`.
    ///
    /// The answer is the chain winner of `Elf::resolve`: an object that defines it as
    /// `STT_NOTYPE`, or with `st_size == 0`, does resolve it, and refusing it as "exports
    /// no `php_version`" was a false sentence; an import of it does not resolve it. What
    /// the body says is [`ObjectFacts::version`].
    pub(super) exports_php_version: bool,
    /// The compile-time version `php_version()` returns, read from the string its body
    /// points at; `None` when the body is not the shape this walk understands.
    pub(super) version: Option<PhpVersion>,
}

/// Reads the symbols the loader resolves from `file` and — when the path stated no
/// minor — the compile-time version the object carries (`ADR-0010` §3).
///
/// No `dlopen`, no `mmap`: [`blastit_sys::elf`] reads the program headers, the dynamic
/// tables they name and one bounded body at a time, with every offset and length
/// checked, and this walk adds only what a Zend object means. A file that is not a
/// little-endian ELF, has no dynamic segment, or is truncated is an `Err` naming what
/// was wrong, never an object read as "not a libphp".
pub(super) fn inspect_object(file: &mut std::fs::File) -> Result<ObjectFacts, String> {
    let mut elf = Elf::parse(file).map_err(|err| err.to_string())?;
    // `tsrm_startup` is read by name alone, on purpose: an imported `tsrm_startup` still
    // reads as ZTS and refuses the object, which is the safe direction. Every other name
    // here is what the loader resolves to a definition (`blastit_sys::elf::Elf::resolve`).
    let names = elf
        .dynsym_names(MAX_TABLE_BYTES)
        .map_err(|err| err.to_string())?;
    let listed = |name: &str| names.iter().any(|symbol| symbol.name == name);
    let abi = if listed("tsrm_startup") {
        ZendAbi::Zts
    } else if !listed("executor_globals") {
        ZendAbi::NotLibphp
    } else if elf
        .resolve("executor_globals", MAX_TABLE_BYTES)
        .map_err(|err| err.to_string())?
        .is_some()
    {
        ZendAbi::Nts
    } else {
        ZendAbi::Unresolved
    };
    let version_symbol = elf
        .resolve("php_version", MAX_TABLE_BYTES)
        .map_err(|err| err.to_string())?;
    let exports_php_version = version_symbol.is_some();
    let body = version_symbol
        .filter(|symbol| symbol.kind == STT_FUNC)
        .map(|symbol| (symbol.value, symbol.size));
    let version = body.and_then(|symbol| php_version_string(&mut elf, symbol));
    Ok(ObjectFacts {
        abi,
        exports_php_version,
        version,
    })
}

/// The compile-time version `php_version()` returns, read statically.
///
/// The function is `return PHP_VERSION;` in every PHP 8.3+ build: one PC-relative
/// `lea` (`x86_64`) or `adrp`/`add` pair (`aarch64`) whose target is the string in the
/// object's own read-only data — on Alpine it is the `8.4.27` inside the
/// `X-Powered-By: PHP/8.4.27` literal, which is why a search for a bare version string
/// would miss it. Decoding the body is precise: it reads exactly the constant the loader
/// will receive, and anything this walk does not understand is `None` (a refusal),
/// never a guess at a neighbouring library's version.
///
/// Both addresses are mapped through the loader's own `PT_LOAD` ([`Elf::file_span`]),
/// so a spoofed section table cannot point the decode at other bytes.
fn php_version_string(
    elf: &mut Elf<impl Read + Seek>,
    (value, size): (u64, u64),
) -> Option<PhpVersion> {
    // 32 bytes is more than the longest body either decoder reads; a bigger symbol is
    // not a `return <constant>;` and is left to the refusal.
    let (body_offset, body_available) = elf.file_span(value).ok()?;
    let len = usize::try_from(size.min(32).min(body_available))
        .ok()
        .filter(|len| *len > 0)?;
    let body = elf.read(body_offset, len).ok()?;
    let string_vaddr = match elf.machine() {
        EM_X86_64 => decode_x86_64(&body, value)?,
        EM_AARCH64 => decode_aarch64(&body, value)?,
        _ => return None,
    };
    let (string_offset, available) = elf.file_span(string_vaddr).ok()?;
    let wanted = usize::try_from(available.min(32)).ok()?;
    if wanted == 0 {
        return None;
    }
    let bytes = elf.read(string_offset, wanted).ok()?;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let text = std::str::from_utf8(bytes.get(..end)?).ok()?;
    version_prefix(text)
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

/// The target of `php_version`'s body on `aarch64`: `adrp` + `add` with the low 12
/// bits, the PIC sequence a `return <constant>;` compiles to.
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs::File;
    use std::path::PathBuf;

    use super::*;
    use crate::discovery::LIBPHP_PROBES;
    use crate::discovery::search::{PhpSearch, first_existing, library_dirs};

    const FILE: usize = 0x1000;

    /// The host's `libphp`, the one the production search embeds here, and the PHP minor
    /// its path states: the file name (`libphp8.4.so`), or the per-minor directory a
    /// `libphp.so` sits in (`/usr/lib/php84`). A host with none fails, naming every probe
    /// and directory searched and the package to install; it never skips.
    fn host_libphp() -> (PathBuf, PhpVersion) {
        let search = PhpSearch {
            lib_dirs: library_dirs(),
            ..PhpSearch::default()
        };
        let path = first_existing(&search).unwrap_or_else(|| {
            let probes: Vec<String> = LIBPHP_PROBES
                .iter()
                .map(|probe| match probe.per_minor_dir() {
                    Some(dir) => format!("{dir}/{}", probe.name()),
                    None => probe.name().to_owned(),
                })
                .collect();
            panic!(
                "no NTS libphp is installed: searched {probes:?} in {:?}; install one with \
                 `apt install libphp8.4-embed` (or libphp8.3-embed, libphp8.5-embed, libphp8.6-embed)",
                search.lib_dirs
            )
        });
        let version = PhpVersion::parse(&path.to_string_lossy())
            .or_else(|| {
                path.parent()?
                    .file_name()?
                    .to_str()
                    .and_then(PhpVersion::parse_directory)
            })
            .unwrap_or_else(|| {
                panic!(
                    "{} states no PHP minor in its name or directory",
                    path.display()
                )
            });
        (path, version)
    }

    /// A scratch object that is removed when the test ends.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A little-endian ELF64 image written the way a linker lays one out: a
    /// `PT_DYNAMIC` whose `DT_SYMTAB`/`DT_STRTAB`/`DT_HASH` name `dynamic` (every name
    /// defined) when `Some`, and a section table whose `.dynsym` names `sections`
    /// when `Some`.
    fn elf64(dynamic: Option<&[&str]>, sections: Option<&[&str]>) -> Vec<u8> {
        let mut file = vec![0_u8; FILE];
        let mut phdrs = Vec::new();
        if let Some(names) = dynamic {
            let (table, strtab) = dynsym(names);
            let strtab_at = 0x300 + table.len();
            let mut array = Vec::new();
            for (tag, value) in [
                (6_u64, 0x300_u64),
                (5, strtab_at as u64),
                (10, strtab.len() as u64),
                (4, 0x280),
                (0, 0),
            ] {
                array.extend(tag.to_le_bytes());
                array.extend(value.to_le_bytes());
            }
            let hash = sysv(names.len() + 1);
            file[0x200..0x200 + array.len()].copy_from_slice(&array);
            file[0x280..0x280 + hash.len()].copy_from_slice(&hash);
            file[0x300..0x300 + table.len()].copy_from_slice(&table);
            file[strtab_at..strtab_at + strtab.len()].copy_from_slice(&strtab);
            phdrs.push(phdr(1, 0));
            phdrs.push(phdr(2, 0x200));
        }
        let mut shdrs = Vec::new();
        if let Some(names) = sections {
            let (table, strtab) = dynsym(names);
            file[0x800..0x800 + strtab.len()].copy_from_slice(&strtab);
            file[0x900..0x900 + table.len()].copy_from_slice(&table);
            shdrs.push(vec![0_u8; 64]);
            shdrs.push(shdr(3, 0x800, strtab.len() as u64, 0, 0));
            shdrs.push(shdr(11, 0x900, table.len() as u64, 1, 24));
        }
        let shoff = file.len();
        let mut head = vec![0_u8; 64];
        head[..4].copy_from_slice(b"\x7fELF");
        head[4] = 2;
        head[5] = 1;
        head[6] = 1;
        head[0x10..0x12].copy_from_slice(&3_u16.to_le_bytes());
        head[0x12..0x14].copy_from_slice(&62_u16.to_le_bytes());
        head[0x14..0x18].copy_from_slice(&1_u32.to_le_bytes());
        head[0x20..0x28].copy_from_slice(&64_u64.to_le_bytes());
        if !shdrs.is_empty() {
            head[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        }
        head[0x34..0x36].copy_from_slice(&64_u16.to_le_bytes());
        head[0x36..0x38].copy_from_slice(&56_u16.to_le_bytes());
        head[0x38..0x3a].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        head[0x3a..0x3c].copy_from_slice(&64_u16.to_le_bytes());
        head[0x3c..0x3e].copy_from_slice(&(shdrs.len() as u16).to_le_bytes());
        file[..64].copy_from_slice(&head);
        for (index, phdr) in phdrs.iter().enumerate() {
            let at = 64 + index * 56;
            file[at..at + 56].copy_from_slice(phdr);
        }
        if !shdrs.is_empty() {
            file.resize(shoff + shdrs.len() * 64, 0);
            for (index, shdr) in shdrs.iter().enumerate() {
                let at = shoff + index * 64;
                file[at..at + 64].copy_from_slice(shdr);
            }
        }
        file
    }

    /// The null symbol and `names` (defined) as an ELF64 `.dynsym` and its `.dynstr`.
    fn dynsym(names: &[&str]) -> (Vec<u8>, Vec<u8>) {
        let mut strtab = vec![0_u8];
        let mut table = vec![0_u8; 24];
        for (index, name) in names.iter().enumerate() {
            let at = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            let mut symbol = vec![0_u8; 24];
            symbol[0..4].copy_from_slice(&at.to_le_bytes());
            symbol[4] = 0x12;
            symbol[6..8].copy_from_slice(&1_u16.to_le_bytes());
            symbol[8..16].copy_from_slice(&(0x1000 + 0x10 * index as u64).to_le_bytes());
            symbol[16..24].copy_from_slice(&0x10_u64.to_le_bytes());
            table.extend(symbol);
        }
        (table, strtab)
    }

    /// A one-bucket SysV `.hash` over `count` symbols.
    fn sysv(count: usize) -> Vec<u8> {
        let mut words = vec![1_u32, count as u32, u32::from(count > 1)];
        for index in 0..count {
            let next = if index >= 1 && index + 1 < count {
                index + 1
            } else {
                0
            };
            words.push(next as u32);
        }
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    /// A file-backed `PT_LOAD` (`kind` 1) or `PT_DYNAMIC` (`kind` 2) at `offset`.
    fn phdr(kind: u32, offset: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; 56];
        let filesz = if kind == 1 { FILE as u64 } else { 80 };
        bytes[0..4].copy_from_slice(&kind.to_le_bytes());
        bytes[4..8].copy_from_slice(&4_u32.to_le_bytes());
        bytes[8..16].copy_from_slice(&offset.to_le_bytes());
        bytes[16..24].copy_from_slice(&offset.to_le_bytes());
        bytes[24..32].copy_from_slice(&offset.to_le_bytes());
        bytes[32..40].copy_from_slice(&filesz.to_le_bytes());
        bytes[40..48].copy_from_slice(&filesz.to_le_bytes());
        bytes
    }

    /// A 64-byte section header of `kind` at `offset`, `size` bytes long.
    fn shdr(kind: u32, offset: u64, size: u64, link: u32, entsize: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; 64];
        bytes[4..8].copy_from_slice(&kind.to_le_bytes());
        bytes[0x18..0x20].copy_from_slice(&offset.to_le_bytes());
        bytes[0x20..0x28].copy_from_slice(&size.to_le_bytes());
        bytes[0x28..0x2c].copy_from_slice(&link.to_le_bytes());
        bytes[0x38..0x40].copy_from_slice(&entsize.to_le_bytes());
        bytes
    }

    /// Runs the PHP gate's reader over `bytes` written to a scratch file.
    fn inspect(tag: &str, bytes: &[u8]) -> Result<ObjectFacts, String> {
        let path =
            std::env::temp_dir().join(format!("blastit-php-gate-{}-{tag}", std::process::id()));
        std::fs::write(&path, bytes).expect("a scratch object can be written");
        let _scratch = Scratch(path.clone());
        let mut file = File::open(&path).expect("the scratch object opens");
        inspect_object(&mut file)
    }

    #[test]
    fn a_dynamic_table_that_exports_tsrm_startup_is_zts_whatever_the_sections_say() {
        // The loader resolves `tsrm_startup`; the section table names a clean `.dynsym`.
        let facts = inspect("zts", &elf64(Some(&["tsrm_startup"]), Some(&[]))).expect("an ELF");
        assert_eq!(facts.abi, ZendAbi::Zts);
    }

    #[test]
    fn the_host_libphp_is_read_as_nts_with_its_version_when_one_is_installed() {
        // A real distro `libphp`: its loader-mapped `php_version` body must state the
        // minor its path states (the file name, or the per-minor directory).
        let (path, version) = host_libphp();
        let mut file = File::open(&path).expect("an installed libphp can be opened");
        let facts = inspect_object(&mut file).expect("a real libphp is readable");
        assert_eq!(facts.abi, ZendAbi::Nts);
        assert!(facts.exports_php_version);
        assert_eq!(
            facts.version,
            Some(version),
            "{}: its php_version body disagrees with the minor its path states",
            path.display()
        );
    }

    #[test]
    fn a_sysv_nchain_that_stops_short_cannot_hide_tsrm_startup() {
        // Bucket 0 chains symbol 1 to symbol 2, `tsrm_startup`; `nchain` says two. The
        // loader follows the chain and resolves it, so the gate must see the ZTS build.
        let mut bytes = elf64(Some(&["helper", "tsrm_startup"]), None);
        bytes[0x284..0x288].copy_from_slice(&2_u32.to_le_bytes());
        let facts = inspect("nchain", &bytes).expect("an ELF");
        assert_eq!(facts.abi, ZendAbi::Zts);
    }

    #[test]
    fn an_object_with_no_dynamic_segment_is_refused_not_read_as_nts() {
        // `executor_globals` is named only by the sections: the loader resolves nothing.
        let refused = inspect("sections", &elf64(None, Some(&["executor_globals"])));
        assert!(
            refused.is_err(),
            "no PT_DYNAMIC is a refusal, not an NTS: {refused:?}"
        );
    }

    /// One dynamic symbol a test lays out: name, `st_shndx`, `st_value`, `st_size`, `st_info`.
    type Spec = (&'static str, u16, u64, u64, u8);

    /// Where the two `php_version` bodies and their strings sit in the test objects.
    const BODY_84: usize = 0x400;
    const BODY_83: usize = 0x420;
    const STRING_84: usize = 0x500;
    const STRING_83: usize = 0x510;

    /// An ELF64 x86_64 image whose `PT_DYNAMIC` names `specs` through the SysV table
    /// `hash`, with `blobs` (bodies and strings) written at their file offsets and no
    /// section table: exactly what the test states.
    fn image(specs: &[Spec], hash: &[u8], blobs: &[(usize, Vec<u8>)]) -> Vec<u8> {
        let mut strtab = vec![0_u8];
        let mut table = vec![0_u8; 24];
        for (name, shndx, value, size, info) in specs {
            let at = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            let mut symbol = vec![0_u8; 24];
            symbol[0..4].copy_from_slice(&at.to_le_bytes());
            symbol[4] = *info;
            symbol[6..8].copy_from_slice(&shndx.to_le_bytes());
            symbol[8..16].copy_from_slice(&value.to_le_bytes());
            symbol[16..24].copy_from_slice(&size.to_le_bytes());
            table.extend(symbol);
        }
        let strtab_at = 0x300 + table.len();
        let mut array = Vec::new();
        for (entry, value) in [
            (6_u64, 0x300_u64),
            (5, strtab_at as u64),
            (10, strtab.len() as u64),
            (4, 0x280),
            (0, 0),
        ] {
            array.extend(entry.to_le_bytes());
            array.extend(value.to_le_bytes());
        }
        let mut file = vec![0_u8; FILE];
        file[0x200..0x200 + array.len()].copy_from_slice(&array);
        file[0x280..0x280 + hash.len()].copy_from_slice(hash);
        file[0x300..0x300 + table.len()].copy_from_slice(&table);
        file[strtab_at..strtab_at + strtab.len()].copy_from_slice(&strtab);
        for (at, bytes) in blobs {
            file[*at..*at + bytes.len()].copy_from_slice(bytes);
        }
        let mut head = vec![0_u8; 64];
        head[..4].copy_from_slice(b"\x7fELF");
        head[4] = 2;
        head[5] = 1;
        head[6] = 1;
        head[0x10..0x12].copy_from_slice(&3_u16.to_le_bytes());
        head[0x12..0x14].copy_from_slice(&62_u16.to_le_bytes());
        head[0x14..0x18].copy_from_slice(&1_u32.to_le_bytes());
        head[0x20..0x28].copy_from_slice(&64_u64.to_le_bytes());
        head[0x34..0x36].copy_from_slice(&64_u16.to_le_bytes());
        head[0x36..0x38].copy_from_slice(&56_u16.to_le_bytes());
        head[0x38..0x3a].copy_from_slice(&2_u16.to_le_bytes());
        head[0x3a..0x3c].copy_from_slice(&64_u16.to_le_bytes());
        file[..64].copy_from_slice(&head);
        file[64..120].copy_from_slice(&phdr(1, 0));
        file[120..176].copy_from_slice(&phdr(2, 0x200));
        file
    }

    /// A SysV `.hash` with the given `buckets` and `chains`.
    fn sysv_table(buckets: &[u32], chains: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [buckets.len() as u32, chains.len() as u32] {
            bytes.extend(word.to_le_bytes());
        }
        for word in buckets.iter().chain(chains) {
            bytes.extend(word.to_le_bytes());
        }
        bytes
    }

    /// `lea rax, [rip + disp]; ret` at `at`, naming `target`: the body a
    /// `return PHP_VERSION;` compiles to on x86_64.
    fn lea_body(at: usize, target: usize) -> Vec<u8> {
        let disp =
            i32::try_from(target as i64 - (at as i64 + 7)).expect("a test displacement fits i32");
        let mut body = vec![0x48, 0x8d, 0x05];
        body.extend(disp.to_le_bytes());
        body.push(0xc3);
        body
    }

    /// The two `php_version` bodies (8.4 and 8.3) and the strings they return.
    fn php_version_blobs() -> Vec<(usize, Vec<u8>)> {
        vec![
            (BODY_84, lea_body(BODY_84, STRING_84)),
            (BODY_83, lea_body(BODY_83, STRING_83)),
            (STRING_84, b"8.4.1\0".to_vec()),
            (STRING_83, b"8.3.1\0".to_vec()),
        ]
    }

    #[test]
    fn an_extension_that_imports_executor_globals_is_not_an_nts_libphp() {
        // `executor_globals` is an import the loader resolves to nothing here, so the
        // object is not the NTS build, even though it exports `php_version`.
        let specs = [
            ("executor_globals", 0, 0, 0, 0x11),
            ("php_version", 1, BODY_84 as u64, 8, 0x12),
        ];
        let bytes = image(&specs, &sysv(3), &php_version_blobs());
        let facts = inspect("import-globals", &bytes).expect("an ELF");
        assert_ne!(
            facts.abi,
            ZendAbi::Nts,
            "an imported executor_globals is not the NTS build's definition"
        );
    }

    #[test]
    fn an_nts_libphp_that_defines_executor_globals_reads_as_nts_with_its_version() {
        let specs = [
            ("executor_globals", 1, 0x1000, 0x10, 0x11),
            ("php_version", 1, BODY_84 as u64, 8, 0x12),
        ];
        let bytes = image(&specs, &sysv(3), &php_version_blobs());
        let facts = inspect("nts-defined", &bytes).expect("an ELF");
        assert_eq!(facts.abi, ZendAbi::Nts);
        assert!(facts.exports_php_version);
        assert_eq!(facts.version, Some(PhpVersion::new(8, 4)));
    }

    #[test]
    fn two_php_version_symbols_read_the_one_the_hash_chain_resolves_first() {
        // The table lists the 8.4 body first, but the bucket chain runs 3 -> 2 -> 1, so
        // the loader's `php_version` is the 8.3 one.
        let specs = [
            ("executor_globals", 1, 0x1000, 0x10, 0x11),
            ("php_version", 1, BODY_84 as u64, 8, 0x12),
            ("php_version", 1, BODY_83 as u64, 8, 0x12),
        ];
        let hash = sysv_table(&[3], &[0, 0, 1, 2]);
        let bytes = image(&specs, &hash, &php_version_blobs());
        let facts = inspect("chain-winner", &bytes).expect("an ELF");
        assert_eq!(facts.version, Some(PhpVersion::new(8, 3)));
    }

    #[test]
    fn an_imported_tsrm_startup_stays_name_only_so_the_object_reads_as_zts() {
        // The gate stays name-only on `tsrm_startup`: an import still refuses the object as
        // ZTS, which is the safe direction.
        let specs = [
            ("executor_globals", 1, 0x1000, 0x10, 0x11),
            ("tsrm_startup", 0, 0, 0, 0x12),
        ];
        let bytes = image(&specs, &sysv(3), &[]);
        let facts = inspect("tsrm-import", &bytes).expect("an ELF");
        assert_eq!(facts.abi, ZendAbi::Zts);
    }
}
