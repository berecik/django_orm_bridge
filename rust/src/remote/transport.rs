//! What carries the protocol's text: a [`Transport`] (a WebSocket in practice), and
//! [`loopback`], two transports joined in this process.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use crate::store::MaybeSend;

/// Why a transport could not send or receive; or, made by [`TransportError::closed`], the close
/// frame a peer ended the connection with (its code and reason: [`Transport::closed_with`],
/// `RemoteStore::closed_with`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    message: String,
    close: Option<(u16, String)>,
}

impl TransportError {
    /// An error with its message.
    pub fn new(message: impl Into<String>) -> TransportError {
        TransportError {
            message: message.into(),
            close: None,
        }
    }

    /// The peer closed the connection with a close frame of this code (a WebSocket's: 1000 a
    /// normal end, 1009 a message too large, 4000 to 4999 the application's own) and reason (may
    /// be empty). Its message is `closed with code <code>: <reason>`.
    pub fn closed(code: u16, reason: impl Into<String>) -> TransportError {
        let reason = reason.into();
        let message = if reason.is_empty() {
            format!("closed with code {code}")
        } else {
            format!("closed with code {code}: {reason}")
        };
        TransportError {
            message,
            close: Some((code, reason)),
        }
    }

    /// The message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The code of the close frame, when the error is one ([`TransportError::closed`]); `None`
    /// for any other failure (a network loss, a refused upgrade).
    pub fn close_code(&self) -> Option<u16> {
        self.close.as_ref().map(|(code, _)| *code)
    }

    /// The reason of the close frame (empty when the peer gave none), when the error is one.
    pub fn close_reason(&self) -> Option<&str> {
        self.close.as_ref().map(|(_, reason)| reason.as_str())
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

    /// [`Transport::close`] saying why: a WebSocket's close frame with this code and reason (at
    /// most 123 bytes of it reach the peer). `serve` calls it after refusing a message over the
    /// limit (1009). The default is `close`: a transport without codes loses nothing but them.
    fn close_with(&mut self, code: u16, reason: &str) -> impl Future<Output = ()> + MaybeSend {
        let _ = (code, reason);
        self.close()
    }

    /// The close frame the peer ended the connection with, as an error that carries its code and
    /// reason ([`TransportError::close_code`]): asked after `recv` gave `None`. `None` (the
    /// default) when the connection is open, ended without a close frame (a network loss), or
    /// the transport does not know.
    fn closed_with(&self) -> Option<TransportError> {
        None
    }
}

/// A close frame's reason is at most 123 bytes: `reason` cut there, at a character.
#[cfg(any(feature = "remote-tokio", feature = "remote-web"))]
pub(crate) fn close_reason(reason: &str) -> &str {
    let mut end = reason.len().min(123);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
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
