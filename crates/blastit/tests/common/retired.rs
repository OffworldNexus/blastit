//! The settings this release retired, shared by the suites that prove a boot no
//! longer reads them (`e2e_config_removed.rs`, `e2e_prod_refusals.rs`).

/// The `BLASTIT_FQ_*` knobs that were removed, and the retired `BLASTIT_FQ_BURST`,
/// each set to a value the old parsers refused. A boot that sets them starts
/// normally with the built-in values.
pub const RETIRED_FQ: &[(&str, &str)] = &[
    ("BLASTIT_FQ_OUTER_PREFIX_V4", "nonsense"),
    ("BLASTIT_FQ_OUTER_PREFIX_V6", "nonsense"),
    ("BLASTIT_FQ_OUTER_MAX", "nonsense"),
    ("BLASTIT_FQ_INNER_MAX_PER_OUTER", "nonsense"),
    ("BLASTIT_FQ_INNER_MAX", "nonsense"),
    ("BLASTIT_FQ_INNER_HEADERS", "bad;header"),
    ("BLASTIT_FQ_INNER_COOKIES", "bad;cookie"),
    ("BLASTIT_FQ_INNER_INCLUDE_IP", "nonsense"),
    ("BLASTIT_FQ_BURST", "0ms"),
];

/// The one line `BLASTIT_TRUST_FORWARDED` is refused with, in every boot mode.
pub const TRUST_FORWARDED_REFUSAL: &str = "BLASTIT_TRUST_FORWARDED: retired; use \
     BLASTIT_TRUSTED_PROXIES instead (1 meant *, which trusts every peer; 0 meant an empty list)";

/// The sentence a relative `BLASTIT_PHP_SHIM_DIR` is refused with, in `dev` and
/// `check`.
pub const PHP_SHIM_DIR_REFUSAL: &str =
    "BLASTIT_PHP_SHIM_DIR: must be an absolute directory holding the libblastit_php*.so shims";
