//! The browser's WebSocket as a [`Transport`] (feature `remote-web`, on `wasm32`): [`connect`],
//! [`connect_with_protocols`], [`from_socket`].
//!
//! ```ignore
//! let transport = django_orm_bridge::remote::web::connect("wss://example.org/data").await?;
//! let (store, driver) = RemoteStore::connect(transport, models::remote::SCHEMA).await?;
//! wasm_bindgen_futures::spawn_local(async move { let _ = driver.await; });
//! ```
//!
//! A browser sets no headers on a WebSocket. The caller is a cookie (the service must then check
//! the `Origin` of the upgrade), a token in the URL's query (which servers and proxies log), or a
//! token among the subprotocols, the one field of the upgrade request a page can set:
//!
//! ```ignore
//! let offered = ["library.v1".to_owned(), format!("bearer.{token}")];
//! let transport = django_orm_bridge::remote::web::connect_with_protocols(url, &offered).await?;
//! assert_eq!(transport.protocol().as_deref(), Some("library.v1")); // what the service selected
//! ```
//!
//! The service reads the token from `Sec-WebSocket-Protocol` and must select one of the offered
//! protocols (never the token), or the browser fails the connection.
//!
//! The close frame the service ends the connection with is kept ([`Transport::closed_with`],
//! `RemoteStore::closed_with`): its code tells a session the service ended from a network loss.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CloseEvent, Event, MessageEvent};

use super::transport::{Transport, TransportError, close_reason};

#[derive(Default)]
struct Shared {
    messages: VecDeque<String>,
    opened: bool,
    error: Option<String>,
    closed: bool,
    /// The close frame's code and reason, when the browser received one.
    close: Option<(u16, String)>,
    waker: Option<Waker>,
}

impl Shared {
    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// The browser's WebSocket. Dropping it closes the connection.
pub struct WebSocket {
    socket: web_sys::WebSocket,
    shared: Rc<RefCell<Shared>>,
    _handlers: [Closure<dyn FnMut(JsValue)>; 4],
}

/// A WebSocket to `url`, once open.
pub async fn connect(url: &str) -> Result<WebSocket, TransportError> {
    let failed = |e: JsValue| TransportError::new(format!("{e:?}"));
    from_socket(web_sys::WebSocket::new(url).map_err(failed)?).await
}

/// A WebSocket to `url` offering `protocols` (the `Sec-WebSocket-Protocol` of the upgrade request,
/// in this order), once open: how a page names its caller without a cookie or a token in the URL.
/// The one the service selected is [`WebSocket::protocol`]. With no protocol this is [`connect`].
///
/// An error never quotes the protocols (one may be a token): the browser's own text is not passed
/// on.
pub async fn connect_with_protocols<P: AsRef<str>>(
    url: &str,
    protocols: &[P],
) -> Result<WebSocket, TransportError> {
    if protocols.is_empty() {
        return connect(url).await;
    }
    let offered = js_sys::Array::new();
    for protocol in protocols {
        offered.push(&JsValue::from_str(protocol.as_ref()));
    }
    let socket = web_sys::WebSocket::new_with_str_sequence(url, &offered).map_err(|_| {
        TransportError::new(
            "the WebSocket could not be made: the URL or a subprotocol is not valid",
        )
    })?;
    from_socket(socket).await
}

/// A WebSocket the application made itself (`web_sys::WebSocket`, with whatever it needs), once
/// open; one already open is taken as it is.
///
/// Hand it over before the service sends anything (it speaks only after the client's hello, which
/// the store's driver sends): a message that arrived before is not seen. The transport takes the
/// socket's `onopen`, `onmessage`, `onerror` and `onclose` (listeners added with
/// `addEventListener` stay) and closes the socket when dropped.
pub async fn from_socket(socket: web_sys::WebSocket) -> Result<WebSocket, TransportError> {
    let shared = Rc::new(RefCell::new(Shared {
        opened: socket.ready_state() == web_sys::WebSocket::OPEN,
        closed: socket.ready_state() > web_sys::WebSocket::OPEN,
        ..Shared::default()
    }));
    let on = |f: fn(&mut Shared, JsValue)| {
        let shared = shared.clone();
        Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
            let mut shared = shared.borrow_mut();
            f(&mut shared, event);
            shared.wake();
        })
    };
    let open = on(|s, _| s.opened = true);
    let message = on(|s, event| {
        let text = event
            .dyn_ref::<MessageEvent>()
            .and_then(|m| m.data().as_string());
        match text {
            Some(text) => s.messages.push_back(text),
            None => s.error = Some("a binary message: the protocol is text".to_owned()),
        }
    });
    let error = on(|s, event| {
        if event.dyn_ref::<Event>().is_some() && s.error.is_none() {
            s.error = Some("the WebSocket failed".to_owned());
        }
    });
    let close = on(|s, event| {
        // 1005: a close frame without a code; 1006: no close frame at all (the network)
        if let Some(event) = event.dyn_ref::<CloseEvent>()
            && !matches!(event.code(), 1005 | 1006)
        {
            s.close = Some((event.code(), event.reason()));
        }
        s.closed = true;
    });
    socket.set_onopen(Some(open.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
    socket.set_onerror(Some(error.as_ref().unchecked_ref()));
    socket.set_onclose(Some(close.as_ref().unchecked_ref()));
    let websocket = WebSocket {
        socket,
        shared,
        _handlers: [open, message, error, close],
    };
    poll_fn(|cx| {
        let mut shared = websocket.shared.borrow_mut();
        if shared.opened {
            Poll::Ready(Ok(()))
        } else if let Some(error) = shared.error.clone() {
            Poll::Ready(Err(TransportError::new(error)))
        } else if shared.closed {
            Poll::Ready(Err(TransportError::new(
                "the WebSocket closed before it opened",
            )))
        } else {
            shared.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await?;
    Ok(websocket)
}

impl WebSocket {
    /// The subprotocol the service selected among those offered
    /// ([`connect_with_protocols`]); `None` when none was offered or selected.
    pub fn protocol(&self) -> Option<String> {
        Some(self.socket.protocol()).filter(|selected| !selected.is_empty())
    }

    /// The browser's socket (its `url`, `ready_state`, `buffered_amount`).
    pub fn socket(&self) -> &web_sys::WebSocket {
        &self.socket
    }
}

impl Transport for WebSocket {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.socket
            .send_with_str(&text)
            .map_err(|e| TransportError::new(format!("{e:?}")))
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        poll_fn(|cx| {
            let mut shared = self.shared.borrow_mut();
            if let Some(text) = shared.messages.pop_front() {
                Poll::Ready(Ok(Some(text)))
            } else if shared.closed {
                // an `error` event comes with the `close` of a connection that ended without a
                // closing handshake: the end, as before; an error with no close stays an error
                Poll::Ready(match shared.error.take() {
                    Some(error) if shared.close.is_none() => Err(TransportError::new(error)),
                    _ => Ok(None),
                })
            } else if let Some(error) = shared.error.take() {
                Poll::Ready(Err(TransportError::new(error)))
            } else {
                shared.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    async fn close(&mut self) {
        let _ = self.socket.close();
    }

    /// A page may close with 1000 or a code of its own (3000 to 4999); the browser refuses any
    /// other, and the socket is then closed without one.
    async fn close_with(&mut self, code: u16, reason: &str) {
        let reason = close_reason(reason);
        if self
            .socket
            .close_with_code_and_reason(code, reason)
            .is_err()
        {
            let _ = self.socket.close();
        }
    }

    fn closed_with(&self) -> Option<TransportError> {
        let shared = self.shared.borrow();
        let (code, reason) = shared.close.as_ref()?;
        Some(TransportError::closed(*code, reason.clone()))
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        let _ = self.socket.close();
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onerror(None);
        self.socket.set_onclose(None);
    }
}
