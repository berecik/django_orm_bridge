//! The browser's WebSocket as a [`Transport`] (feature `remote-web`, on `wasm32`): [`connect`].
//!
//! ```ignore
//! let transport = django_orm_bridge::remote::web::connect("wss://example.org/data").await?;
//! let (store, driver) = RemoteStore::connect(transport, models::remote::SCHEMA).await?;
//! wasm_bindgen_futures::spawn_local(async move { let _ = driver.await; });
//! ```
//!
//! A browser sets no headers on a WebSocket: authenticate with a cookie, or with a token in the
//! URL's query.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CloseEvent, Event, MessageEvent};

use super::transport::{Transport, TransportError};

#[derive(Default)]
struct Shared {
    messages: VecDeque<String>,
    opened: bool,
    error: Option<String>,
    closed: bool,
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
    let socket = web_sys::WebSocket::new(url).map_err(failed)?;
    let shared = Rc::new(RefCell::new(Shared::default()));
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
        let _ = event.dyn_ref::<CloseEvent>();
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
            } else if let Some(error) = shared.error.take() {
                Poll::Ready(Err(TransportError::new(error)))
            } else if shared.closed {
                Poll::Ready(Ok(None))
            } else {
                shared.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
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
