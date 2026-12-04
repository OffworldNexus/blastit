//! The dev-only dbproxy policy exchange (§4.6 step 2, §4.8): the document a save
//! sends, the one-byte ack it waits for, and the warnings a listener-set change
//! owes.

use std::collections::BTreeSet;
#[cfg(feature = "python")]
use std::os::fd::{AsFd, BorrowedFd};
#[cfg(feature = "python")]
use std::sync::atomic::Ordering;
#[cfg(feature = "python")]
use std::time::Duration;

#[cfg(feature = "python")]
use blastit_manifest::Manifest;

#[cfg(feature = "python")]
use crate::child::{Deadline, wait_readable, wait_writable};

use super::Supervisor;

/// How long a `Blastfile` save may hold the supervisor for dbproxy's policy ack
/// (§4.6 step 2).
///
/// The document is small and dbproxy answers before it retires a view, so this
/// is the whole cost a save can add: one hundred milliseconds at worst, after
/// which the old grants stay in force and one `manifest.warning` says so. It is
/// deliberately the design's number, not a guess.
#[cfg(feature = "python")]
pub const POLICY_ACK_TIMEOUT: Duration = Duration::from_millis(100);

impl<'a> Supervisor<'a> {
    /// Replaces dbproxy's whole route-policy map with `manifest`'s grants, and
    /// waits for the one-byte ack (§4.6 step 2, §4.8).
    ///
    /// The channel is the socketpair stage 0 created for this boot, held by
    /// [`super::Adoption::policy`](struct@super::Adoption); it is **never** re-created, so a
    /// save costs no descriptor and no re-bind. `None` is every boot with no
    /// channel (no dbproxy was forked, or the descriptor was not handed over):
    /// there is nothing to refresh and no warning to invent.
    ///
    /// A save whose document changes the **pair set** — a store added or removed
    /// — cannot bind a new socket (they are fixed at boot, §4.8), so it emits one
    /// warning naming the restart *and* still sends the document: the entries
    /// that exist are updated, and the ones that do not can never fail open.
    ///
    /// A document that cannot be built, a write that cannot finish, an ack that
    /// does not arrive inside [`POLICY_ACK_TIMEOUT`] and a `0x01` all take the
    /// same arm: the previous grants stay in force, one `manifest.warning` names
    /// the reason and the restart, and the cycle continues. Dev saves never fail
    /// and never block — the wait is a bounded synchronous exchange
    /// ([`POLICY_ACK_TIMEOUT`], measured in
    /// `the_ack_wait_is_bounded_by_the_design_s_deadline`), the one deviation
    /// from §4.6's `policy_ack` poll state, recorded in this node's `RESULT.md`.
    #[cfg(feature = "python")]
    pub(super) fn refresh_policy(&self, manifest: &Manifest) {
        let Some(adoption) = self.adoption.as_ref() else {
            return;
        };
        // The listener set is a property of the topology, not of the channel: a
        // boot that forked no dbproxy still owes the warning when a save adds a
        // store (and a boot that has one owes it when a save removes one).
        if let Some(changed) = self.changed_pairs(manifest) {
            self.warn(changed);
        }
        // No dbproxy was forked (a boot whose manifest grants nothing on a
        // `postgresql` proxy): there is no reader for the document.
        if adoption.dbproxy.is_none() {
            return;
        }
        let Some(policy) = adoption.policy.as_ref() else {
            return;
        };
        // A channel this image left out of step can never be trusted again: the
        // next ack byte could belong to the document whose ack timed out, so a
        // "swap" would be a report of something that did not happen (§4.6's
        // "never report a success it did not get"). One warning, nothing sent.
        if self.policy_out_of_step.load(Ordering::Relaxed) {
            self.warn(
                "the new grants were not applied; restart blastit dev (an earlier save left \
                 the policy channel out of step, so its message can no longer be attributed)"
                    .to_string(),
            );
            return;
        }

        let outcome = match policy_document(manifest) {
            Ok(document) => exchange_policy(
                policy.as_fd(),
                &document,
                Deadline::after(POLICY_ACK_TIMEOUT),
            ),
            Err(cause) => PolicyOutcome::Broken(cause),
        };
        match outcome {
            PolicyOutcome::Swapped => {}
            PolicyOutcome::Refused(cause) => self.warn(format!(
                "the new grants were not applied; restart blastit dev ({cause})"
            )),
            PolicyOutcome::Broken(cause) => {
                self.policy_out_of_step.store(true, Ordering::Relaxed);
                self.warn(format!(
                    "the new grants were not applied; restart blastit dev ({cause})"
                ));
            }
        }
    }

    /// The one warning a save whose document changes the `(route, proxy)` set
    /// owes (§4.8), or `None` when the set is unchanged.
    #[cfg(feature = "python")]
    fn changed_pairs(&self, manifest: &Manifest) -> Option<String> {
        store_set_warning(&self.boot_pairs, manifest)
    }
}

/// The one warning a save whose document changes the `(route, proxy)` set owes
/// (§4.8: "adding or removing a store emits one `manifest.warning` naming the
/// restart"), or `None` when the set is unchanged.
///
/// The sockets are bound at boot and never re-bound, so a pair the new file adds
/// has no listener to reach it, and a pair it removes leaves a listener whose
/// grants are now empty. The document is still sent afterwards: an entry that
/// exists is applied and an entry that does not is never widened, so this
/// warning never stands in for the refresh and nothing fails open.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
fn store_set_warning(
    boot_pairs: &BTreeSet<(String, String)>,
    manifest: &blastit_manifest::Manifest,
) -> Option<String> {
    let next: BTreeSet<(String, String)> = policy_pairs(manifest).into_iter().collect();
    if next == *boot_pairs {
        return None;
    }
    let added: Vec<String> = next
        .difference(boot_pairs)
        .map(|(route, proxy)| format!("{route}→{proxy}"))
        .collect();
    let removed: Vec<String> = boot_pairs
        .difference(&next)
        .map(|(route, proxy)| format!("{route}→{proxy}"))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    if !added.is_empty() {
        parts.push(format!("added {}", added.join(", ")));
    }
    if !removed.is_empty() {
        parts.push(format!("removed {}", removed.join(", ")));
    }
    Some(format!(
        "the database listener set changed ({}); every socket was bound at boot, so the \
         existing listeners keep serving and the new grants apply only to them — restart \
         blastit dev to bind the new set",
        parts.join("; ")
    ))
}

/// Every `postgresql` proxy the manifest declares, in name order.
fn postgres_proxies(manifest: &blastit_manifest::Manifest) -> Vec<&blastit_manifest::ProxyName> {
    manifest
        .proxies()
        .values()
        .filter(|proxy| proxy.protocol() == blastit_manifest::Protocol::Postgresql)
        .map(blastit_manifest::Proxy::name)
        .collect()
}

/// The `(route, proxy)` pairs `manifest` declares or grants — exactly the set
/// [`policy_document`] carries, and therefore the set stage 1 records as the
/// boot's listeners (`§4.8`).
///
/// A pair exists when the route's effective grants hold it (an empty grant
/// included) or when the route — or an attached group — names the proxy, which
/// is [`crate::stage0::route_declares_proxy`], the same predicate stage 0 bound
/// its sockets with.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub(crate) fn policy_pairs(manifest: &blastit_manifest::Manifest) -> Vec<(String, String)> {
    let proxies = postgres_proxies(manifest);
    let mut pairs = Vec::new();
    for (index, route) in manifest.routes().iter().enumerate() {
        let grants = manifest.effective_grants(index);
        for proxy in proxies.iter().copied() {
            if grants
                .get(proxy)
                .and_then(|grant| grant.as_postgresql())
                .is_none()
                && !crate::stage0::route_declares_proxy(manifest, index, proxy)
            {
                continue;
            }
            pairs.push((route.name().to_string(), proxy.as_str().to_string()));
        }
    }
    pairs
}

/// The dev-only policy document for `manifest` (§4.6 step 2, §4.8).
///
/// `u32 length | JSON`, both little-endian, `{"version":1,"route_policies":[…]}`;
/// one entry per `(route, proxy)` the new manifest **declares or grants** —
/// [`crate::stage0::route_declares_proxy`], the same predicate that bound the
/// sockets at boot — with the crate's own member names and neither `fd` nor
/// `uid` (the boot's identity wins and the socket is never re-bound). It is
/// authoritative: a pair the document does not name evaluates against the empty
/// allowlist, so a route that dropped its block, or a save that removed a
/// grant, can never fail open.
///
/// # Errors
///
/// A one-line reason when the document cannot be encoded or exceeds
/// [`blastit_dbproxy::MAX_POLICY_DOCUMENT`]; it never contains a literal, a
/// parameter or a credential (its members are the manifest's own grant text).
#[cfg(feature = "python")]
fn policy_document(manifest: &Manifest) -> Result<Vec<u8>, String> {
    let proxies = postgres_proxies(manifest);
    let mut policies: Vec<serde_json::Value> = Vec::new();
    for (index, route) in manifest.routes().iter().enumerate() {
        let grants = manifest.effective_grants(index);
        for proxy in proxies.iter().copied() {
            let grant = grants.get(proxy).and_then(|grant| grant.as_postgresql());
            let policy = match grant {
                Some(grant) => serde_json::json!({
                    "route": route.name(),
                    "proxy": proxy.as_str(),
                    "queries": grant.queries(),
                    "transaction_control": grant.transaction_control(),
                    "unrestricted": grant.is_unrestricted(),
                    "tables": grant.tables(),
                }),
                // A route that names the proxy with an empty grant keeps its
                // listener and allows nothing; a route that names nothing at all
                // gets no entry, and an omitted pair denies.
                None if crate::stage0::route_declares_proxy(manifest, index, proxy) => {
                    serde_json::json!({"route": route.name(), "proxy": proxy.as_str()})
                }
                None => continue,
            };
            policies.push(policy);
        }
    }
    let document = serde_json::json!({"version": 1, "route_policies": policies});
    let body =
        serde_json::to_vec(&document).map_err(|err| format!("the policy document: {err}"))?;
    if body.len() > blastit_dbproxy::MAX_POLICY_DOCUMENT {
        return Err(format!(
            "the policy document is {} bytes, more than the {}-byte limit",
            body.len(),
            blastit_dbproxy::MAX_POLICY_DOCUMENT
        ));
    }
    let length = u32::try_from(body.len())
        .map_err(|_| "the policy document is too large to frame".to_string())?;
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&length.to_le_bytes());
    framed.extend_from_slice(&body);
    Ok(framed)
}

/// What one policy exchange did (§4.6 step 2).
///
/// The distinction the design needs is between "the peer answered, and the answer
/// is a refusal" (the stream is in step, the previous grants are in force, a
/// later save may try again) and "the answer cannot be trusted" (a byte was left
/// on the socket, the peer went away, or nothing arrived) — after which no later
/// save may report a swap it did not get.
#[cfg(feature = "python")]
enum PolicyOutcome {
    /// `0x00`: the whole map was replaced.
    Swapped,
    /// `0x01`: the peer refused the document whole, in step.
    Refused(String),
    /// The exchange left the channel in an unknown state.
    Broken(String),
}

/// Writes one already-framed policy document and waits for dbproxy's one-byte
/// ack, both inside `deadline` (§4.6 step 2).
///
/// Non-blocking on a non-blocking socket: a short write waits for writability
/// and the ack for readability, so a dbproxy that stopped reading or answering
/// costs at most the deadline and never a wedged supervisor.
///
/// **Alignment first.** Before writing, a readable byte is an ack nobody waited
/// for — the previous save timed out while dbproxy was still working, so that
/// byte belongs to the *previous* document and cannot answer this one. It is
/// consumed (the stream is then back in step) and reported as [`PolicyOutcome::
/// Broken`], so the save warns instead of reporting a success it did not get. A
/// timeout or a broken read leaves the channel untrusted for the same reason:
/// dbproxy may still be applying the document whose ack never arrived, and the
/// next byte would be attributed to the wrong document.
///
/// # Errors
///
/// A one-line cause naming the stage. It never carries a byte of the document.
#[cfg(feature = "python")]
fn exchange_policy(fd: BorrowedFd<'_>, document: &[u8], deadline: Deadline) -> PolicyOutcome {
    let millis = POLICY_ACK_TIMEOUT.as_millis();
    // The stray-ack check: one non-blocking read before anything is written.
    let mut stray = [0u8; 1];
    match rustix::io::read(fd, &mut stray) {
        Ok(0) => {
            return PolicyOutcome::Broken(
                "dbproxy closed the policy channel before this save".to_string(),
            );
        }
        Ok(_read) => {
            return PolicyOutcome::Broken(format!(
                "an earlier save's policy answer (0x{:02x}) was still unread, so it cannot be \
                 attributed to this document",
                stray[0]
            ));
        }
        Err(rustix::io::Errno::AGAIN) | Err(rustix::io::Errno::INTR) => {}
        Err(err) => {
            return PolicyOutcome::Broken(format!("reading the policy channel: {err}"));
        }
    }
    let mut written = 0;
    while written < document.len() {
        match rustix::io::write(fd, &document[written..]) {
            Ok(0) => {
                return PolicyOutcome::Broken("the policy socket accepted no bytes".to_string());
            }
            Ok(count) => written += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::AGAIN) => {
                let room =
                    !deadline.expired() && matches!(wait_writable(fd, deadline.left()), Ok(true));
                if !room {
                    return PolicyOutcome::Broken(format!(
                        "the document could not be written within {millis} ms"
                    ));
                }
            }
            Err(err) => {
                return PolicyOutcome::Broken(format!("writing the policy document: {err}"));
            }
        }
    }
    let mut ack = [0u8; 1];
    loop {
        match rustix::io::read(fd, &mut ack) {
            Ok(0) => {
                return PolicyOutcome::Broken(
                    "dbproxy closed the policy channel before acknowledging".to_string(),
                );
            }
            Ok(_read) => break,
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::AGAIN) => {
                let ready =
                    !deadline.expired() && matches!(wait_readable(fd, deadline.left()), Ok(true));
                if !ready {
                    return PolicyOutcome::Broken(format!(
                        "dbproxy did not acknowledge within {millis} ms"
                    ));
                }
            }
            Err(err) => return PolicyOutcome::Broken(format!("reading the policy ack: {err}")),
        }
    }
    match ack[0] {
        blastit_dbproxy::ACK_SWAPPED => PolicyOutcome::Swapped,
        blastit_dbproxy::ACK_REFUSED => PolicyOutcome::Refused(
            "dbproxy refused the document, so the previous grants are still in force".to_string(),
        ),
        other => PolicyOutcome::Broken(format!(
            "dbproxy answered the policy document with the unknown byte {other:#04x}"
        )),
    }
}
