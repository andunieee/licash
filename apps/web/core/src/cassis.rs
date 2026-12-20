//! Cassis in the web wallet: a node run in the worker on the wallet's
//! notes, each hub it trusts a `licash::<host>` network, to pay Cassis
//! invoices, follow the order pages of merchants (`cop://`) and be paid
//! through a portal of its own while the page is open.
//!
//! The node starts with the first round or call that needs it, its
//! database in the private file system (`cassis.redb`), or in memory
//! for a wallet kept in memory. What it reports (payments, the order
//! page) reaches the page through [`set_notifier`].

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::{Arc, Mutex},
};

use cassis_core::NetworkId;
use cassis_licash::{hub_network, LicashAdapter};
use cassis_plugin::{
    decode_invoice, is_order_uri, test_nostr_relays, Cassis, CassisError, CassisListener,
    Direction, InMemoryBackend, IncomingPayment, InvoiceRequest, InvoiceSummary, OrderListener,
    OrderMode, OrderSession, PaymentOffer, PaymentReport, PaymentStatus, PaymentUpdate,
    PortalAction, PortalHello, PortalListener, PortalSession, RouteChoice,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use zeroize::Zeroizing;

use crate::{operations::WebWallet, opfs_file::OpfsFile, views::Failure};

/// The node's database in the private file system.
const DB_FILE: &str = "cassis.redb";
/// How long an invoice of the portal may be paid.
const INVOICE_EXPIRY_SECS: u64 = 600;
/// The payments the page is told of, newest first.
const LISTED: usize = 50;

/// What the node is started with.
pub struct Start {
    pub wallet: Arc<WebWallet>,
    pub seed: Zeroizing<[u8; 32]>,
    /// Whether the wallet is kept in the private file system.
    pub opfs: bool,
}

struct Session {
    plugin: Arc<Cassis>,
    wallet: Arc<WebWallet>,
    /// The networks added, by the URL of their hub.
    networks: RefCell<BTreeMap<String, NetworkId>>,
    shared: Arc<Mutex<Shared>>,
    order: RefCell<Option<Arc<OrderSession>>>,
}

/// What the plugin's listeners tell, for the page.
#[derive(Default)]
struct Shared {
    order: Option<Order>,
}

/// The order flow open, as its portal last drew it.
struct Order {
    uri: String,
    session: String,
    reusable: bool,
    page: Value,
    request: Option<Value>,
    offer: Option<PaymentOffer>,
    closed: Option<Option<String>>,
}

thread_local! {
    static SESSION: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
    static PROBLEM: RefCell<Option<String>> = const { RefCell::new(None) };
    static NOTIFY: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static STARTING: Rc<AsyncMutex<()>> = Rc::new(AsyncMutex::new(()));
    /// The shutdowns under way, each told once its database is closed.
    static STOPPING: RefCell<Vec<oneshot::Receiver<()>>> = const { RefCell::new(Vec::new()) };
}

/// Once every node stopped has let go of its database.
async fn stopped() {
    let pending = STOPPING.with_borrow_mut(std::mem::take);
    for done in pending {
        let _ = done.await;
    }
}

/// What tells the page that the state changed.
pub fn set_notifier(notify: Rc<dyn Fn()>) {
    NOTIFY.with_borrow_mut(|kept| *kept = Some(notify));
}

/// Tell the page, once out of whatever is under way.
fn notify() {
    wasm_bindgen_futures::spawn_local(async {
        if let Some(notify) = NOTIFY.with_borrow(Clone::clone) {
            notify();
        }
    });
}

fn failure(error: CassisError) -> Failure {
    match error {
        CassisError::Invalid { message } => Failure::invalid(message),
        CassisError::Network { message } | CassisError::NotYet { message } => {
            Failure::unavailable(message)
        }
        other => Failure::failed(other),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The Cassis seed phrase of the wallet of `seed`: twelve words.
fn words(seed: &[u8; 32]) -> Zeroizing<String> {
    let entropy = Zeroizing::new(licash::crypto::tagged_hash(
        "licash-web/cassis-seed/v1",
        &[seed],
    ));
    // Cassis' keys derive from twelve words.
    let mnemonic = bip39::Mnemonic::from_entropy(&entropy[..16]).expect("16 bytes of entropy");
    Zeroizing::new(mnemonic.to_string())
}

/// The node of the wallet open, started if it is not, with a network for
/// each hub the wallet trusts.
async fn session(start: Start) -> Result<Rc<Session>, Failure> {
    let starting = STARTING.with(Rc::clone);
    let _starting = starting.lock().await;
    let kept = SESSION.with_borrow(Clone::clone);
    let session = match kept {
        Some(session) if Arc::ptr_eq(&session.wallet, &start.wallet) => session,
        kept => {
            if let Some(old) = kept {
                SESSION.with_borrow_mut(|session| *session = None);
                old.plugin.shutdown().await;
            }
            let started = begin(&start).await;
            PROBLEM.with_borrow_mut(|problem| {
                *problem = started.as_ref().err().map(Failure::to_string)
            });
            let session = Rc::new(started?);
            SESSION.with_borrow_mut(|kept| *kept = Some(session.clone()));
            notify();
            session
        }
    };
    sync_networks(&session).await;
    Ok(session)
}

async fn begin(start: &Start) -> Result<Session, Failure> {
    // The browser lets one handle at a time hold the file.
    stopped().await;
    let relays = if start.wallet.network().is_test() {
        test_nostr_relays()
    } else {
        Vec::new()
    };
    let words = words(&start.seed);
    let plugin = if start.opfs {
        let file = OpfsFile::open(DB_FILE).await.map_err(|e| {
            Failure::unavailable(format!("Cassis' database is open in another tab: {e}"))
        })?;
        Cassis::with_storage(&words, relays, file)
    } else {
        Cassis::with_storage(&words, relays, InMemoryBackend::new())
    }
    .map_err(failure)?;
    let shared = Arc::new(Mutex::new(Shared::default()));
    plugin.set_listener(Arc::new(Payments));
    plugin.serve_portal(Arc::new(Portal::default())).await;
    plugin.start().await.map_err(failure)?;
    Ok(Session {
        plugin,
        wallet: start.wallet.clone(),
        networks: RefCell::default(),
        shared,
        order: RefCell::default(),
    })
}

/// Add a network for each hub the wallet trusts, and remove those of the
/// hubs it no longer does. A hub that cannot be named as one (an onion
/// service's) is left out.
async fn sync_networks(session: &Session) {
    let Ok(hubs) = session.wallet.hubs() else {
        return;
    };
    let trusted: HashMap<String, NetworkId> = hubs
        .into_iter()
        .filter_map(|(url, _)| hub_network(&url).ok().map(|id| (url, id)))
        .collect();
    let added: Vec<(String, NetworkId)> = session
        .networks
        .borrow()
        .iter()
        .map(|(url, id)| (url.clone(), id.clone()))
        .collect();
    for (url, id) in added {
        if !trusted.contains_key(&url) {
            session.plugin.remove_network(&id).await;
            session.networks.borrow_mut().remove(&url);
        }
    }
    let span = tracing::info_span!("node", node = "cassis");
    for (url, id) in trusted {
        if session.networks.borrow().contains_key(&url) {
            continue;
        }
        match LicashAdapter::with_wallet(session.wallet.clone(), &url, &span) {
            Ok(adapter) => {
                session.plugin.add_network(Arc::new(adapter)).await;
                session.networks.borrow_mut().insert(url, id);
            }
            Err(error) => tracing::warn!("cassis: hub {url} left out: {error}"),
        }
    }
}

/// Start the node if it is not, and settle what is in flight: the
/// worker's round.
pub async fn round(start: Option<Start>) {
    let Some(start) = start else {
        stop();
        return;
    };
    if let Ok(session) = session(start).await {
        let _ = session.plugin.sync().await;
    }
}

/// Stop the node: the wallet closed.
pub fn stop() {
    PROBLEM.with_borrow_mut(|problem| *problem = None);
    if let Some(session) = SESSION.with_borrow_mut(Option::take) {
        let (done, waited) = oneshot::channel();
        STOPPING.with_borrow_mut(|stopping| stopping.push(waited));
        wasm_bindgen_futures::spawn_local(async move {
            if let Some(order) = session.order.borrow_mut().take() {
                order.close();
            }
            session.plugin.shutdown().await;
            // The database closes with the last of the node.
            drop(session);
            let _ = done.send(());
        });
    }
}

/// Delete the node's database: the wallet is erased.
pub async fn erase() {
    stop();
    stopped().await;
    let _ = OpfsFile::remove(DB_FILE).await;
}

fn status(status: &PaymentStatus) -> Value {
    match status {
        PaymentStatus::Pending => json!({"kind": "pending"}),
        PaymentStatus::Succeeded { preimage } => json!({"kind": "succeeded", "preimage": preimage}),
        PaymentStatus::Failed { reason } => json!({"kind": "failed", "reason": reason}),
        PaymentStatus::Refunded => json!({"kind": "refunded"}),
    }
}

fn invoice(summary: &InvoiceSummary) -> Value {
    json!({
        "payment_hash": summary.payment_hash,
        "amount_msat": summary.amount_msat,
        "expires_at": summary.expires_at,
        "description": summary.description,
        "networks": summary.networks,
        "payee": summary.payee,
        "json": summary.json,
    })
}

fn route(choice: &RouteChoice) -> Value {
    json!({
        "network": choice.network,
        "cost_msat": choice.cost_msat,
        "fee_msat": choice.fee_msat,
        "expected_wait_secs": choice.expected_wait_secs,
        "hops": choice.hops.iter().map(|hop| json!({"router": hop.router, "from": hop.from, "to": hop.to})).collect::<Vec<_>>(),
    })
}

fn report(report: &PaymentReport) -> Value {
    json!({
        "payment_hash": report.payment_hash,
        "status": status(&report.status),
        "failure": report.failure.as_ref().map(|failure| failure.message.clone()),
    })
}

/// What the page shows of Cassis.
pub fn state() -> Value {
    let problem = PROBLEM.with_borrow(Clone::clone);
    let Some(session) = SESSION.with_borrow(Clone::clone) else {
        return json!({"running": false, "problem": problem});
    };
    let payments: Vec<Value> = session
        .plugin
        .payments()
        .unwrap_or_default()
        .iter()
        .take(LISTED)
        .map(|payment| {
            json!({
                "payment_hash": payment.payment_hash,
                "incoming": payment.direction == Direction::Incoming,
                "amount_msat": payment.amount_msat,
                "network": payment.network,
                "at": payment.at,
                "status": status(&payment.status),
            })
        })
        .collect();
    let networks: Vec<String> = session
        .networks
        .borrow()
        .values()
        .map(|id| id.0.clone())
        .collect();
    let order = lock(&session.shared).order.as_ref().map(|order| {
        json!({
            "uri": order.uri,
            "session": order.session,
            "reusable": order.reusable,
            "page": order.page,
            "request": order.request,
            "offer": order.offer.as_ref().map(|offer| json!({"amount_sat": offer.amount_sat, "description": offer.description})),
            "closed": order.closed.is_some(),
            "reason": order.closed.clone().flatten(),
        })
    });
    json!({
        "running": true, "problem": problem, "networks": networks,
        "payments": payments, "order": order,
    })
}

struct Payments;

impl CassisListener for Payments {
    fn on_payment_update(&self, _update: PaymentUpdate) {
        notify();
    }

    fn on_incoming(&self, _payment: IncomingPayment) {
        notify();
    }
}

/// The order flow's listener: what its portal draws and asks.
struct OrderView {
    shared: Arc<Mutex<Shared>>,
}

impl OrderView {
    fn update(&self, change: impl FnOnce(&mut Order)) {
        if let Some(order) = lock(&self.shared).order.as_mut() {
            change(order);
        }
        notify();
    }
}

impl OrderListener for OrderView {
    fn on_page(&self, page: String) {
        let page = serde_json::from_str(&page).unwrap_or(Value::Null);
        self.update(|order| order.page = page);
    }

    fn on_payment_request(&self, summary: InvoiceSummary) {
        self.update(|order| order.request = Some(invoice(&summary)));
    }

    fn on_payment_offer(&self, offer: PaymentOffer) {
        self.update(|order| order.offer = Some(offer));
    }

    fn on_closed(&self, reason: Option<String>) {
        self.update(|order| order.closed = Some(reason));
    }
}

/// The wallet's own portal: a payer opens its link and is asked to pay
/// the amount it names, or the one the payer types.
#[derive(Default)]
struct Portal {
    /// What each flow is for, by its session, as its link said.
    descriptions: Mutex<HashMap<String, Option<String>>>,
}

/// The page of a flow of the portal.
fn portal_page(
    amount_sat: Option<u64>,
    description: Option<&str>,
    status: Option<(&str, String)>,
) -> String {
    let mut children = vec![
        json!({"id": "title", "type": "text", "variant": "h1", "text": match amount_sat {
            Some(sats) => format!("Pay {sats} sat"),
            None => "Pay".into(),
        }}),
    ];
    if let Some(description) = description {
        children.push(json!({"id": "description", "type": "text", "text": description}));
    }
    if amount_sat.is_none() {
        children.push(json!({"id": "amount", "type": "input", "variant": "number", "label": "Amount (sat)", "placeholder": "1000", "bind": "pay.amount"}));
    }
    if let Some((variant, text)) = status {
        children.push(json!({"id": "status", "type": "notice", "variant": variant, "text": text}));
    }
    if amount_sat.is_none() {
        children.push(json!({"id": "continue", "type": "button", "variant": "primary", "label": "Continue", "onPress": {"action": "continue"}}));
    }
    json!([{"id": "page", "type": "column", "children": children}]).to_string()
}

/// What the payer typed as the amount, in sats.
fn typed_amount(signals: &str) -> Option<u64> {
    let signals: Value = serde_json::from_str(signals).ok()?;
    let amount = &signals["pay"]["amount"];
    let sats = match amount {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }?;
    (sats > 0).then_some(sats)
}

fn ask(flow: Arc<PortalSession>, amount_sat: u64, description: Option<String>, fixed: bool) {
    wasm_bindgen_futures::spawn_local(async move {
        let request = InvoiceRequest {
            amount_msat: amount_sat.saturating_mul(1000),
            networks: Vec::new(),
            description: description.clone(),
            expires_in_secs: INVOICE_EXPIRY_SECS,
        };
        let status = match flow.request_payment(request).await {
            Ok(_) => (
                "info",
                format!("Pay the invoice for {amount_sat} sat in your wallet."),
            ),
            Err(error) => ("failure", format!("Can't be paid now: {error}")),
        };
        let shown = fixed.then_some(amount_sat);
        let _ = flow.render(portal_page(shown, description.as_deref(), Some(status)));
    });
}

impl PortalListener for Portal {
    fn on_open(&self, flow: Arc<PortalSession>, hello: PortalHello) {
        let description = hello.params.get("description").cloned();
        lock(&self.descriptions).insert(flow.session(), description.clone());
        match hello
            .params
            .get("amount")
            .and_then(|a| a.parse::<u64>().ok())
            .filter(|a| *a > 0)
        {
            Some(sats) => {
                let _ = flow.render(portal_page(Some(sats), description.as_deref(), None));
                ask(flow, sats, description, true);
            }
            None => {
                let _ = flow.render(portal_page(None, description.as_deref(), None));
            }
        }
    }

    fn on_action(&self, flow: Arc<PortalSession>, action: PortalAction) {
        if action.name != "continue" {
            return;
        }
        let description = lock(&self.descriptions)
            .get(&flow.session())
            .cloned()
            .flatten();
        match typed_amount(&action.signals) {
            Some(sats) => ask(flow, sats, description, false),
            None => {
                let _ = flow.render(portal_page(
                    None,
                    description.as_deref(),
                    Some(("failure", "Type an amount in sat.".into())),
                ));
            }
        }
    }

    fn on_invoice(&self, _flow: Arc<PortalSession>, _invoice: InvoiceSummary) {}

    fn on_closed(&self, flow: Arc<PortalSession>) {
        lock(&self.descriptions).remove(&flow.session());
    }
}

/// The calls answered here.
const CALLS: &[&str] = &[
    "cassis_read",
    "cassis_quote",
    "cassis_pay",
    "cassis_link",
    "cop_open",
    "cop_press",
    "cop_trigger",
    "cop_signal",
    "cop_accept_offer",
    "cop_dismiss",
    "cop_close",
];

/// Whether `method` is one of these calls.
pub fn is_call(method: &str) -> bool {
    CALLS.contains(&method)
}

fn args_of<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, Failure> {
    serde_json::from_value(args).map_err(|e| Failure::invalid(format!("bad arguments: {e}")))
}

/// The best route to pay `invoice` from a hub holding enough, and where
/// it starts.
async fn quote(session: &Session, invoice: &str) -> Result<RouteChoice, Failure> {
    let summary = decode_invoice(invoice.to_owned()).map_err(failure)?;
    let balances = session.wallet.balance().map_err(|e| Failure::failed(e))?;
    let networks: Vec<(String, NetworkId)> = session
        .networks
        .borrow()
        .iter()
        .map(|(url, id)| (url.clone(), id.clone()))
        .collect();
    let mut best: Option<RouteChoice> = None;
    let mut reason = None;
    for (url, id) in networks {
        let held: u64 = balances
            .iter()
            .filter(|b| b.hub == url)
            .map(|b| b.available.msat())
            .sum();
        if held < summary.amount_msat {
            continue;
        }
        match session
            .plugin
            .find_route(invoice.to_owned(), id.0.clone())
            .await
        {
            Ok(choice) if choice.cost_msat <= held => {
                if best.as_ref().is_none_or(|b| choice.cost_msat < b.cost_msat) {
                    best = Some(choice);
                }
            }
            Ok(_) => reason = Some("the route costs more than the hub holds".to_owned()),
            Err(error) => reason = Some(error.to_string()),
        }
    }
    best.ok_or_else(|| match reason {
        Some(reason) => {
            Failure::unavailable(format!("No way to pay this from your hubs: {reason}"))
        }
        None => Failure::invalid("No hub you trust holds enough to pay this"),
    })
}

/// Answer the call `method`.
pub async fn call(method: &str, args: Value, start: Option<Start>) -> Result<Value, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Text {
        text: String,
    }
    if method == "cassis_read" {
        let Text { text } = args_of(args)?;
        let text = text.trim();
        if is_order_uri(text.to_owned()) {
            return Ok(json!({"kind": "order", "uri": text}));
        }
        return match decode_invoice(text.to_owned()) {
            Ok(summary) => Ok(json!({"kind": "invoice", "invoice": invoice(&summary)})),
            Err(_) => Ok(json!({"kind": "none"})),
        };
    }
    let start = start.ok_or_else(|| Failure::invalid("no wallet is open"))?;
    let session = session(start).await?;
    match method {
        "cassis_quote" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                invoice: String,
            }
            let Args { invoice } = args_of(args)?;
            Ok(route(&quote(&session, &invoice).await?))
        }
        "cassis_pay" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                invoice: String,
                network: String,
            }
            let Args { invoice, network } = args_of(args)?;
            let paid = session
                .plugin
                .pay(invoice, network, None)
                .await
                .map_err(failure)?;
            if let Some(order) = lock(&session.shared).order.as_mut() {
                if order
                    .request
                    .as_ref()
                    .and_then(|r| r["payment_hash"].as_str())
                    == Some(&paid.payment_hash)
                {
                    order.request = None;
                }
            }
            notify();
            Ok(report(&paid))
        }
        "cassis_link" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                amount_sat: Option<u64>,
                description: Option<String>,
            }
            let Args {
                amount_sat,
                description,
            } = args_of(args)?;
            let mut params = HashMap::new();
            if let Some(sats) = amount_sat.filter(|a| *a > 0) {
                params.insert("amount".to_owned(), sats.to_string());
            }
            if let Some(description) = description.filter(|d| !d.trim().is_empty()) {
                params.insert("description".to_owned(), description);
            }
            let uri = session.plugin.portal_uri(params).await.map_err(failure)?;
            Ok(json!({"uri": uri}))
        }
        "cop_open" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                uri: String,
                resume: Option<String>,
            }
            let Args { uri, resume } = args_of(args)?;
            if let Some(old) = session.order.borrow_mut().take() {
                old.close();
            }
            let view = Arc::new(OrderView {
                shared: session.shared.clone(),
            });
            lock(&session.shared).order = None;
            let flow = session
                .plugin
                .open_order(uri, resume, view)
                .await
                .map_err(failure)?;
            let page = serde_json::from_str(&flow.page()).unwrap_or(Value::Null);
            let order = Order {
                uri: flow.uri(),
                session: flow.session(),
                reusable: flow.mode() == OrderMode::Reusable,
                page,
                request: None,
                offer: None,
                closed: None,
            };
            lock(&session.shared).order = Some(order);
            *session.order.borrow_mut() = Some(flow);
            notify();
            Ok(Value::Null)
        }
        "cop_press" | "cop_trigger" | "cop_signal" | "cop_accept_offer" | "cop_close"
        | "cop_dismiss" => order_call(&session, method, args).await,
        _ => Err(Failure::invalid("not in the web wallet")),
    }
}

async fn order_call(session: &Session, method: &str, args: Value) -> Result<Value, Failure> {
    let flow = session.order.borrow().clone();
    let flow = || {
        flow.clone()
            .ok_or_else(|| Failure::invalid("no order is open"))
    };
    match method {
        "cop_press" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                id: String,
            }
            let Args { id } = args_of(args)?;
            flow()?.press(id);
        }
        "cop_trigger" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                id: String,
                event: String,
            }
            let Args { id, event } = args_of(args)?;
            flow()?.trigger(id, event);
        }
        "cop_signal" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                path: String,
                value: Value,
            }
            let Args { path, value } = args_of(args)?;
            flow()?
                .set_signal(path, value.to_string())
                .map_err(failure)?;
        }
        "cop_accept_offer" => {
            let summary = flow()?.accept_offer(Vec::new()).await.map_err(failure)?;
            if let Some(order) = lock(&session.shared).order.as_mut() {
                order.offer = None;
            }
            notify();
            return Ok(invoice(&summary));
        }
        // The payment asked for, or the offer, is turned down.
        "cop_dismiss" => {
            if let Some(order) = lock(&session.shared).order.as_mut() {
                order.request = None;
                order.offer = None;
            }
            notify();
        }
        _ => {
            if let Some(flow) = session.order.borrow_mut().take() {
                flow.close();
            }
            lock(&session.shared).order = None;
            notify();
        }
    }
    Ok(Value::Null)
}
