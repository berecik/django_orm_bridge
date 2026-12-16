//! [`serve`]: the server's side of a connection. It greets the client, then answers its requests
//! concurrently, each planned by the [`Policy`] and carried out on the store through the
//! generated dispatcher, writes in one atomic unit checked on the stored rows.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::Poll;

use super::client::Timer;

use serde_json::Value;

use super::dispatch::{BoxFuture, Dispatch, ModelVisitor, read, write_part};
use super::policy::{Cascade, Planned, Policy, ReadAnswer, not_allowed};
use super::protocol::{
    Answer, Closing, Hello, PROTOCOL, Request, Response, Welcome, WireError, request_id,
};
use super::transport::{Transport, TransportError};
use crate::model::BridgeModel;
use crate::query::{Cond, Op as Lookup, Query, QueryError, RawQuery};
use crate::store::{
    AtomicUnit, Deleted, MaybeSend, MaybeSync, Store, StoreError, UPDATE_SLICED, json_error,
};

/// The limits of one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// How many requests are carried out at once, counting the answers not yet taken by the peer
    /// (default 32). At the limit `serve` reads no more messages until an answer is taken: the
    /// transport's buffer then fills and the client waits (back-pressure), nothing is refused.
    /// The requests already started run to their end meanwhile.
    pub in_flight: usize,
    /// The largest message, in bytes (default 1 MiB). A larger one closes the connection with the
    /// reason ([`Closing`], then the transport's close frame with the code 1009,
    /// [`Transport::close_with`]): a well-behaved client never sends one. A WebSocket transport
    /// should refuse it before reading it whole (see `remote::tokio`).
    pub message_bytes: usize,
    /// How long an answer may wait for the peer to take it (default 30 s): a peer that stops
    /// reading loses the connection, and its requests still running are cancelled and rolled
    /// back. Requests already started run on while an answer waits: no unit ever waits on the
    /// peer.
    pub send_timeout: std::time::Duration,
    /// The operator's hook (default none): called with every error of a request, whole, before it
    /// is reduced for the wire ([`ErrorEvent`]). What reaches it may hold what never goes to a
    /// client: a database driver's text, a statement, a row's values, a constraint's name, the
    /// caller's own values. Log it on the server; never send it to a client.
    pub on_error: Option<ErrorHook>,
    /// The most relation steps (`via`) in one request, counted after the policy's narrowings are
    /// composed in (default 16): a request with more is refused before any store call, with a
    /// text naming the limit. A step into a model whose read rule crosses a relation counts two.
    pub relation_steps: usize,
    /// How long `serve` waits for the client's hello (default 30 s): a peer that sends nothing
    /// loses the connection.
    pub hello_timeout: std::time::Duration,
    /// How long a connection may stay idle, no message and no request running, before `serve`
    /// closes it with the reason (default none: a connection lives as long as its peer).
    pub idle_timeout: Option<std::time::Duration>,
}

/// The operator's error hook ([`Limits::on_error`]): a plain function, so the limits stay `Copy`
/// and the hook is `Send` and `Sync` (and builds for wasm32). It logs through a global logger
/// (`log`, `tracing`).
#[derive(Clone, Copy)]
pub struct ErrorHook(fn(&ErrorEvent<'_>));

/// What the operator's hook is called with: one error of a request.
#[derive(Debug)]
#[non_exhaustive]
pub struct ErrorEvent<'a> {
    /// The connection, numbered in this process from 1 as `serve` is called: the errors of one
    /// connection share it (the caller is the application's to log when it calls `serve`).
    pub connection: u64,
    /// The request's id, as the client gave it.
    pub request: u64,
    /// The error, whole.
    pub error: &'a StoreError,
}

/// The next connection's number.
static CONNECTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl std::fmt::Debug for ErrorHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ErrorHook")
    }
}

impl PartialEq for ErrorHook {
    fn eq(&self, other: &ErrorHook) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl Eq for ErrorHook {}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            in_flight: 32,
            message_bytes: 1 << 20,
            send_timeout: std::time::Duration::from_secs(30),
            on_error: None,
            relation_steps: 16,
            hello_timeout: std::time::Duration::from_secs(30),
            idle_timeout: None,
        }
    }
}

impl Limits {
    /// The same limits with `n` requests at once.
    pub fn in_flight(mut self, n: usize) -> Limits {
        self.in_flight = n.max(1);
        self
    }

    /// The same limits with an answer waiting at most `timeout` for the peer.
    pub fn send_timeout(mut self, timeout: std::time::Duration) -> Limits {
        self.send_timeout = timeout;
        self
    }

    /// The same limits with `hook` called on every error of a request, before it is reduced for
    /// the wire ([`Limits::on_error`]).
    pub fn on_error(mut self, hook: fn(&ErrorEvent<'_>)) -> Limits {
        self.on_error = Some(ErrorHook(hook));
        self
    }

    /// The same limits with at most `n` relation steps in one request ([`Limits::relation_steps`]).
    pub fn relation_steps(mut self, n: usize) -> Limits {
        self.relation_steps = n;
        self
    }

    /// The same limits with the hello awaited at most `timeout` ([`Limits::hello_timeout`]).
    pub fn hello_timeout(mut self, timeout: std::time::Duration) -> Limits {
        self.hello_timeout = timeout;
        self
    }

    /// The same limits with an idle connection closed after `timeout` ([`Limits::idle_timeout`]).
    pub fn idle_timeout(mut self, timeout: std::time::Duration) -> Limits {
        self.idle_timeout = Some(timeout);
        self
    }

    /// The same limits with messages of at most `bytes`.
    pub fn message_bytes(mut self, bytes: usize) -> Limits {
        self.message_bytes = bytes;
        self
    }
}

/// Why `serve` ended other than by the client's closing the connection.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The transport failed.
    #[error("the connection failed: {0}")]
    Transport(#[from] TransportError),
    /// The handshake was refused (another protocol, another schema): the reason, sent to the
    /// client too.
    #[error("the handshake was refused: {0}")]
    Handshake(String),
    /// A message over [`Limits::message_bytes`]: the connection is closed.
    #[error("a message of {bytes} bytes is over the limit of {limit}")]
    MessageTooLarge {
        /// The message's size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The peer did not take an answer within [`Limits::send_timeout`]: the connection is closed,
    /// its requests still running cancelled and rolled back.
    #[error("the peer took no answer within {after:?}")]
    SendTimeout {
        /// The limit.
        after: std::time::Duration,
    },
    /// A message that is not of protocol 1 and has no id to answer: the connection is closed.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// No hello within [`Limits::hello_timeout`], or an idle connection past
    /// [`Limits::idle_timeout`]: the connection is closed.
    #[error("the peer sent nothing within {after:?}")]
    Timeout {
        /// The limit.
        after: std::time::Duration,
    },
}

/// The server's side of one connection: the handshake (the client's protocol and schema hash
/// against [`PROTOCOL`] and `models.schema()`, a refusal naming both), then every request
/// planned by `policy` for the caller `ctx` and carried out on `store`, up to
/// [`Limits::in_flight`] at once, each answered as it completes. Ends `Ok(())` when the client
/// closes the connection.
///
/// - Reads are narrowed by the policy; a `get` of a row outside the narrowing answers `None`, as
///   a missing row; a `list` of more rows than [`Policy::max_rows`] is refused, `"more than 1000
///   rows: slice the query"`, never cut.
/// - Writes run in one atomic unit ([`Store::atomic`]): the stored row must satisfy the write
///   rule (after an insert; before and after an update; before a delete), else the unit is undone
///   and the request refused, `"<label>: not allowed"`. A row outside the update or delete
///   narrowing is answered as a missing one (`DoesNotExist`, nothing deleted), after the same
///   store calls as a missing row. A `save` whose key is taken by a row outside the narrowing is
///   refused: a key the caller chooses can tell whether it is taken, as a unique constraint does
///   in Django; narrowing hides rows, not which keys are used. The same holds for an `insert`
///   with a key of the caller's (a conflict), and for a foreign key the caller sets (a missing
///   target is a `foreign_key` error, an existing one outside the narrowing "not allowed"): a
///   policy that must hide which keys exist makes the keys the server's (`set_on_insert`,
///   `readonly_fields`).
/// - A model the policy has no rule for, or the dispatcher does not know, is refused alike.
///
/// The store must implement [`Store::atomic`] for writes (both stores of this crate do).
/// `serve` needs no runtime: it is one future, which the caller runs (one per connection).
pub async fn serve<T, S, D, C>(
    mut transport: T,
    store: &S,
    models: &D,
    policy: &Policy<C>,
    ctx: C,
    limits: Limits,
) -> Result<(), ServeError>
where
    T: Transport,
    S: Store,
    D: Dispatch,
    C: MaybeSend + MaybeSync,
{
    let connection = CONNECTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let hook = Hook {
        connection,
        hook: limits.on_error,
        relation_steps: limits.relation_steps,
    };
    let first = {
        let mut recv = pin!(transport.recv());
        let mut timer = pin!(Timer::new(limits.hello_timeout));
        poll_fn(|cx| {
            if let Poll::Ready(message) = recv.as_mut().poll(cx) {
                return Poll::Ready(Some(message));
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            Poll::Pending
        })
        .await
    };
    let Some(first) = first else {
        let error = ServeError::Timeout {
            after: limits.hello_timeout,
        };
        closing(&mut transport, error.to_string(), limits, &mut Vec::new()).await;
        return Err(error);
    };
    let Some(text) = first? else {
        return Ok(());
    };
    if text.len() > limits.message_bytes {
        let error = ServeError::MessageTooLarge {
            bytes: text.len(),
            limit: limits.message_bytes,
        };
        closing(&mut transport, error.to_string(), limits, &mut Vec::new()).await;
        too_large(&mut transport, &error, limits, &mut Vec::new()).await;
        return Err(error);
    }
    let Ok(hello) = serde_json::from_str::<Hello>(&text) else {
        let reason = format!("the first message is not a hello of protocol {PROTOCOL}");
        closing(&mut transport, reason.clone(), limits, &mut Vec::new()).await;
        return Err(ServeError::Protocol(reason));
    };
    let reason = if hello.protocol != PROTOCOL {
        Some(format!(
            "this server speaks protocol {PROTOCOL}, the client protocol {}",
            hello.protocol
        ))
    } else if hello.schema != models.schema() {
        Some(format!(
            "schema mismatch: the server's models are schema {}, the client's schema {}; regenerate the client's crate from the service's models",
            models.schema(),
            hello.schema
        ))
    } else {
        None
    };
    let welcome = match &reason {
        None => Welcome::Accepted {
            protocol: PROTOCOL,
            schema: models.schema().to_owned(),
        },
        Some(reason) => Welcome::Refused {
            protocol: PROTOCOL,
            schema: models.schema().to_owned(),
            reason: reason.clone(),
        },
    };
    transport.send(json(&welcome)).await?;
    if let Some(reason) = reason {
        return Err(ServeError::Handshake(reason));
    }

    // every store call of a request goes through `checked`: once the connection ends, a request
    // still running fails at its next call, and its unit is rolled back by the store
    let cancel = Cancel::default();
    let checked = Checked {
        inner: store,
        cancel: &cancel,
    };
    let checked = &checked;
    let ctx = &ctx;
    let mut running: Vec<BoxFuture<'_, String>> = Vec::new();
    let mut outbox: VecDeque<String> = VecDeque::new();
    let mut read_count: u64 = 0;
    let ended: Result<(), ServeError> = loop {
        // an answer to send: sent while the requests in flight keep running (a unit never waits on
        // the peer); a peer that does not take it in time loses the connection
        if let Some(answer) = outbox.pop_front() {
            let sent = {
                let mut send = pin!(transport.send(answer));
                let mut timer = pin!(Timer::new(limits.send_timeout));
                poll_fn(|cx| {
                    drive(&mut running, &mut outbox, cx);
                    if let Poll::Ready(sent) = send.as_mut().poll(cx) {
                        return Poll::Ready(Some(sent));
                    }
                    if timer.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(None);
                    }
                    Poll::Pending
                })
                .await
            };
            match sent {
                Some(Ok(())) => continue,
                Some(Err(error)) => break Err(error.into()),
                None => {
                    break Err(ServeError::SendTimeout {
                        after: limits.send_timeout,
                    });
                }
            }
        }
        let event = {
            let mut recv = pin!(transport.recv());
            let mut idle = pin!(limits.idle_timeout.map(Timer::new));
            poll_fn(|cx| {
                drive(&mut running, &mut outbox, cx);
                if !outbox.is_empty() {
                    return Poll::Ready(Event::Send);
                }
                // no message since the last one, and nothing running
                if let Some(timer) = idle.as_mut().as_pin_mut()
                    && timer.poll(cx).is_ready()
                    && running.is_empty()
                {
                    return Poll::Ready(Event::Idle);
                }
                // the requests in flight and the answers not yet taken: at the limit nothing more
                // is read (back-pressure on the peer)
                if running.len() + outbox.len() < limits.in_flight
                    && let Poll::Ready(message) = recv.as_mut().poll(cx)
                {
                    return Poll::Ready(Event::Message(message));
                }
                Poll::Pending
            })
            .await
        };
        let text = match event {
            Event::Send => continue,
            Event::Idle => {
                let error = ServeError::Timeout {
                    after: limits.idle_timeout.unwrap_or_default(),
                };
                closing(&mut transport, error.to_string(), limits, &mut running).await;
                break Err(error);
            }
            Event::Message(Ok(None)) => break Ok(()),
            Event::Message(Err(error)) => break Err(error.into()),
            Event::Message(Ok(Some(text))) => text,
        };
        if text.len() > limits.message_bytes {
            let error = ServeError::MessageTooLarge {
                bytes: text.len(),
                limit: limits.message_bytes,
            };
            closing(&mut transport, error.to_string(), limits, &mut running).await;
            too_large(&mut transport, &error, limits, &mut running).await;
            break Err(error);
        }
        match serde_json::from_str::<Request>(&text) {
            Ok(Request { id, op }) => {
                running.push(Box::pin(answer(checked, models, policy, ctx, id, op, hook)));
            }
            Err(error) => {
                let Some(id) = request_id(&text) else {
                    let reason =
                        format!("a message that is not a request of protocol {PROTOCOL} (no id)");
                    closing(&mut transport, reason.clone(), limits, &mut running).await;
                    break Err(ServeError::Protocol(reason));
                };
                // answered in turn: the caller's own request is what is wrong
                let error = StoreError::Refused(format!(
                    "not a request of protocol {PROTOCOL}: {}",
                    crate::store::json_text(&error)
                ));
                hook.call(id, &error);
                outbox.push_back(response(id, Err(error), hook));
            }
        }
        // a peer that floods: let the executor run other tasks now and then
        read_count += 1;
        if read_count.is_multiple_of(64) {
            yield_now().await;
        }
    };
    // the connection is over: the requests still running are cancelled (each fails at its next
    // store call, and its unit is rolled back by the store) and run to their end here, so no
    // transaction stays open whatever the peer does
    cancel.set();
    poll_fn(|cx| {
        drive(&mut running, &mut outbox, cx);
        if running.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    ended
}

/// Polls every request in flight; the answers of those that end go to the outbox.
fn drive(
    running: &mut Vec<BoxFuture<'_, String>>,
    outbox: &mut VecDeque<String>,
    cx: &mut std::task::Context<'_>,
) {
    let mut i = 0;
    while i < running.len() {
        if let Poll::Ready(answer) = running[i].as_mut().poll(cx) {
            drop(running.swap_remove(i));
            outbox.push_back(answer);
        } else {
            i += 1;
        }
    }
}

/// The closing message, sent within the send timeout while the requests in flight keep running.
async fn closing<T: Transport>(
    transport: &mut T,
    reason: String,
    limits: Limits,
    running: &mut Vec<BoxFuture<'_, String>>,
) {
    let mut ignored = VecDeque::new();
    let mut send = pin!(transport.send(json(&Closing { closing: reason })));
    let mut timer = pin!(Timer::new(limits.send_timeout));
    poll_fn(|cx| {
        drive(running, &mut ignored, cx);
        if send.as_mut().poll(cx).is_ready() || timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        Poll::Pending
    })
    .await
}

/// After the closing message for a message over the limit: the transport's close frame with the
/// code 1009 and the same reason ([`Transport::close_with`]), within the send timeout while the
/// requests in flight keep running. The connection then ends by the closing handshake where the
/// transport has one, not by a reset.
async fn too_large<T: Transport>(
    transport: &mut T,
    error: &ServeError,
    limits: Limits,
    running: &mut Vec<BoxFuture<'_, String>>,
) {
    let reason = error.to_string();
    let mut ignored = VecDeque::new();
    let mut close = pin!(transport.close_with(1009, &reason));
    let mut timer = pin!(Timer::new(limits.send_timeout));
    poll_fn(|cx| {
        drive(running, &mut ignored, cx);
        if close.as_mut().poll(cx).is_ready() || timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        Poll::Pending
    })
    .await
}

/// Set when the connection ends: every store call of its requests fails from then on.
#[derive(Default)]
struct Cancel(std::sync::atomic::AtomicBool);

impl Cancel {
    fn set(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn check(&self) -> Result<(), StoreError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(StoreError::Unavailable(
                "the connection is closed: the request is cancelled".to_owned(),
            ))
        } else {
            Ok(())
        }
    }
}

/// The store of one connection's requests: each call checks that the connection is still there
/// first; a unit runs on the same check, so a cancelled unit fails at its next call and is rolled
/// back by the store.
struct Checked<'a, S> {
    inner: &'a S,
    cancel: &'a Cancel,
}

struct CheckedUnit<'a, U> {
    unit: U,
    cancel: &'a Cancel,
}

impl<U: AtomicUnit> AtomicUnit for CheckedUnit<'_, U> {
    type Output = U::Output;

    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit
            .run(&Checked {
                inner: store,
                cancel: self.cancel,
            })
            .await
    }
}

impl<S: Store> Store for Checked<'_, S> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.cancel.check()?;
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.cancel.check()?;
        self.inner.list(query).await
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.cancel.check()?;
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.cancel.check()?;
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.cancel.check()?;
        self.inner.update(pk, changes).await
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.cancel.check()?;
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.cancel.check()?;
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.cancel.check()?;
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.cancel.check()?;
        self.inner.update_where(query, changes).await
    }
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.cancel.check()?;
        self.inner.delete_where(query).await
    }
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        self.cancel.check()?;
        self.inner
            .atomic(CheckedUnit {
                unit,
                cancel: self.cancel,
            })
            .await
    }
}

enum Event {
    Send,
    Idle,
    Message(Result<Option<String>, TransportError>),
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("a message of the protocol is JSON")
}

/// What the requests of one connection share: its number, the operator's hook, the limit of
/// relation steps.
#[derive(Clone, Copy)]
struct Hook {
    connection: u64,
    hook: Option<ErrorHook>,
    relation_steps: usize,
}

impl Hook {
    fn call(&self, request: u64, error: &StoreError) {
        if let Some(ErrorHook(hook)) = self.hook {
            hook(&ErrorEvent {
                connection: self.connection,
                request,
                error,
            });
        }
    }
}

fn response(id: u64, result: Result<Answer, StoreError>, hook: Hook) -> String {
    let result = result.map_err(|e| WireError::from_store(e, id));
    match serde_json::to_string(&Response { id, result }) {
        Ok(text) => text,
        // a value with no JSON form (a non-finite float in a row): the store's failure
        Err(error) => {
            hook.call(
                id,
                &StoreError::Backend(format!("the answer has no JSON form: {error}")),
            );
            json(&Response {
                id,
                result: Err(WireError::Backend { request: id }),
            })
        }
    }
}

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

/// One request, planned and carried out: the response's text.
async fn answer<S: Store, D: Dispatch, C>(
    store: &S,
    models: &D,
    policy: &Policy<C>,
    ctx: &C,
    id: u64,
    op: super::protocol::Op,
    hook: Hook,
) -> String {
    let result = async {
        let planned = policy.apply(ctx, op)?;
        // the cost of the request bounded before the store is asked anything
        within_steps(&planned, hook.relation_steps)?;
        let model = planned.model();
        match models.visit(
            model,
            Execute {
                store,
                models,
                planned,
            },
        ) {
            Ok(done) => done.await,
            Err(_) => Err(not_allowed(model)),
        }
    }
    .await;
    if let Err(error) = &result {
        hook.call(id, error);
    }
    response(id, result, hook)
}

/// Refuses a plan whose query holds more than `max` relation steps, the policy's included.
fn within_steps(planned: &Planned, max: usize) -> Result<(), StoreError> {
    let query = match planned {
        Planned::Read { query, .. }
        | Planned::UpdateWhere { query, .. }
        | Planned::DeleteWhere { query, .. } => query,
        _ => return Ok(()),
    };
    let mut steps = 0usize;
    let mut stack: Vec<&Cond> = query.filter.iter().collect();
    while let Some(cond) = stack.pop() {
        match cond {
            Cond::Via { cond, .. } => {
                steps += 1;
                if steps > max {
                    return Err(QueryError::TooLarge(format!(
                        "more than {max} relation steps in one request, the policy's narrowings included (the server's limit)"
                    ))
                    .into());
                }
                stack.push(cond);
            }
            Cond::And(parts) | Cond::Or(parts) => stack.extend(parts),
            Cond::Not(inner) | Cond::Secret(inner) => stack.push(inner),
            _ => {}
        }
    }
    // the size of the query as composed: a refusal says the narrowings count too (the request
    // itself was checked within the limits before)
    crate::query::check_size(query).map_err(|error| match error {
        QueryError::TooLarge(what) => {
            QueryError::TooLarge(format!("{what}, the policy's narrowings included")).into()
        }
        other => other.into(),
    })
}

struct Execute<'a, S, D> {
    store: &'a S,
    models: &'a D,
    planned: Planned,
}

impl<'a, S: Store, D: Dispatch> ModelVisitor for Execute<'a, S, D> {
    type Output = BoxFuture<'a, Result<Answer, StoreError>>;

    fn visit<M: BridgeModel>(self) -> Self::Output {
        Box::pin(execute::<M, S, D>(self.store, self.models, self.planned))
    }
}

// --- carrying out a plan, typed ------------------------------------------------------------------

/// A planned query as the model's: checked (a narrowing may name a secret field: it is the
/// server's own condition).
fn typed<M: BridgeModel>(raw: RawQuery) -> Result<Query<M>, StoreError> {
    let query = Query::from_raw(raw);
    query.check()?;
    Ok(query)
}

fn key_of<M: BridgeModel>(pk: &M::Pk) -> Result<Value, StoreError> {
    serde_json::to_value(pk).map_err(|e| json_error(M::LABEL, &e))
}

/// The rows of `keys` (a JSON key, or an `in` list) that satisfy `rule`: unordered, unsliced.
fn within<M: BridgeModel>(keys: Cond, rule: &Cond) -> Result<Query<M>, StoreError> {
    typed(RawQuery {
        filter: Some(Cond::And(vec![rule.clone(), keys])),
        default_ordering: false,
        ..RawQuery::default()
    })
}

fn key_is<M: BridgeModel>(pk: &M::Pk) -> Result<Cond, StoreError> {
    Ok(Cond::Lookup {
        field: M::PK.to_owned(),
        op: Lookup::Exact,
        value: key_of::<M>(pk)?,
    })
}

fn keys_in<M: BridgeModel>(keys: Vec<Value>) -> Cond {
    Cond::Lookup {
        field: M::PK.to_owned(),
        op: Lookup::In,
        value: Value::Array(keys),
    }
}

/// Whether the row `pk` satisfies `rule`.
async fn holds<M: BridgeModel, S: Store>(
    store: &S,
    pk: &M::Pk,
    rule: &Cond,
) -> Result<bool, StoreError> {
    Ok(store.count(within::<M>(key_is::<M>(pk)?, rule)?).await? == 1)
}

/// The row `pk` if it satisfies `rule`, locked until the unit ends (`select_for_update`): what a
/// write decides on cannot change under it before it commits.
async fn locked<M: BridgeModel, S: Store>(
    store: &S,
    pk: &M::Pk,
    rule: &Cond,
) -> Result<Option<M>, StoreError> {
    let query = within::<M>(key_is::<M>(pk)?, rule)?.select_for_update();
    Ok(store.list(query).await?.into_iter().next())
}

fn row_of<M: BridgeModel>(row: &M) -> Result<Value, StoreError> {
    serde_json::to_value(row).map_err(|e| json_error(M::LABEL, &e))
}

async fn execute<M: BridgeModel, S: Store, D: Dispatch>(
    store: &S,
    models: &D,
    planned: Planned,
) -> Result<Answer, StoreError> {
    match planned {
        Planned::Read { query, answer, .. } => match answer {
            ReadAnswer::Row => {
                let rows = store.list(typed::<M>(query)?).await?;
                Ok(Answer::Row(rows.first().map(row_of).transpose()?))
            }
            ReadAnswer::Rows { max } => {
                let rows = store.list(typed::<M>(query)?).await?;
                if rows.len() as u64 > max {
                    return Err(StoreError::Refused(format!(
                        "more than {max} rows: slice the query"
                    )));
                }
                Ok(Answer::Rows(
                    rows.iter().map(row_of).collect::<Result<_, _>>()?,
                ))
            }
            ReadAnswer::Count => Ok(Answer::Count(store.count(typed::<M>(query)?).await?)),
        },
        Planned::Insert {
            new,
            after,
            read: shows,
            ..
        } => {
            let new = write_part::<M, M::New>("New", new)?;
            let unit = Shown {
                unit: InsertUnit::<M> { new, after },
                shows,
            };
            answered(store.atomic(unit).await?)
        }
        Planned::Update {
            pk,
            changes,
            rule,
            read: shows,
            fixed,
            ..
        } => {
            let pk = read::<M, M::Pk>("the key", pk)?;
            let named = fixed_named(&changes, &fixed);
            let changes = write_part::<M, M::Changes>("Changes", changes)?;
            let unit = Shown {
                unit: UpdateUnit::<M> {
                    pk,
                    changes,
                    rule,
                    named,
                    read: shows.clone(),
                },
                shows,
            };
            answered(store.atomic(unit).await?)
        }
        Planned::Save {
            row,
            update,
            insert,
            readonly,
            on_insert,
            read: shows,
            client_key,
            ..
        } => {
            let typed_row = write_part::<M, M>("the row", row.clone())?;
            let unit = SaveUnit::<M> {
                pk: typed_row.pk(),
                row,
                update,
                insert,
                readonly,
                on_insert,
                read: shows.clone(),
                client_key,
                marker: std::marker::PhantomData,
            };
            answered(store.atomic(Shown { unit, shows }).await?)
        }
        Planned::Delete {
            pk, rule, cascade, ..
        } => {
            let pk = read::<M, M::Pk>("the key", pk)?;
            let unit = DeleteUnit::<M, D> {
                pk,
                rule,
                cascade,
                models,
            };
            Ok(Answer::Deleted(store.atomic(unit).await?))
        }
        Planned::UpdateWhere {
            query,
            changes,
            rule,
            max,
            read: shows,
            fixed,
            ..
        } => {
            if query.is_sliced() {
                return Err(QueryError::Sliced(UPDATE_SLICED).into());
            }
            let query = typed::<M>(query)?;
            let named = fixed_named(&changes, &fixed);
            let changes = write_part::<M, M::Changes>("Changes", changes)?;
            let unit = UpdateWhereUnit::<M> {
                query,
                changes,
                rule,
                max,
                shows,
                named,
            };
            Ok(Answer::Count(store.atomic(unit).await?))
        }
        Planned::DeleteWhere { query, cascade, .. } => {
            let query = typed::<M>(query)?;
            let unit = DeleteWhereUnit::<M, D> {
                query,
                cascade,
                models,
            };
            Ok(Answer::Deleted(store.atomic(unit).await?))
        }
        Planned::ExpressionValues {
            name,
            pks,
            read: rule,
            ..
        } => {
            let keys = pks
                .into_iter()
                .map(|pk| read::<M, M::Pk>("a key", pk).and_then(|pk| key_of::<M>(&pk)))
                .collect::<Result<Vec<_>, _>>()?;
            // only the rows the caller may read
            let visible = store.list(within::<M>(keys_in::<M>(keys), &rule)?).await?;
            let pks = visible.iter().map(BridgeModel::pk).collect();
            let values = store.expression_values::<M>(&name, pks).await?;
            Ok(Answer::Values(
                values
                    .into_iter()
                    .map(|(pk, value)| Ok((key_of::<M>(&pk)?, value)))
                    .collect::<Result<_, StoreError>>()?,
            ))
        }
    }
}

/// A write's unit, then, in the same unit (so before it commits, on the very row it wrote): whether
/// the caller may read the row. Only then is the row answered; otherwise `Row(None)`, "written,
/// but not a row this caller may read" (`RemoteStore` gives `NotShown`). A write rule wider than
/// the read rule must not read past it.
struct Shown<U> {
    unit: U,
    shows: Option<Cond>,
}

impl<M: BridgeModel, U: AtomicUnit<Output = M>> AtomicUnit for Shown<U> {
    type Output = Option<M>;

    async fn run<S: Store>(self, store: &S) -> Result<Option<M>, StoreError> {
        let stored = self.unit.run(store).await?;
        let visible = match &self.shows {
            Some(rule) => holds::<M, S>(store, &stored.pk(), rule).await?,
            None => false,
        };
        Ok(visible.then_some(stored))
    }
}

fn answered<M: BridgeModel>(row: Option<M>) -> Result<Answer, StoreError> {
    Ok(Answer::Row(row.as_ref().map(row_of).transpose()?))
}

struct InsertUnit<M: BridgeModel> {
    new: M::New,
    after: Cond,
}

impl<M: BridgeModel> AtomicUnit for InsertUnit<M> {
    type Output = M;

    async fn run<S: Store>(self, store: &S) -> Result<M, StoreError> {
        let stored = store.insert::<M>(self.new).await?;
        if !holds::<M, S>(store, &stored.pk(), &self.after).await? {
            return Err(not_allowed(M::LABEL));
        }
        Ok(stored)
    }
}

struct UpdateUnit<M: BridgeModel> {
    pk: M::Pk,
    changes: M::Changes,
    rule: Cond,
    /// The fixed fields the changes name, with the values they give.
    named: Vec<(&'static str, Value)>,
    /// The read rule: a fixed field is compared with the stored value only on a row the caller
    /// may read.
    read: Option<Cond>,
}

/// A fixed field named on a row the caller may not read: refused whatever its value (the same
/// answer, after the same store calls, as a wrong value), so the stored value cannot be guessed.
async fn guessable<M: BridgeModel, S: Store>(
    store: &S,
    pk: &M::Pk,
    read: &Option<Cond>,
    first: Option<&'static str>,
) -> Result<(), StoreError> {
    let Some(first) = first else {
        return Ok(());
    };
    let readable = match read {
        Some(rule) => holds::<M, S>(store, pk, rule).await?,
        None => false,
    };
    if readable {
        Ok(())
    } else {
        Err(not_allowed(&format!("{}.{first}", M::LABEL)))
    }
}

/// The fixed fields (read-only, set on insert) that `changes` names, with their values.
fn fixed_named(changes: &Value, fixed: &[&'static str]) -> Vec<(&'static str, Value)> {
    fixed
        .iter()
        .filter_map(|name| changes.get(*name).map(|v| (*name, v.clone())))
        .collect()
}

/// A fixed field named with another value than the stored one: refused, naming the field.
fn unchanged<M: BridgeModel>(
    stored: &M,
    named: &[(&'static str, Value)],
) -> Result<(), StoreError> {
    if named.is_empty() {
        return Ok(());
    }
    let stored = row_of(stored)?;
    for (name, value) in named {
        if stored.get(*name) != Some(value) {
            return Err(not_allowed(&format!("{}.{name}", M::LABEL)));
        }
    }
    Ok(())
}

impl<M: BridgeModel> AtomicUnit for UpdateUnit<M> {
    type Output = M;

    async fn run<S: Store>(self, store: &S) -> Result<M, StoreError> {
        // outside the narrowing: as a missing row (the store's own answer to one); within it,
        // locked
        let Some(before) = locked::<M, S>(store, &self.pk, &self.rule).await? else {
            return Err(StoreError::DoesNotExist {
                model: M::LABEL.to_owned(),
            });
        };
        let first = self.named.first().map(|(name, _)| *name);
        guessable::<M, S>(store, &self.pk, &self.read, first).await?;
        unchanged(&before, &self.named)?;
        let stored = store.update::<M>(self.pk.clone(), self.changes).await?;
        if !holds::<M, S>(store, &self.pk, &self.rule).await? {
            return Err(not_allowed(M::LABEL));
        }
        Ok(stored)
    }
}

struct SaveUnit<M: BridgeModel> {
    pk: M::Pk,
    row: Value,
    update: Option<Cond>,
    insert: Option<Cond>,
    readonly: Vec<&'static str>,
    on_insert: Vec<(&'static str, Value)>,
    read: Option<Cond>,
    client_key: bool,
    marker: std::marker::PhantomData<fn() -> M>,
}

impl<M: BridgeModel> AtomicUnit for SaveUnit<M> {
    type Output = M;

    async fn run<S: Store>(self, store: &S) -> Result<M, StoreError> {
        let SaveUnit {
            pk,
            mut row,
            update,
            insert,
            readonly,
            on_insert,
            read,
            client_key,
            ..
        } = self;
        // an update or an insert is decided here, in the unit, on the locked row: a row committed
        // meanwhile is updated only within the update rule, and an insert never overwrites one
        let within = match &update {
            Some(rule) => locked::<M, S>(store, &pk, rule).await?,
            None => None,
        };
        if let (Some(stored), Some(rule)) = (within, &update) {
            // an update: the fields a request may not set are as stored (compared only on a row
            // the caller may read). A read-only field the store sets itself (`auto_now`,
            // `auto_now_add`) is not compared: a row read before another write carries an
            // outdated one. Whatever the row says of it, the stored value is what the store is
            // given, so the answer does not depend on the value and tells nothing of it.
            let stores =
                |name: &str| M::field_meta(name).is_some_and(|f| f.auto_now || f.auto_now_add);
            let first = readonly
                .iter()
                .copied()
                .find(|name| !stores(name) && row.get(*name).is_some());
            guessable::<M, S>(store, &pk, &read, first).await?;
            let stored = row_of(&stored)?;
            for name in &readonly {
                if stores(name) {
                    if let (Some(fields), Some(value)) = (row.as_object_mut(), stored.get(*name)) {
                        fields.insert((*name).to_owned(), value.clone());
                    }
                } else if row.get(*name) != stored.get(*name) {
                    return Err(not_allowed(&format!("{}.{name}", M::LABEL)));
                }
            }
            let saved = store.save(write_part::<M, M>("the row", row)?).await?;
            if !holds::<M, S>(store, &pk, rule).await? {
                return Err(not_allowed(M::LABEL));
            }
            return Ok(saved);
        }
        // an insert with the caller's key: where the database assigns keys, only if the policy
        // allows it (the same answer whether the key is taken or not)
        if !client_key {
            return Err(super::policy::key_assigned(M::LABEL));
        }
        // the key is taken by a row the caller may not update
        if locked::<M, S>(store, &pk, &Cond::All).await?.is_some() {
            return Err(not_allowed(M::LABEL));
        }
        let Some(rule) = insert else {
            return Err(not_allowed(M::LABEL));
        };
        let fields = row.as_object_mut().expect("a row is an object (planned)");
        for name in &readonly {
            let set = on_insert.iter().find(|(n, _)| n == name);
            match set {
                Some((_, value)) => {
                    fields.insert((*name).to_owned(), value.clone());
                }
                None if fields.get(*name).is_some_and(|v| !v.is_null()) => {
                    return Err(not_allowed(&format!("{}.{name}", M::LABEL)));
                }
                None => {}
            }
        }
        // an INSERT: a row committed with the key meanwhile is a conflict, never overwritten
        let saved = store
            .insert::<M>(write_part::<M, M::New>("the row", row)?)
            .await?;
        if !holds::<M, S>(store, &saved.pk(), &rule).await? {
            return Err(not_allowed(M::LABEL));
        }
        Ok(saved)
    }
}

struct DeleteUnit<'a, M: BridgeModel, D> {
    pk: M::Pk,
    rule: Cond,
    cascade: Cascade,
    models: &'a D,
}

impl<M: BridgeModel, D: Dispatch> AtomicUnit for DeleteUnit<'_, M, D> {
    type Output = Deleted;

    async fn run<S: Store>(self, store: &S) -> Result<Deleted, StoreError> {
        // outside the narrowing: as a missing row, nothing deleted; within it, locked
        if locked::<M, S>(store, &self.pk, &self.rule).await?.is_none() {
            return Ok(Deleted::default());
        }
        let key = key_of::<M>(&self.pk)?;
        let walk = within_cascade(
            store,
            self.models,
            &self.cascade,
            M::LABEL,
            vec![key.clone()],
        )
        .await?;
        let answer = shown(
            store,
            self.models,
            &self.cascade,
            M::LABEL,
            walk.deleted(M::LABEL, M::PK, vec![key]),
        )
        .await?;
        store.delete::<M>(self.pk).await?;
        still_within(store, self.models, M::LABEL, walk.set).await?;
        Ok(answer)
    }
}

/// Checks, before a delete of the rows `keys` of `root`, every row its `on_delete` rules reach,
/// recursively, as the registry describes them (the metadata both stores delete by: `MemoryStore`'s
/// collector reads the same `RelationMeta::on_delete`, `SeaOrmStore`'s generated collector was
/// generated from the same description): a row deleted by CASCADE within its model's delete rule,
/// a row whose key is set to NULL or its default within its model's update rule, the field not
/// fixed. The link rows of a many-to-many follow the rows they link. Any row outside: the whole
/// request is refused with the standard text, never naming the dependent rows. PROTECT and
/// RESTRICT are the store's, as for any delete.
async fn within_cascade<S: Store, D: Dispatch>(
    store: &S,
    models: &D,
    cascade: &Cascade,
    root: &'static str,
    keys: Vec<Value>,
) -> Result<Walk, StoreError> {
    use crate::model::{OnDelete, RelationKind};

    let refused = || not_allowed(root);
    // the link tables Django created: their rows follow the rows they link, unless the policy
    // names the table (then its delete rule applies, as to any model)
    let links: std::collections::HashSet<&str> = models
        .models()
        .iter()
        .flat_map(|m| m.relations.iter().filter_map(|r| r.through))
        .filter(|t| t.auto_created)
        .map(|t| t.label)
        .collect();
    let mut set_rows = Vec::new();
    let mut deleted = Vec::new();
    let mut seen: std::collections::HashSet<(&'static str, String)> = Default::default();
    let mut reached = 0usize;
    let mut work = vec![(root, keys)];
    while let Some((label, keys)) = work.pop() {
        let keys: Vec<Value> = keys
            .into_iter()
            .filter(|k| seen.insert((label, k.to_string())))
            .collect();
        if keys.is_empty() {
            continue;
        }
        let pk = models.model(label).ok_or_else(refused)?.pk;
        for meta in models.models() {
            for rel in meta.relations {
                if rel.target != label
                    || !matches!(rel.kind, RelationKind::ForeignKey | RelationKind::OneToOne)
                {
                    continue;
                }
                let deletes = match rel.on_delete {
                    OnDelete::Cascade => true,
                    OnDelete::SetNull | OnDelete::SetDefault(_) => false,
                    _ => continue,
                };
                // the rows of `meta` pointing to the rows `keys`
                let pointing = Cond::Via {
                    relation: rel.name.to_owned(),
                    cond: Box::new(Cond::Lookup {
                        field: pk.to_owned(),
                        op: Lookup::In,
                        value: Value::Array(keys.clone()),
                    }),
                };
                let found = visited(
                    models,
                    meta.label,
                    Keys {
                        store,
                        filter: pointing,
                    },
                )
                .ok_or_else(refused)?
                .await?;
                if found.is_empty() {
                    continue;
                }
                reached += found.len();
                if reached > crate::query::MAX_IN {
                    return Err(refused());
                }
                let rule = if deletes {
                    if links.contains(meta.label) && !cascade.named(meta.label) {
                        // the link rows of a many-to-many follow the rows they link
                        deleted.push(SetRows {
                            label: meta.label,
                            pk: meta.pk,
                            keys: found.clone(),
                            rule: Cond::All,
                        });
                        work.push((meta.label, found));
                        continue;
                    }
                    cascade.delete(meta.label)
                } else {
                    if cascade.fixed(meta.label, rel.field) {
                        return Err(refused());
                    }
                    cascade.update(meta.label)
                };
                let Some(rule) = rule else {
                    return Err(refused());
                };
                let these = Cond::Lookup {
                    field: meta.pk.to_owned(),
                    op: Lookup::In,
                    value: Value::Array(found.clone()),
                };
                let within = Cond::And(vec![rule.clone(), these]);
                let n = visited(
                    models,
                    meta.label,
                    Count {
                        store,
                        filter: within,
                    },
                )
                .ok_or_else(refused)?
                .await?;
                if n != found.len() as u64 {
                    return Err(refused());
                }
                if deletes {
                    deleted.push(SetRows {
                        label: meta.label,
                        pk: meta.pk,
                        keys: found.clone(),
                        rule: rule.clone(),
                    });
                    work.push((meta.label, found));
                } else {
                    set_rows.push(SetRows {
                        label: meta.label,
                        pk: meta.pk,
                        keys: found,
                        rule: rule.clone(),
                    });
                }
            }
        }
    }
    Ok(Walk {
        set: set_rows,
        deleted,
    })
}

/// What a delete reaches: the rows it sets to NULL or a default, the rows it deletes through
/// CASCADE.
struct Walk {
    set: Vec<SetRows>,
    deleted: Vec<SetRows>,
}

/// What a delete removes, as its answer counts it: per model, only the rows the caller may read
/// (counted before the delete). A delete whose rows the caller may not read says nothing of them.
async fn shown<S: Store, D: Dispatch>(
    store: &S,
    models: &D,
    cascade: &Cascade,
    root: &'static str,
    rows: Vec<(&'static str, &'static str, Vec<Value>)>,
) -> Result<Deleted, StoreError> {
    let mut counts = Vec::new();
    for (label, pk, keys) in rows {
        let Some(read) = cascade.read(label) else {
            continue;
        };
        if keys.is_empty() {
            continue;
        }
        let these = Cond::Lookup {
            field: pk.to_owned(),
            op: Lookup::In,
            value: Value::Array(keys),
        };
        let filter = Cond::And(vec![read.clone(), these]);
        let n = visited(models, label, Count { store, filter })
            .ok_or_else(|| not_allowed(root))?
            .await?;
        counts.push((label.to_owned(), n));
    }
    Ok(Deleted::from_counts(counts))
}

impl Walk {
    /// The rows deleted, `root`'s first.
    fn deleted(
        &self,
        root: &'static str,
        pk: &'static str,
        keys: Vec<Value>,
    ) -> Vec<(&'static str, &'static str, Vec<Value>)> {
        let mut all = vec![(root, pk, keys)];
        all.extend(self.deleted.iter().map(|d| (d.label, d.pk, d.keys.clone())));
        all
    }
}

/// Rows a delete sets to NULL or to a default, and the update rule they must still satisfy.
struct SetRows {
    label: &'static str,
    pk: &'static str,
    keys: Vec<Value>,
    rule: Cond,
}

/// After the delete, in the same atomic unit: every row set to NULL or its default still within
/// the caller's update rule, as after any update; otherwise refused (and the unit undone).
async fn still_within<S: Store, D: Dispatch>(
    store: &S,
    models: &D,
    root: &'static str,
    set: Vec<SetRows>,
) -> Result<(), StoreError> {
    for rows in set {
        let these = Cond::Lookup {
            field: rows.pk.to_owned(),
            op: Lookup::In,
            value: Value::Array(rows.keys),
        };
        // a row the same delete removed too (a chain of SET_NULL inside the deleted rows) is gone:
        // only the rows still there are checked
        let n = visited(
            models,
            rows.label,
            Count {
                store,
                filter: these.clone(),
            },
        )
        .ok_or_else(|| not_allowed(root))?
        .await?;
        let within = Cond::And(vec![rows.rule, these]);
        let kept = visited(
            models,
            rows.label,
            Count {
                store,
                filter: within,
            },
        )
        .ok_or_else(|| not_allowed(root))?
        .await?;
        if kept != n {
            return Err(not_allowed(root));
        }
    }
    Ok(())
}

/// The visit of a model by label; None when the dispatcher does not know it.
fn visited<D: Dispatch, V: ModelVisitor>(models: &D, label: &str, visitor: V) -> Option<V::Output> {
    models.visit(label, visitor).ok()
}

/// The keys of the rows of a model meeting `filter`.
struct Keys<'a, S> {
    store: &'a S,
    filter: Cond,
}

impl<'a, S: Store> ModelVisitor for Keys<'a, S> {
    type Output = BoxFuture<'a, Result<Vec<Value>, StoreError>>;

    fn visit<M: BridgeModel>(self) -> Self::Output {
        Box::pin(async move {
            // the rows a delete reaches, locked in key order as the rows it deletes
            let filter = unordered::<M>(self.filter)?.into_raw();
            let rows = self
                .store
                .list(locked_in_key_order::<M>(filter, None))
                .await?;
            rows.iter().map(|r| key_of::<M>(&r.pk())).collect()
        })
    }
}

/// How many rows of a model meet `filter`.
struct Count<'a, S> {
    store: &'a S,
    filter: Cond,
}

impl<'a, S: Store> ModelVisitor for Count<'a, S> {
    type Output = BoxFuture<'a, Result<u64, StoreError>>;

    fn visit<M: BridgeModel>(self) -> Self::Output {
        Box::pin(async move { self.store.count(unordered::<M>(self.filter)?).await })
    }
}

/// The rows of `raw` (unsliced: a slice is refused before), at most `limit` (if any), locked in key order
/// whatever the order the client asked for: two units that lock the same rows lock them in the
/// same order, so they wait for each other instead of deadlocking.
fn locked_in_key_order<M: BridgeModel>(raw: RawQuery, limit: Option<u64>) -> Query<M> {
    let raw = RawQuery {
        order: vec![crate::query::Order::Field {
            name: M::PK.to_owned(),
            desc: false,
        }],
        default_ordering: false,
        reversed: false,
        ..raw
    };
    Query::from_raw(raw.slice(0, limit)).select_for_update()
}

fn unordered<M: BridgeModel>(filter: Cond) -> Result<Query<M>, StoreError> {
    typed(RawQuery {
        filter: Some(filter),
        default_ordering: false,
        ..RawQuery::default()
    })
}

struct UpdateWhereUnit<M: BridgeModel> {
    query: Query<M>,
    changes: M::Changes,
    rule: Cond,
    max: u64,
    shows: Option<Cond>,
    named: Vec<(&'static str, Value)>,
}

impl<M: BridgeModel> AtomicUnit for UpdateWhereUnit<M> {
    type Output = u64;

    async fn run<S: Store>(self, store: &S) -> Result<u64, StoreError> {
        let max = self.max;
        let rows: Vec<M> = store
            .list(locked_in_key_order(
                self.query.into_raw(),
                Some(max.saturating_add(1)),
            ))
            .await?;
        if rows.len() as u64 > max {
            return Err(StoreError::Refused(format!(
                "more than {max} rows: narrow the query"
            )));
        }
        // the query is within the read rule (`Policy::apply`): every row is one the caller may
        // read, so comparing a fixed field tells nothing new
        for row in &rows {
            unchanged(row, &self.named)?;
        }
        let keys = rows
            .iter()
            .map(|r| key_of::<M>(&r.pk()))
            .collect::<Result<Vec<_>, _>>()?;
        let n = keys.len() as u64;
        let these = typed::<M>(RawQuery {
            filter: Some(keys_in::<M>(keys.clone())),
            default_ordering: false,
            ..RawQuery::default()
        })?;
        let changed = store.update_where(these, self.changes).await?;
        // every row changed still within the narrowing
        let kept = store
            .count(within::<M>(keys_in::<M>(keys.clone()), &self.rule)?)
            .await?;
        if kept != n {
            return Err(not_allowed(M::LABEL));
        }
        // the answer counts the rows changed that the caller may read (none when the changes
        // changed nothing, as Django's `update()` answers 0)
        if changed == 0 {
            return Ok(0);
        }
        match &self.shows {
            Some(read) => store.count(within::<M>(keys_in::<M>(keys), read)?).await,
            None => Ok(0),
        }
    }
}

struct DeleteWhereUnit<'a, M: BridgeModel, D> {
    query: Query<M>,
    cascade: Cascade,
    models: &'a D,
}

impl<M: BridgeModel, D: Dispatch> AtomicUnit for DeleteWhereUnit<'_, M, D> {
    type Output = Deleted;

    async fn run<S: Store>(self, store: &S) -> Result<Deleted, StoreError> {
        if !self.query.raw().is_sliced() {
            let limit = crate::query::MAX_IN as u64;
            let rows: Vec<M> = store
                .list(locked_in_key_order(
                    self.query.clone().into_raw(),
                    Some(limit + 1),
                ))
                .await?;
            if rows.len() as u64 > limit {
                return Err(not_allowed(M::LABEL));
            }
            let keys = rows
                .iter()
                .map(|r| key_of::<M>(&r.pk()))
                .collect::<Result<Vec<_>, _>>()?;
            let walk =
                within_cascade(store, self.models, &self.cascade, M::LABEL, keys.clone()).await?;
            let answer = shown(
                store,
                self.models,
                &self.cascade,
                M::LABEL,
                walk.deleted(M::LABEL, M::PK, keys.clone()),
            )
            .await?;
            // the rows listed, not the query once more: a row added since is not deleted unchecked
            let these = typed::<M>(RawQuery {
                filter: Some(keys_in::<M>(keys)),
                default_ordering: false,
                ..RawQuery::default()
            })?;
            store.delete_where(these).await?;
            still_within(store, self.models, M::LABEL, walk.set).await?;
            return Ok(answer);
        }
        Err(QueryError::Sliced(crate::store::DELETE_SLICED).into())
    }
}

// a server's future is `Send` where there are threads: `serve` can be spawned
#[cfg(not(target_arch = "wasm32"))]
const _: fn() = || {
    fn sent<F: Future + Send>(_: F) {}
    #[allow(unreachable_code, clippy::diverging_sub_expression)]
    fn check<T: Transport + 'static, S: Store, D: Dispatch>(t: T, s: &S, d: &D, p: &Policy<()>) {
        sent(serve(t, s, d, p, (), Limits::default()));
    }
    let _ = check::<super::transport::Loopback, crate::MemoryStore, NoModels>;
};

#[cfg(not(target_arch = "wasm32"))]
struct NoModels;

#[cfg(not(target_arch = "wasm32"))]
impl Dispatch for NoModels {
    fn visit<V: ModelVisitor>(&self, _: &str, visitor: V) -> Result<V::Output, V> {
        Err(visitor)
    }
    fn schema(&self) -> &'static str {
        ""
    }
    fn model(&self, _: &str) -> Option<&'static crate::ModelMeta> {
        None
    }
    fn models(&self) -> &'static [&'static crate::ModelMeta] {
        &[]
    }
}
