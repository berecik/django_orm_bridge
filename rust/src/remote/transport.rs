//! What carries the protocol's text: a [`Transport`] (a WebSocket in practice), and
//! [`loopback`], two transports joined in this process.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use crate::store::MaybeSend;

/// Why a transport could not send or receive.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    message: String,
}

impl TransportError {
    /// An error with its message.
    pub fn new(message: impl Into<String>) -> TransportError {
        TransportError {
            message: message.into(),
        }
    }

    /// The message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A connection that carries text messages both ways, in order (a WebSocket's text frames).
///
/// The futures are `Send` except on `wasm32` ([`MaybeSend`]); an implementation writes them as
/// `async fn`s. **`recv` must be cancel-safe**: the client's reading loop drops a pending `recv`
/// to send a request, so dropping its future before it completes must lose no message (a
/// channel's or a WebSocket stream's `next()` is so).
pub trait Transport: MaybeSend {
    /// Sends one message.
    fn send(
        &mut self,
        text: String,
    ) -> impl Future<Output = Result<(), TransportError>> + MaybeSend;

    /// The next message; `None` when the other side closed the connection.
    fn recv(&mut self) -> impl Future<Output = Result<Option<String>, TransportError>> + MaybeSend;

    /// Closes the connection in good order (a WebSocket's close frame), when the client's store
    /// is dropped or the server ends. The default does nothing: dropping the transport closes it.
    fn close(&mut self) -> impl Future<Output = ()> + MaybeSend {
        async {}
    }
}

/// Two [`Transport`]s joined in this process: what one sends the other receives, in order. For
/// tests (a scripted peer) and for a client and a server in one process. Dropping one end closes
/// the connection: the other receives what was already sent, then `None`, and its sends fail. The
/// queues are unbounded: a send never waits, so the back-pressure a WebSocket gives (its buffer
/// filling) does not exist here; `serve` still bounds what it holds (`Limits::in_flight`).
pub fn loopback() -> (Loopback, Loopback) {
    let a = Arc::new(Mutex::new(Queue::default()));
    let b = Arc::new(Mutex::new(Queue::default()));
    (
        Loopback {
            inbox: a.clone(),
            outbox: b.clone(),
        },
        Loopback {
            inbox: b,
            outbox: a,
        },
    )
}

/// One end of a [`loopback`].
#[derive(Debug)]
pub struct Loopback {
    inbox: Arc<Mutex<Queue>>,
    outbox: Arc<Mutex<Queue>>,
}

#[derive(Debug, Default)]
struct Queue {
    messages: VecDeque<String>,
    closed: bool,
    receiver: Option<Waker>,
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    // a queue holds no invariant a panic could break
    queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Transport for Loopback {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let mut queue = lock(&self.outbox);
        if queue.closed {
            return Err(TransportError::new(
                "the other end of the loopback is closed",
            ));
        }
        queue.messages.push_back(text);
        let receiver = queue.receiver.take();
        drop(queue);
        if let Some(waker) = receiver {
            waker.wake();
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        let inbox = &self.inbox;
        poll_fn(|cx| {
            let mut queue = lock(inbox);
            if let Some(text) = queue.messages.pop_front() {
                Poll::Ready(Ok(Some(text)))
            } else if queue.closed {
                Poll::Ready(Ok(None))
            } else {
                queue.receiver = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        for queue in [&self.inbox, &self.outbox] {
            let receiver = {
                let mut queue = lock(queue);
                queue.closed = true;
                queue.receiver.take()
            };
            if let Some(waker) = receiver {
                waker.wake();
            }
        }
    }
}
