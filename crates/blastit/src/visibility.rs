//! Whether the uids blastit drops to can reach what they need (§2.1, §5.3,
//! §7.2).
//!
//! blastit's other uids are not the owner's: the configuration, the interpreter
//! and the application's code belong to whoever installed them, and a view
//! process — or the child that runs dbproxy — runs as a uid of its own with no
//! supplementary groups. What it may read is therefore not a question the mode
//! bits answer on their own: the *group* class counts when the directory's gid is
//! the uid's own, an ACL counts, and the sticky bit protects nothing. The
//! failures that follow are all bad ones:
//!
//! * a view imports *lazily* — `stringprep` and `encodings.idna` behind Django's
//!   URL parsing, a template, a URLconf that is not in `BLASTIT_PRELOAD` — after
//!   the fork, from a directory nobody has looked at since the server started.
//!   `libpython`'s built-ins keep working, so the app starts, answers the health
//!   probe and serves some requests, and then one view raises
//!   `ModuleNotFoundError: No module named 'stringprep'` on one path and nothing
//!   else;
//! * the child that holds the credentials cannot `execve` dbproxy, and dies
//!   with `Permission denied (os error 13)` — before any of that, with nothing
//!   in the log saying which directory a deployment has to open;
//! * a path on `sys.path` that another uid can *write* — or a directory *above*
//!   one, since the uid can `rmdir` the entry and put its own back — lets one
//!   route plant a module another route imports: the sandbox is the uid, so code
//!   that runs under a route's own uid is code that route's grants apply to —
//!   but which route imports it is not the planter's choice to make.
//!
//! So the checks *ask the kernel*: [`probe`](ask::probe) forks a child, drops it to the uid
//! in question and calls `access(2)` on each path, which is the decision the
//! kernel will make inside a view. Only when a probe cannot run at all (a test
//! run as an ordinary user, a system without `/proc`) does the module fall back
//! to reading the mode bits, and the message says which of the two answered. The
//! child notes each path before it asks, and the parent's deadline — one second,
//! never blocking — kills it if it never answers: a `sys.path` that hangs is a
//! boot that stops and names the path (see [`TimedOut`](ask::TimedOut)), not one that sits
//! there.
//!
//! # What is checked
//!
//! Every path a view imports *through*: the interpreter's prefixes, the standard
//! library, `site-packages`, and the directory the application's own module comes
//! from — read and traversed, [`unreadable`]. A child `execve`s *programs*, so
//! [`unexecutable`] asks the other question. And every path on the interpreter's
//! `sys.path` — its own entries, the working directory, whatever `PYTHONPATH` or
//! a `.pth` file added, a zip file on the path — must be one no uid blastit drops
//! to can write, *and* so must every directory above one up to `/`: [`writable`].
//! A sticky directory above an entry — `/tmp` is the one every deployment has —
//! is the exception, and only when the entry below it belongs to nobody blastit
//! drops to, because the sticky bit stops a uid unlinking or renaming what it does
//! not own.
//! The first path that fails is the one the message names, because it is the one
//! an operator has to change.
//!
//! # Builds without an interpreter
//!
//! A `python`-less build serves no WSGI view, so nothing calls the
//! writability half — [`writable`], [`Writable`](types::Writable) and the helpers behind them —
//! and the read/execute checks keep running for `dbproxy` and the scheduler.
//! Those items stay **compiled** in that build (`cfg_attr(…allow(dead_code))`
//! per item, never a `cfg` on the module): a check that stops being compiled is a
//! check nobody notices changing, and the embedded-PHP worker imports
//! through `sys.path` exactly as a view does.

mod ask;
mod checks;
mod policy;
mod types;
mod wire;

#[cfg(feature = "python")]
pub use checks::writable;
pub use checks::{unexecutable, unreadable};
pub use types::DroppedTo;
