//! The bytes all chunked request bodies may hold at once (ARCHITECTURE.md §2.3).
//!
//! A chunked body is read whole before the scheduler sees it, so it is memory
//! the scheduler's fair queue and credit never get to police. One [`BufferBudget`]
//! is shared by every connection of one front end, created where the server is
//! built and handed to each connection by its constructor, so the bound is on the
//! sum over all connections and not on any one of them. Nothing here is global:
//! the budget is an `Arc` owned by the server, and the capacity is a constructor
//! argument that no environment variable or manifest setting can reach.
//!
//! A [`Reservation`] is one request's share. It grows as the body is decoded and
//! shrinks as the body is forwarded, and it gives back whatever it still holds
//! when it is dropped, however the request ended.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The shared budget of buffered chunked-body bytes.
#[derive(Debug)]
pub struct BufferBudget {
    capacity: usize,
    held: AtomicUsize,
}

impl BufferBudget {
    /// A budget that holds at most `capacity` bytes at once.
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            held: AtomicUsize::new(0),
        })
    }

    /// The most bytes the budget holds at once.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The bytes currently reserved across every connection.
    ///
    /// Bytes are released once they are handed to the channel writer, so up to one
    /// 64 KiB frame per connection sits outside the budget while it is queued.
    /// A slow sender can hold the shared budget until `body_timeout`, with no
    /// per-connection fairness: an accepted trade-off, bounded by that deadline
    /// and by `max_connections`.
    ///
    /// Exposed for tests and for diagnosis, not as a control surface.
    #[doc(hidden)]
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    /// An empty reservation for one request.
    pub fn reservation(self: &Arc<Self>) -> Reservation {
        Reservation {
            budget: Arc::clone(self),
            held: 0,
        }
    }
}

/// One request's share of a [`BufferBudget`].
#[derive(Debug)]
pub struct Reservation {
    budget: Arc<BufferBudget>,
    held: usize,
}

impl Reservation {
    /// Takes `bytes` more from the budget.
    ///
    /// Returns `false`, and takes nothing, when the budget cannot hold them. The
    /// check and the take are one compare-and-swap, so concurrent requests can
    /// never add up to more than the capacity between them.
    pub fn grow(&mut self, bytes: usize) -> bool {
        let mut current = self.budget.held.load(Ordering::Acquire);
        loop {
            let Some(next) = current.checked_add(bytes) else {
                return false;
            };
            if next > self.budget.capacity {
                return false;
            }
            match self.budget.held.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.held += bytes;
                    return true;
                }
                Err(actual) => current = actual,
            }
        }
    }

    /// Gives back `bytes` of this reservation, as they are forwarded on.
    pub fn release(&mut self, bytes: usize) {
        let bytes = bytes.min(self.held);
        self.held -= bytes;
        self.budget.held.fetch_sub(bytes, Ordering::AcqRel);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.release(self.held);
    }
}
