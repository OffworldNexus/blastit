#!/usr/bin/env bash
# Runs one cargo job at a time per worktree, and leaves evidence when target/debug
# vanishes during a job (#489).
#
#   scripts/cargo-job.sh cargo test -p blastit
#
# Cargo uplifts target/debug/blastit by removing it and hard-linking a new one whenever
# a job builds a different feature set. Two jobs in one worktree (a lead's background
# shell and an implementer, or the two feature sets `make fast-check` alternates) can
# therefore make a running test's binary vanish or change under it. The Makefile runs
# every cargo command of the worktree through this script: the flock serialises them,
# and the tripwire records a missing target/debug or target/debug/blastit when a job
# ends. A bare `cargo` bypasses both.
#
# The lock belongs to this process for the whole command, tests included. A command
# started inside this worktree's locked job (BLASTIT_CARGO_JOB names this worktree, as a
# nested `make` or a test inherits it) runs directly, so a job never waits on itself.
set -euo pipefail

if [ "$#" -eq 0 ]; then
	echo "usage: scripts/cargo-job.sh <command> [args...]" >&2
	exit 2
fi

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "${CARGO_JOB_ROOT:-$script_dir/..}" && pwd -P)
lock="$root/.cargo-job.lock"
log="$root/.cargo-job.log"
tgt=${CARGO_TARGET_DIR:-$root/target}
shown=${tgt#"$root/"}

# "pid comm" for every cargo-side process whose working directory is under the
# worktree, joined by ", ". Read from /proc only, so it costs nothing on a clean run.
cargo_procs() {
	local dir pid cwd comm out=""
	for dir in /proc/[0-9]*; do
		pid=${dir#/proc/}
		cwd=$(readlink "$dir/cwd" 2>/dev/null) || continue
		case "$cwd" in
			"$root" | "$root"/*) ;;
			*) continue ;;
		esac
		comm=$(cat "$dir/comm" 2>/dev/null) || continue
		case "$comm" in
			cargo | rustc | make | rust-analyzer | rustfmt) out="${out:+$out, }$pid $comm" ;;
		esac
	done
	printf '%s' "$out"
}

# The host's rust-cache-sweep (#489) as systemd reports its last run, when the unit is
# loaded. Empty otherwise. It never fails the job: a systemctl that misbehaves names
# nothing.
sweeper_note() {
	local show="" key value load="" start="" stop=""
	command -v systemctl >/dev/null 2>&1 || return 0
	# Without timeout(1) a hung systemctl could block the job: name nothing instead.
	command -v timeout >/dev/null 2>&1 || return 0
	show=$(timeout 5 systemctl show rust-cache-sweep.service -p LoadState \
		-p ExecMainStartTimestamp -p ExecMainExitTimestamp 2>/dev/null) || return 0
	while IFS='=' read -r key value; do
		case "$key" in
		LoadState) load=$value ;;
		ExecMainStartTimestamp) start=$value ;;
		ExecMainExitTimestamp) stop=$value ;;
		esac
	done <<<"$show"
	[ "$load" = loaded ] || return 0
	printf 'sweeper: rust-cache-sweep.service ran %s .. %s' "${start:-n/a}" "${stop:-n/a}"
}

# One TRIPWIRE: the stderr line and one log line, naming what went missing, when the
# job started, and the sweeper's last run when systemd knows the unit.
tripwire() {
	local label=$1 procs sweeper
	echo "TRIPWIRE: $label vanished during: $argv" >&2
	procs=$(cargo_procs)
	sweeper=$(sweeper_note)
	printf '%s TRIPWIRE %s vanished during: %s; processes: %s; job started %s%s\n' \
		"$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$label" "$argv" "${procs:-none}" "$started" \
		"${sweeper:+; $sweeper}" >>"$log" ||
		echo "cargo-job: cannot append to $log" >&2
}

# A job nested in this worktree's locked job: the outer job holds the lock. A value that
# names another worktree is not ours, so this job takes its own lock.
if [ "${BLASTIT_CARGO_JOB:-}" = "$root" ]; then
	exec "$@"
fi

# argv on one line: the holder record, the TRIPWIRE line and the log all print it.
argv=${*//$'\n'/ }

if command -v flock >/dev/null 2>&1; then
	# Append-open keeps the holder's record until this job overwrites it below.
	exec 9>>"$lock" || {
		echo "cargo-job: cannot open $lock" >&2
		exit 1
	}
	if ! flock -n 9; then
		holder=$(cat "$lock" 2>/dev/null || true)
		echo "cargo-job: waiting for ${holder:-an unnamed job} (one cargo job per worktree)" >&2
		flock 9
	fi
	printf '%s %s\n' "$$" "$argv" >"$lock"
	# The target directory's own lock (#489). A job whose CARGO_TARGET_DIR lies outside
	# its root is in the sweeper's reach only through this lock, and two worktrees that
	# share one target directory serialise here. The order is always root, then target,
	# so no two jobs can wait on each other. A target that is the root is that one lock.
	tgt_real=$(mkdir -p "$tgt" && cd "$tgt" && pwd -P) || {
		echo "cargo-job: cannot create $tgt" >&2
		exit 1
	}
	if [ "$tgt_real" != "$root" ]; then
		tgt_lock="$tgt_real/.cargo-job.lock"
		exec 8>>"$tgt_lock" || {
			echo "cargo-job: cannot open $tgt_lock" >&2
			exit 1
		}
		if ! flock -n 8; then
			holder=$(cat "$tgt_lock" 2>/dev/null || true)
			echo "cargo-job: waiting for ${holder:-an unnamed job} (one cargo job per target directory)" >&2
			flock 8
		fi
		printf '%s %s\n' "$$" "$argv" >"$tgt_lock"
	fi
else
	# Without flock(1) (macOS by default) there is no lock to take. The command still
	# runs under the tripwire, which is the evidence for #489.
	echo "cargo-job: no flock(1); cargo jobs are not serialised on this host" >&2
fi
export BLASTIT_CARGO_JOB="$root"
# The job's start, for the tripwire: the sweeper's window is read against it.
started=$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null) || started=unknown

# Measured after the lock: a vanish caused by the job that held the lock before us is
# not ours to report. Existence only: a legitimate rebuild changes the inode.
before_dir=0
before_bin=0
if [ -d "$tgt/debug" ]; then before_dir=1; fi
if [ -e "$tgt/debug/blastit" ]; then before_bin=1; fi

# The command runs as a child, so a signal reaches it. Its descriptors for the job
# locks are closed, so a server it leaves behind cannot hold either lock after this job.
trap 'kill -TERM "$child" 2>/dev/null || true' TERM HUP INT
"$@" 9>&- 8>&- &
child=$!
rc=0
while :; do
	# A trapped signal ends `wait` early while the child still runs: wait again.
	rc=0
	wait "$child" || rc=$?
	kill -0 "$child" 2>/dev/null || break
done

if [ "$before_dir" -eq 1 ] && [ ! -d "$tgt/debug" ]; then
	tripwire "$shown/debug"
elif [ "$before_bin" -eq 1 ] && [ ! -e "$tgt/debug/blastit" ]; then
	tripwire "$shown/debug/blastit"
fi
exit "$rc"
