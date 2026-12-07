//! §9.2 #9's immortal marker against real CPython 3.12 to 3.15 (ARCHITECTURE.md §9.2 #9).
//!
//! Each installed CPython is asked how it lays out its own immortal `None`: the
//! low 32 bits of `ob_refcnt` and the `ob_flags` byte at offset 6. [`marker`] for
//! that minor must write exactly those values, so the marker the pass writes is
//! the one the interpreter reads as immortal. 3.15 is the case the marker was
//! extended for, so its probe is asserted like the others, not assumed from 3.14.
//! A minor that is not installed prints a `SKIP` line and passes, as the other
//! interpreter suites do; `BLASTIT_TEST_PYTHON_3<minor>` or
//! `uv python install 3.<minor>` provides it. The boot that writes the marker is
//! checked over the real binary in `crates/blastit/tests/e2e_python_load.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use blastit_view_python::immortal::{Interpreter, Setting, decide, marker};

/// The reads the probe below makes, one line of whitespace-separated fields.
const PROBE: &str = "\
import ctypes, struct, sys, sysconfig
none = id(None)
print(
    sys.version_info[0],
    sys.version_info[1],
    struct.calcsize('P') * 8,
    int(bool(sysconfig.get_config_var('Py_GIL_DISABLED'))),
    int(hasattr(sys, 'getobjects')),
    hex(ctypes.c_uint32.from_address(none).value),
    ctypes.c_uint16.from_address(none + 6).value,
)";

/// What one real interpreter reports about itself and its immortal `None`.
struct Probe {
    major: u8,
    minor: u8,
    pointer_width: u32,
    free_threaded: bool,
    trace_refs: bool,
    /// The low 32 bits of `ob_refcnt` on the immortal `None`.
    low: u32,
    /// The `u16` at offset 6: `ob_flags` on 3.14 and 3.15.
    flags: u16,
}

impl Probe {
    fn interpreter(&self) -> Interpreter {
        Interpreter {
            major: self.major,
            minor: self.minor,
            pointer_width: self.pointer_width,
            little_endian: cfg!(target_endian = "little"),
            free_threaded: self.free_threaded,
            trace_refs: self.trace_refs,
        }
    }
}

/// The CPython 3.`minor` the probe runs under, or `None` when none is installed.
fn cpython(minor: u8) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(format!("BLASTIT_TEST_PYTHON_3{minor}")) {
        return Some(PathBuf::from(path));
    }
    let spec = format!("3.{minor}");
    let found = Command::new("uv")
        .args(["python", "find", "--no-project", spec.as_str()])
        .output()
        .ok()?;
    let path = String::from_utf8(found.stdout).ok()?;
    let path = path.trim();
    (found.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}

/// Runs the probe under `python` and parses its seven fields.
fn probe(python: &Path) -> Probe {
    let out = Command::new(python)
        .args(["-I", "-c", PROBE])
        .output()
        .expect("the interpreter starts");
    assert!(
        out.status.success(),
        "{}: {}",
        python.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("the probe prints UTF-8");
    let fields: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(fields.len(), 7, "the probe prints seven fields: {text:?}");
    let number = |field: &str| field.parse::<u32>().expect("a number");
    Probe {
        major: u8::try_from(number(fields[0])).expect("a major version"),
        minor: u8::try_from(number(fields[1])).expect("a minor version"),
        pointer_width: number(fields[2]),
        free_threaded: number(fields[3]) == 1,
        trace_refs: number(fields[4]) == 1,
        low: u32::from_str_radix(fields[5].trim_start_matches("0x"), 16).expect("hex"),
        flags: u16::try_from(number(fields[6])).expect("a 16-bit flags word"),
    }
}

#[test]
fn an_immortal_object_on_each_installed_cpython_has_the_marker_blastit_writes() {
    for minor in 12..=15 {
        let Some(python) = cpython(minor) else {
            eprintln!(
                "SKIP an_immortal_object_on_each_installed_cpython_has_the_marker_blastit_writes: \
                 no CPython 3.{minor} (uv python install 3.{minor}, or set BLASTIT_TEST_PYTHON_3{minor})"
            );
            continue;
        };
        let real = probe(&python);
        assert_eq!(
            (real.major, real.minor),
            (3, minor),
            "{} is the CPython it was asked for",
            python.display()
        );
        let interpreter = real.interpreter();
        if real.free_threaded || real.trace_refs {
            assert!(
                !decide(&interpreter, Setting::Auto).is_on(),
                "3.{minor}: a build blastit does not know must skip the pass"
            );
            continue;
        }
        assert!(
            decide(&interpreter, Setting::Auto).is_on(),
            "3.{minor} runs the pass by default: {:?}",
            decide(&interpreter, Setting::Auto).reason()
        );

        // CPython's own `_Py_IsImmortal`: the sign bit of the low 32 bits.
        assert_ne!(
            real.low & 0x8000_0000,
            0,
            "3.{minor}: None is immortal, its count {:#x} has the sign bit",
            real.low
        );
        let written = marker(&interpreter);
        assert_eq!(
            real.low, written.refcnt,
            "3.{minor}: the count of an immortal object is the marker blastit writes"
        );
        if written.immortal_flag {
            // `_Py_IMMORTAL_FLAGS` is bit 0 of `ob_flags`.
            assert_ne!(
                real.flags & 0x1,
                0,
                "3.{minor}: ob_flags of an immortal object carries _Py_IMMORTAL_FLAGS, got {:#x}",
                real.flags
            );
        }
    }
}
