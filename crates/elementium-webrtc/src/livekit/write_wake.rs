//! Wakes the publisher's I/O loop as soon as a frame is queued for it.
//!
//! The publisher loop spends nearly all its time blocked reading its UDP socket, for up to
//! 20 ms at a time, and only looks at queued frames between reads. A frame queued just after
//! a read began therefore sat for up to 20 ms (10 ms on average) before it was packetised,
//! and because its RTP time is taken when it is written, frames that arrived evenly left
//! bunched together. That is latency and jitter on every published frame, audio included,
//! and the far end's jitter buffer grows to absorb it.
//!
//! The fix keeps the loop's single blocking read and gives it something to read: a one-byte
//! datagram from a loopback socket of our own, sent when a frame is queued. The loop sees it
//! arrive, recognises its source, discards it, and handles the queued frame at once.
//!
//! Only one wake is outstanding at a time: the flag is set when a wake is sent and cleared by
//! the loop just before it takes queued frames, so a burst of frames costs one datagram.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The sending half, held by whatever queues frames for the publisher.
#[derive(Debug)]
pub struct WriteWake {
    socket: UdpSocket,
    target: SocketAddr,
    pending: Arc<AtomicBool>,
}

/// The loop's half: where wakes come from, and the flag to clear before taking frames.
#[derive(Debug, Clone)]
pub struct WakeReceipt {
    /// The address wakes are sent from. A datagram from here is a wake, never media: nothing
    /// off this machine can send from a loopback address, and no other local socket can hold
    /// this port while we do.
    pub source: SocketAddr,
    pending: Arc<AtomicBool>,
}

impl WriteWake {
    /// A wake for the loop reading `publisher`, which must be bound to all IPv4 interfaces or
    /// to loopback, so that a loopback datagram reaches it.
    ///
    /// # Errors
    /// The loopback socket could not be bound or set non-blocking, or `publisher` has no
    /// local address.
    pub fn for_socket(publisher: &UdpSocket) -> std::io::Result<(Self, WakeReceipt)> {
        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, publisher.local_addr()?.port()));
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        // A full send buffer must not hold up whoever is queueing frames; the loop wakes
        // within 20 ms regardless.
        socket.set_nonblocking(true)?;
        let source = socket.local_addr()?;
        let pending = Arc::new(AtomicBool::new(false));
        Ok((
            Self {
                socket,
                target,
                pending: Arc::clone(&pending),
            },
            WakeReceipt { source, pending },
        ))
    }

    /// Tell the loop a frame is waiting, unless it has already been told and not yet looked.
    pub fn ring(&self) {
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Err(error) = self.socket.send_to(&[0], self.target) {
            // The loop still takes the frame at its next read timeout; only the latency
            // gain is lost. Let the next frame try again.
            self.pending.store(false, Ordering::Release);
            tracing::debug!(%error, "could not wake the publisher loop");
        }
    }
}

impl WakeReceipt {
    /// Called by the loop just before it takes queued frames: a frame queued from here on
    /// needs a new wake.
    pub fn taking_frames(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::net::UdpSocket;
    use std::time::Duration;

    use super::WriteWake;

    fn publisher() -> UdpSocket {
        let socket = UdpSocket::bind("0.0.0.0:0").expect("bind");
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .expect("timeout");
        socket
    }

    /// A ring arrives on the publisher's socket, from the address the loop is told to discard.
    #[test]
    fn a_ring_reaches_the_publisher_socket_from_the_wake_source() {
        let publisher = publisher();
        let (wake, receipt) = WriteWake::for_socket(&publisher).expect("wake");
        wake.ring();
        let mut buf = [0u8; 16];
        let (_, from) = publisher.recv_from(&mut buf).expect("the wake arrives");
        assert_eq!(from, receipt.source);
    }

    /// Frames queued before the loop looks share one wake; once it looks, the next frame
    /// rings again.
    #[test]
    fn rings_coalesce_until_the_loop_takes_frames() {
        let publisher = publisher();
        let (wake, receipt) = WriteWake::for_socket(&publisher).expect("wake");
        let mut buf = [0u8; 16];

        wake.ring();
        wake.ring();
        publisher
            .recv_from(&mut buf)
            .expect("the first wake arrives");
        assert!(
            publisher.recv_from(&mut buf).is_err(),
            "a second ring before the loop looked sends nothing"
        );

        receipt.taking_frames();
        wake.ring();
        publisher
            .recv_from(&mut buf)
            .expect("a ring after the loop looked arrives");
    }
}
