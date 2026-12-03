//! Latest wins: of several requests that finish in any order, only the newest may take effect.

use std::sync::atomic::{AtomicU64, Ordering};

/// Proof of when a request began. Compared with [`LatestWins::is_latest`] when it finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

/// Counts the requests of one kind (opening a room, opening a thread), so that a slow request
/// finishing after a newer one began can tell that it is stale and must not install its result.
#[derive(Debug, Default)]
pub struct LatestWins {
    generation: AtomicU64,
}

impl LatestWins {
    /// Begin a request. Every ticket handed out before this one is stale from now on.
    #[must_use]
    pub fn begin(&self) -> Ticket {
        Ticket(self.generation.fetch_add(1, Ordering::SeqCst).wrapping_add(1))
    }

    /// Make every ticket handed out so far stale: what they asked for is no longer wanted.
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Whether no request began, and nothing was cancelled, since `ticket` was handed out.
    #[must_use]
    pub fn is_latest(&self, ticket: Ticket) -> bool {
        self.generation.load(Ordering::SeqCst) == ticket.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_alone_is_the_latest() {
        let opens = LatestWins::default();
        let only = opens.begin();
        assert!(opens.is_latest(only));
    }

    #[test]
    fn a_slow_request_finishing_after_a_newer_one_is_stale() {
        let opens = LatestWins::default();
        let room_a = opens.begin();
        let room_b = opens.begin();
        // B finishes first and installs; then A, the slow one, finishes.
        assert!(opens.is_latest(room_b));
        assert!(!opens.is_latest(room_a), "A must not replace B");
        assert!(opens.is_latest(room_b), "B stays the latest after A is dropped");
    }

    #[test]
    fn only_the_newest_of_many_wins_whatever_order_they_finish_in() {
        let opens = LatestWins::default();
        let tickets: Vec<Ticket> = (0..5).map(|_| opens.begin()).collect();
        let winners: Vec<usize> = (0..5)
            .rev()
            .chain(0..5)
            .filter(|&index| tickets.get(index).is_some_and(|&ticket| opens.is_latest(ticket)))
            .collect();
        assert_eq!(winners, [4, 4]);
    }

    #[test]
    fn a_cancelled_request_does_not_win() {
        let opens = LatestWins::default();
        let thread = opens.begin();
        opens.cancel();
        assert!(!opens.is_latest(thread), "a closed thread must not come back");
        let again = opens.begin();
        assert!(opens.is_latest(again));
    }
}
