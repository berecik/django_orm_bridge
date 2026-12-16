//! [`RemoteStore`]: a [`Store`] whose rows are in a service, reached through a [`Transport`].

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use futures_timer::Delay;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::protocol::{Answer, Closing, Hello, Op, PROTOCOL, Request, Response, Welcome};
use super::transport::{Transport, TransportError};
use crate::model::BridgeModel;
use crate::query::{Query, RawQuery, Value};
use crate::secret::with_secrets;
use crate::store::{
    DELETE_SLICED, Deleted, MaybeSend, Store, StoreError, UPDATE_SLICED, json_error, unsliced,
};

/// How long a call waits for its answer unless [`RemoteStore::with_timeout`] says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A [`Store`] whose rows are in a service: each method sends one [`Request`] over a
/// [`Transport`] and awaits the [`Response`] with its id, many requests in flight on one
/// connection.
///
/// The crate depends on no runtime: [`RemoteStore::new`] (or [`RemoteStore::connect`]) gives the
/// store and its [`Driver`], the future that greets the server and then reads its answers, which
/// the caller spawns on the runtime it has (`tokio::spawn`, `wasm_bindgen_futures::spawn_local`):
///
/// ```ignore
/// let (store, driver) = RemoteStore::connect(transport, models::SCHEMA).await?;
/// tokio::spawn(driver);
/// let books = book::Model::objects(&store).filter(book::fields::PAGES.gt(100)).to_vec().await?;
/// ```
///
/// - **The handshake**: the client sends its protocol and schema hash; a server that speaks
///   another protocol or was generated from another schema is refused, the message naming both
///   ([`StoreError::Refused`], from `connect`, from the driver and from every call).
/// - **A closed connection** (the transport closed or failed, a message that is not protocol 1,
///   the driver dropped) fails every waiting and every later call with
///   [`StoreError::Unavailable`]. The driver ends with that error, or `Ok(())` once every clone of
///   the store is dropped (the transport is then dropped, which closes it).
/// - **The timeout** ([`DEFAULT_TIMEOUT`], [`RemoteStore::with_timeout`]): a call with no answer
///   in time fails with [`StoreError::Unavailable`]. For a write it does not say whether the
///   server applied it. A dropped or timed-out call leaves nothing behind: a request not sent yet
///   is never sent, a late answer is dropped ([`RemoteStore::in_flight`]).
/// - **An answer that does not read** (another kind than the operation's, not protocol 1, a row
///   that is not the model's) fails its call with [`StoreError::Backend`], naming the kind of
///   value, never the value; the connection stays.
/// - **Secret fields never leave the process**, in either direction: a query that names one is
///   refused before anything is sent, with the error its JSON form gives on every store
///   ([`crate::QueryError::Secret`]); an insert of a model that has one, and an `update`,
///   `update_where` or `save` that sets one, are refused ([`StoreError::Refused`]). A row read
///   from the server has no secret (`None`, "not read"), and `save` of such a row is sent
///   without it, so the server keeps the stored one.
///
/// It does not limit its own requests in flight: a server's limit (`serve`, 32 at once by default)
/// holds the rest back by not reading them (back-pressure); a call then waits, within its timeout.
///
/// A query is sent in its canonical JSON form ([`Query::canonical`]) after [`Query::check`].
/// Cloning the store gives another handle on the same connection.
pub struct RemoteStore {
    shared: Arc<Shared>,
    timeout: Duration,
}

/// The future that runs a [`RemoteStore`]'s connection: sends the hello, then the requests, and
/// reads the answers. Spawn it; it ends with the reason the connection closed, or `Ok(())` when
/// every handle on the store is dropped.
#[must_use = "a RemoteStore answers nothing until its driver runs"]
pub struct Driver {
    future: BoxFuture,
    // closes the connection when the driver is dropped, even before it was ever polled
    _closes: CloseOnDrop,
}

#[cfg(not(target_arch = "wasm32"))]
type BoxFuture = Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send>>;
#[cfg(target_arch = "wasm32")]
type BoxFuture = Pin<Box<dyn Future<Output = Result<(), StoreError>>>>;

impl Future for Driver {
    type Output = Result<(), StoreError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.future.as_mut().poll(cx)
    }
}

impl fmt::Debug for Driver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Driver")
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// The calls waiting for an answer, by request id.
    pending: HashMap<u64, Slot>,
    /// Requests not sent yet, in order.
    outgoing: VecDeque<(u64, String)>,
    /// The driver, waiting for a request to send or for the last handle to go.
    driver: Option<Waker>,
    /// `connect`, waiting for the welcome.
    ready: Option<Waker>,
    welcomed: bool,
    /// Why the connection closed; every later call fails with it.
    closed: Option<StoreError>,
    /// The close frame the peer ended the connection with, if the transport saw one.
    closed_with: Option<TransportError>,
    handles: usize,
}

#[derive(Default)]
struct Slot {
    answer: Option<Result<Answer, StoreError>>,
    waker: Option<Waker>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // every change of the state is complete before anything can panic
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Closes the connection (once): every waiting call fails with `error`, and so will every later
    /// one.
    fn close(&self, error: StoreError) {
        let mut wake = Vec::new();
        {
            let mut state = self.lock();
            if state.closed.is_some() {
                return;
            }
            state.outgoing.clear();
            for slot in state.pending.values_mut() {
                if slot.answer.is_none() {
                    slot.answer = Some(Err(error.clone()));
                }
                wake.extend(slot.waker.take());
            }
            wake.extend(state.ready.take());
            state.closed = Some(error);
        }
        // woken outside the lock: an executor that polls on `wake` finds it free
        wake.into_iter().for_each(Waker::wake);
    }
}

fn unavailable(message: impl Into<String>) -> StoreError {
    StoreError::Unavailable(message.into())
}

impl RemoteStore {
    /// The store and its [`Driver`], which greets the server with `schema` (the schema hash of the
    /// generated crate) and then carries the requests; calls made before the server's welcome
    /// wait for it. Spawn the driver.
    pub fn new<T: Transport + 'static>(transport: T, schema: &str) -> (RemoteStore, Driver) {
        let shared = Arc::new(Shared::default());
        shared.lock().handles = 1;
        let store = RemoteStore {
            shared: shared.clone(),
            timeout: DEFAULT_TIMEOUT,
        };
        let schema = schema.to_owned();
        let driver = Driver {
            _closes: CloseOnDrop(shared.clone()),
            future: Box::pin(async move {
                let ended = drive(transport, &shared, schema).await;
                shared.close(match &ended {
                    Ok(()) => unavailable("the store was dropped"),
                    Err(error) => error.clone(),
                });
                ended
            }),
        };
        (store, driver)
    }

    /// [`RemoteStore::new`], returning once the server has welcomed the client (polling the
    /// driver until then, at most [`DEFAULT_TIMEOUT`]): a refused handshake is this call's error.
    /// Spawn the driver it gives.
    pub async fn connect<T: Transport + 'static>(
        transport: T,
        schema: &str,
    ) -> Result<(RemoteStore, Driver), StoreError> {
        RemoteStore::connect_with_timeout(transport, schema, DEFAULT_TIMEOUT).await
    }

    /// [`RemoteStore::connect`] waiting at most `timeout` for the welcome; the store's calls then
    /// wait as long for their answers ([`RemoteStore::with_timeout`]).
    pub async fn connect_with_timeout<T: Transport + 'static>(
        transport: T,
        schema: &str,
        timeout: Duration,
    ) -> Result<(RemoteStore, Driver), StoreError> {
        let (store, mut driver) = RemoteStore::new(transport, schema);
        let store = store.with_timeout(timeout);
        let mut timer = pin!(Timer::new(timeout));
        let shared = store.shared.clone();
        poll_fn(|cx| {
            if let Poll::Ready(ended) = Pin::new(&mut driver).poll(cx) {
                return Poll::Ready(Err(ended
                    .err()
                    .unwrap_or_else(|| unavailable("the driver ended"))));
            }
            {
                let mut state = shared.lock();
                if let Some(error) = &state.closed {
                    return Poll::Ready(Err(error.clone()));
                }
                if state.welcomed {
                    return Poll::Ready(Ok(()));
                }
                state.ready = Some(cx.waker().clone());
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(unavailable(format!(
                    "no welcome from the server within {timeout:?}"
                ))));
            }
            Poll::Pending
        })
        .await?;
        Ok((store, driver))
    }

    /// The same store whose calls wait at most `timeout` for their answer. Any duration works,
    /// `Duration::MAX` as "no timeout" included (a browser's timer, at most about 24.8 days, is
    /// re-armed until the whole duration has passed).
    pub fn with_timeout(mut self, timeout: Duration) -> RemoteStore {
        self.timeout = timeout;
        self
    }

    /// How long a call waits for its answer.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The close frame the server ended the connection with, as an error that carries its code
    /// and reason ([`TransportError::close_code`], [`TransportError::close_reason`]): a session
    /// the service ended with a code of its own (4401, say) is told from a network loss.
    ///
    /// `None` while the connection is open, and when it ended without a close frame (the network
    /// failed, the peer vanished) or on a transport that does not report one
    /// ([`Transport::closed_with`]: `remote::tokio` and `remote::web` do). The calls fail with
    /// [`StoreError::Unavailable`] either way, with the same texts as before; ask here why.
    ///
    /// ```ignore
    /// if let Err(StoreError::Unavailable(_)) = store.count(Query::<Book>::all()).await {
    ///     match store.closed_with().and_then(|closed| closed.close_code()) {
    ///         Some(4401) => sign_in_again(),
    ///         _ => reconnect_later(),
    ///     }
    /// }
    /// ```
    pub fn closed_with(&self) -> Option<TransportError> {
        self.shared.lock().closed_with.clone()
    }

    /// How many calls wait for an answer now.
    pub fn in_flight(&self) -> usize {
        self.shared.lock().pending.len()
    }

    /// Sends one request and awaits its answer.
    async fn call(&self, op: Op) -> Result<Answer, StoreError> {
        let id = {
            let mut state = self.shared.lock();
            if let Some(error) = &state.closed {
                return Err(error.clone());
            }
            state.next_id += 1;
            state.next_id
        };
        let name = op.name();
        let text = serde_json::to_string(&Request { id, op })
            .map_err(|e| json_error(&format!("the request {name}"), &e))?;
        let driver = {
            let mut state = self.shared.lock();
            if let Some(error) = &state.closed {
                return Err(error.clone());
            }
            state.pending.insert(id, Slot::default());
            state.outgoing.push_back((id, text));
            state.driver.take()
        };
        if let Some(waker) = driver {
            waker.wake();
        }
        let _forget = Forget {
            shared: &self.shared,
            id,
        };
        let mut timer = pin!(Timer::new(self.timeout));
        let timeout = self.timeout;
        poll_fn(|cx| {
            {
                let mut state = self.shared.lock();
                let Some(slot) = state.pending.get_mut(&id) else {
                    return Poll::Ready(Err(unavailable("the connection closed")));
                };
                if let Some(answer) = slot.answer.take() {
                    return Poll::Ready(answer);
                }
                slot.waker = Some(cx.waker().clone());
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(unavailable(format!(
                    "no answer to request {id} ({name}) within {timeout:?}"
                ))));
            }
            Poll::Pending
        })
        .await
    }
}

impl Clone for RemoteStore {
    fn clone(&self) -> RemoteStore {
        self.shared.lock().handles += 1;
        RemoteStore {
            shared: self.shared.clone(),
            timeout: self.timeout,
        }
    }
}

impl Drop for RemoteStore {
    fn drop(&mut self) {
        let driver = {
            let mut state = self.shared.lock();
            state.handles -= 1;
            if state.handles == 0 {
                state.driver.take()
            } else {
                None
            }
        };
        if let Some(waker) = driver {
            waker.wake();
        }
    }
}

impl fmt::Debug for RemoteStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteStore")
            .field("timeout", &self.timeout)
            .field("in_flight", &self.in_flight())
            .finish()
    }
}

/// A timeout of any length. A browser's `setTimeout` takes at most `i32::MAX` milliseconds
/// (about 24.8 days; `futures-timer` truncates a longer one, which would fire at once), so a longer
/// duration is waited in steps of at most that.
pub(crate) struct Timer {
    delay: Delay,
    /// What is left to wait after the step running now.
    left: Duration,
    step: Duration,
}

/// The longest step: `i32::MAX` milliseconds.
const MAX_STEP: Duration = Duration::from_millis(i32::MAX as u64);

impl Timer {
    pub(crate) fn new(total: Duration) -> Timer {
        Timer::with_step(total, MAX_STEP)
    }

    fn with_step(total: Duration, step: Duration) -> Timer {
        let first = total.min(step);
        Timer {
            delay: Delay::new(first),
            left: total - first,
            step,
        }
    }
}

impl Future for Timer {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            if Pin::new(&mut self.delay).poll(cx).is_pending() {
                return Poll::Pending;
            }
            if self.left.is_zero() {
                return Poll::Ready(());
            }
            let next = self.left.min(self.step);
            self.left -= next;
            self.delay.reset(next);
        }
    }
}

/// Takes a call out when it ends, answered or not (a timeout, a dropped future): its request, if
/// not sent yet, is never sent, and a late answer finds no one.
struct Forget<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.pending.remove(&self.id);
        state.outgoing.retain(|(id, _)| *id != self.id);
    }
}

/// Closes the connection when the driver is dropped before it ended.
struct CloseOnDrop(Arc<Shared>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close(unavailable("the store's driver was dropped"));
    }
}

enum Event {
    Message(Result<Option<String>, TransportError>),
    Send,
    Done,
}

/// The connection: the hello, then requests out and answers in until the transport closes or
/// every handle on the store is gone.
async fn drive<T: Transport>(
    mut transport: T,
    shared: &Shared,
    schema: String,
) -> Result<(), StoreError> {
    let hello = Hello {
        protocol: PROTOCOL,
        schema: schema.clone(),
    };
    let hello = serde_json::to_string(&hello).expect("a hello is JSON");
    transport
        .send(hello)
        .await
        .map_err(|e| unavailable(format!("the connection failed: {e}")))?;
    let mut welcomed = false;
    let mut read: u64 = 0;
    loop {
        // send what is queued, once welcomed
        if welcomed {
            loop {
                let next = shared.lock().outgoing.pop_front();
                let Some((_, text)) = next else {
                    break;
                };
                transport
                    .send(text)
                    .await
                    .map_err(|e| unavailable(format!("the connection failed: {e}")))?;
            }
        }
        let event = {
            let mut recv = pin!(transport.recv());
            poll_fn(|cx| {
                if let Poll::Ready(message) = recv.as_mut().poll(cx) {
                    return Poll::Ready(Event::Message(message));
                }
                let mut state = shared.lock();
                if state.handles == 0 {
                    return Poll::Ready(Event::Done);
                }
                if welcomed && !state.outgoing.is_empty() {
                    return Poll::Ready(Event::Send);
                }
                state.driver = Some(cx.waker().clone());
                Poll::Pending
            })
            .await
        };
        let text = match event {
            Event::Done => {
                transport.close().await;
                return Ok(());
            }
            Event::Send => continue,
            Event::Message(Ok(Some(text))) => text,
            Event::Message(Ok(None)) => {
                // with what, if the transport saw a close frame
                shared.lock().closed_with = transport.closed_with();
                return Err(unavailable("the server closed the connection"));
            }
            Event::Message(Err(e)) => {
                // a transport of the application's may give the close frame as its error
                if e.close_code().is_some() {
                    shared.lock().closed_with = Some(e.clone());
                }
                return Err(unavailable(format!("the connection failed: {e}")));
            }
        };
        let read_as = if welcomed {
            answered(shared, &text)
        } else {
            greeted(&schema, &text)
        };
        if let Err(error) = read_as {
            // the server's closing message: its close frame follows; read on to it, so that the
            // store can say with what the connection was closed
            if serde_json::from_str::<Closing>(&text).is_ok() {
                closed_after_closing(&mut transport, shared).await;
            }
            return Err(error);
        }
        if !welcomed {
            welcomed = true;
            let ready = {
                let mut state = shared.lock();
                state.welcomed = true;
                state.ready.take()
            };
            if let Some(waker) = ready {
                waker.wake();
            }
        }
        // a peer that floods: let the executor run other tasks now and then
        read += 1;
        if read.is_multiple_of(YIELD_EVERY) {
            yield_now().await;
        }
    }
}

/// How long the driver reads on after the server's closing message for the close frame that
/// follows it (a server that sends none ends the connection at once, so nothing waits).
const CLOSE_FRAME_WAIT: Duration = Duration::from_secs(2);

/// After the server's closing message: what it still sends is read away until the connection
/// ends, and the close frame it ended with is kept ([`RemoteStore::closed_with`]).
async fn closed_after_closing<T: Transport>(transport: &mut T, shared: &Shared) {
    let ended = {
        let mut timer = pin!(Timer::new(CLOSE_FRAME_WAIT));
        let mut read = pin!(async {
            loop {
                match transport.recv().await {
                    Ok(Some(_)) => continue,
                    Ok(None) => return None,
                    Err(error) => return Some(error),
                }
            }
        });
        poll_fn(|cx| {
            if let Poll::Ready(ended) = read.as_mut().poll(cx) {
                return Poll::Ready(Some(ended));
            }
            timer.as_mut().poll(cx).map(|()| None)
        })
        .await
    };
    let closed = match ended {
        Some(None) => transport.closed_with(),
        Some(Some(error)) => Some(error).filter(|e| e.close_code().is_some()),
        None => None,
    };
    if closed.is_some() {
        shared.lock().closed_with = closed;
    }
}

/// How many messages the driver reads before it lets the executor run something else.
const YIELD_EVERY: u64 = 64;

/// Returns `Pending` once (waking itself): other tasks of a single-threaded executor run.
async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

/// The server's first message: a welcome of the same protocol and schema, or why not.
fn greeted(schema: &str, text: &str) -> Result<(), StoreError> {
    if let Ok(Closing { closing }) = serde_json::from_str::<Closing>(text) {
        return Err(unavailable(format!(
            "the server closed the connection: {closing}"
        )));
    }
    let welcome: Welcome = serde_json::from_str(text).map_err(|_| {
        unavailable(format!(
            "protocol error: the server's first message is not a welcome of protocol {PROTOCOL}"
        ))
    })?;
    let ours = format!("client: protocol {PROTOCOL}, schema {schema}");
    match welcome {
        Welcome::Accepted { protocol, .. } if protocol != PROTOCOL => {
            Err(StoreError::Refused(format!(
                "the server speaks protocol {protocol} and this client protocol {PROTOCOL}; update the older one"
            )))
        }
        Welcome::Accepted { schema: theirs, .. } if theirs != schema => {
            Err(StoreError::Refused(format!(
                "schema mismatch: this client was generated from schema {schema}, the server from schema {theirs}; regenerate the client's crate from the service's models"
            )))
        }
        Welcome::Accepted { .. } => Ok(()),
        Welcome::Refused {
            protocol,
            schema: theirs,
            reason,
        } => Err(StoreError::Refused(format!(
            "the server refused the handshake: {reason} ({ours}; server: protocol {protocol}, schema {theirs})"
        ))),
    }
}

/// An answer: to the call waiting for its id; one that does not read fails only that call, a
/// message with no id closes the connection.
fn answered(shared: &Shared, text: &str) -> Result<(), StoreError> {
    let not_protocol = || {
        unavailable(format!(
            "protocol error: the server sent a message that is not a response of protocol {PROTOCOL}"
        ))
    };
    if let Ok(Closing { closing }) = serde_json::from_str::<Closing>(text) {
        return Err(unavailable(format!(
            "the server closed the connection: {closing}"
        )));
    }
    let message: Value = serde_json::from_str(text).map_err(|_| not_protocol())?;
    let id = message
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(not_protocol)?;
    let result = match serde_json::from_value::<Response>(message) {
        Ok(response) => response.result.map_err(StoreError::from),
        Err(e) => Err(json_error(
            &format!("request {id}: the answer is not one of protocol {PROTOCOL}"),
            &e,
        )),
    };
    let waker = {
        let mut state = shared.lock();
        // no one waits for it (a timeout, a dropped call), or it was answered: dropped
        match state.pending.get_mut(&id) {
            Some(slot) if slot.answer.is_none() => {
                slot.answer = Some(result);
                slot.waker.take()
            }
            _ => None,
        }
    };
    if let Some(waker) = waker {
        waker.wake();
    }
    Ok(())
}

// --- the Store methods ----------------------------------------------------------------------------

fn encode<T: Serialize>(label: &str, value: &T) -> Result<Value, StoreError> {
    serde_json::to_value(value).map_err(|e| json_error(label, &e))
}

fn decode<T: DeserializeOwned>(label: &str, value: Value) -> Result<T, StoreError> {
    serde_json::from_value(value).map_err(|e| json_error(label, &e))
}

/// The query as sent: checked, canonical, never naming a secret field.
fn query_of<M: BridgeModel>(query: Query<M>) -> Result<RawQuery, StoreError> {
    Ok(query.into_raw().validate::<M>()?.into_raw())
}

/// A write the server made whose row this caller may not read: the write is done, the row is not
/// given (`Row(None)` in answer to `insert`, `update` or `save`).
fn written_unreadable(label: &str) -> StoreError {
    StoreError::NotShown {
        model: label.to_owned(),
    }
}

fn unexpected(op: &str, answer: &Answer) -> StoreError {
    StoreError::Backend(format!(
        "the server answered {op} with {}, not what it gives",
        answer.kind()
    ))
}

/// The secret fields `value` names (its secrets serialised): none may leave. A row names a secret
/// it has (not null: `None` is "not read", and saved without it); a change names one by its key,
/// even set to null (a secret is never NULL).
fn refuse_secrets<M: BridgeModel, T: Serialize>(
    value: &T,
    what: &str,
    null_counts: bool,
) -> Result<(), StoreError> {
    if !M::FIELDS.iter().any(|f| f.secret) {
        return Ok(());
    }
    let json =
        with_secrets(|| serde_json::to_value(value)).map_err(|e| json_error(M::LABEL, &e))?;
    let set: Vec<&str> = M::FIELDS
        .iter()
        .filter(|f| {
            f.secret
                && json
                    .get(f.name)
                    .is_some_and(|v| null_counts || !v.is_null())
        })
        .map(|f| f.name)
        .collect();
    if set.is_empty() {
        return Ok(());
    }
    Err(StoreError::Refused(format!(
        "{}.{}: a secret value never leaves the process, so a remote store cannot {what} it; write it in the service",
        M::LABEL,
        set.join(", ")
    )))
}

// Each method gives a boxed future: a caller holds a pointer, not the call's whole state (the
// request, the timer, a row), so an async function with many calls stays small, and fits a
// default stack in a debug build, which keeps a slot for every call. One allocation per call,
// beside a message over the network.
impl Store for RemoteStore {
    fn get<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> impl Future<Output = Result<Option<M>, StoreError>> + MaybeSend {
        Box::pin(async move {
            let pk = encode(M::LABEL, &pk)?;
            let op = Op::Get {
                model: M::LABEL.to_owned(),
                pk,
            };
            match self.call(op).await? {
                Answer::Row(row) => row.map(|r| decode(M::LABEL, r)).transpose(),
                other => Err(unexpected("get", &other)),
            }
        })
    }

    fn list<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<Vec<M>, StoreError>> + MaybeSend {
        Box::pin(async move {
            let op = Op::List {
                model: M::LABEL.to_owned(),
                query: query_of(query)?,
            };
            match self.call(op).await? {
                Answer::Rows(rows) => rows.into_iter().map(|r| decode(M::LABEL, r)).collect(),
                other => Err(unexpected("list", &other)),
            }
        })
    }

    fn count<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend {
        Box::pin(async move {
            let op = Op::Count {
                model: M::LABEL.to_owned(),
                query: query_of(query)?,
            };
            match self.call(op).await? {
                Answer::Count(n) => Ok(n),
                other => Err(unexpected("count", &other)),
            }
        })
    }

    fn insert<M: BridgeModel>(
        &self,
        new: M::New,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend {
        Box::pin(async move {
            // its `New` either carries the secret, which never leaves, or lacks it, which every store
            // refuses: both refused here
            let secrets: Vec<&str> = M::FIELDS
                .iter()
                .filter(|f| f.secret)
                .map(|f| f.name)
                .collect();
            if !secrets.is_empty() {
                return Err(StoreError::Refused(format!(
                    "{}.{}: a model with a secret field cannot be inserted through a remote store (the secret never leaves the process); insert it in the service",
                    M::LABEL,
                    secrets.join(", ")
                )));
            }
            let op = Op::Insert {
                model: M::LABEL.to_owned(),
                new: encode(M::LABEL, &new)?,
            };
            match self.call(op).await? {
                Answer::Row(Some(row)) => decode(M::LABEL, row),
                Answer::Row(None) => Err(written_unreadable(M::LABEL)),
                other => Err(unexpected("insert", &other)),
            }
        })
    }

    fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend {
        Box::pin(async move {
            refuse_secrets::<M, _>(&changes, "change", true)?;
            let op = Op::Update {
                model: M::LABEL.to_owned(),
                pk: encode(M::LABEL, &pk)?,
                changes: encode(M::LABEL, &changes)?,
            };
            match self.call(op).await? {
                Answer::Row(Some(row)) => decode(M::LABEL, row),
                Answer::Row(None) => Err(written_unreadable(M::LABEL)),
                other => Err(unexpected("update", &other)),
            }
        })
    }

    fn save<M: BridgeModel>(
        &self,
        row: M,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend {
        Box::pin(async move {
            refuse_secrets::<M, _>(&row, "save", false)?;
            let op = Op::Save {
                model: M::LABEL.to_owned(),
                row: encode(M::LABEL, &row)?,
            };
            match self.call(op).await? {
                Answer::Row(Some(row)) => decode(M::LABEL, row),
                Answer::Row(None) => Err(written_unreadable(M::LABEL)),
                other => Err(unexpected("save", &other)),
            }
        })
    }

    fn delete<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> impl Future<Output = Result<Deleted, StoreError>> + MaybeSend {
        Box::pin(async move {
            let op = Op::Delete {
                model: M::LABEL.to_owned(),
                pk: encode(M::LABEL, &pk)?,
            };
            match self.call(op).await? {
                Answer::Deleted(deleted) => Ok(deleted),
                other => Err(unexpected("delete", &other)),
            }
        })
    }

    fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> impl Future<Output = Result<Vec<(M::Pk, Value)>, StoreError>> + MaybeSend {
        Box::pin(async move {
            let op = Op::ExpressionValues {
                model: M::LABEL.to_owned(),
                name: name.to_owned(),
                pks: pks
                    .iter()
                    .map(|pk| encode(M::LABEL, pk))
                    .collect::<Result<_, _>>()?,
            };
            match self.call(op).await? {
                Answer::Values(values) => values
                    .into_iter()
                    .map(|(pk, value)| Ok((decode(M::LABEL, pk)?, value)))
                    .collect(),
                other => Err(unexpected("expression_values", &other)),
            }
        })
    }

    fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend {
        Box::pin(async move {
            unsliced(&query, UPDATE_SLICED)?;
            let query = query_of(query)?;
            refuse_secrets::<M, _>(&changes, "change", true)?;
            let op = Op::UpdateWhere {
                model: M::LABEL.to_owned(),
                query,
                changes: encode(M::LABEL, &changes)?,
            };
            match self.call(op).await? {
                Answer::Count(n) => Ok(n),
                other => Err(unexpected("update_where", &other)),
            }
        })
    }

    fn delete_where<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<Deleted, StoreError>> + MaybeSend {
        Box::pin(async move {
            unsliced(&query, DELETE_SLICED)?;
            let op = Op::DeleteWhere {
                model: M::LABEL.to_owned(),
                query: query_of(query)?,
            };
            match self.call(op).await? {
                Answer::Deleted(deleted) => Ok(deleted),
                other => Err(unexpected("delete_where", &other)),
            }
        })
    }
}

// The store is shared across threads where there are any.
const _: fn() = || {
    fn store<S: Store + Clone + MaybeSend>() {}
    store::<RemoteStore>();
};

#[cfg(test)]
mod tests {
    use super::*;

    /// A timeout longer than one step (a browser's timer) is waited in steps, never cut short.
    #[test]
    fn a_long_timer_waits_its_whole_duration_in_steps() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let started = std::time::Instant::now();
            Timer::with_step(Duration::from_millis(60), Duration::from_millis(15)).await;
            assert!(started.elapsed() >= Duration::from_millis(60));
            // the first step is not the whole timer
            let mut timer = pin!(Timer::with_step(
                Duration::from_millis(200),
                Duration::from_millis(10)
            ));
            let early = tokio::time::timeout(Duration::from_millis(50), timer.as_mut()).await;
            assert!(early.is_err(), "fired after one step");
            timer.await;
        });
        // `Duration::MAX` is accepted: the first step is the longest one
        let timer = Timer::new(Duration::MAX);
        assert_eq!(timer.left, Duration::MAX - MAX_STEP);
    }
}
