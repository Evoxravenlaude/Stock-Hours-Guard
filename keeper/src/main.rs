//! Keeper: Robinhood REST + NYSE calendar -> `updateStatusBatch()`, heartbeat timer,
//! testnet mock-feed refresher, and an HTTP API that mirrors the on-chain answer.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use alloy::{
    primitives::{Address, I256, U256},
    providers::DynProvider,
};
use anyhow::{Context, Result, anyhow, bail};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use keeper::{
    abi::{IMockFeed, IStockGuard},
    chain, env,
    session::session_now,
    util::{self, decode_reasons, iso_now, js_truthy, present},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::time::MissedTickBehavior;

const RH: &str = "https://api.robinhood.com/rhj";
const TESTNET_CHAIN_ID: u64 = 46630;
/// Bound on Robinhood and Telegram calls so a hung request cannot stall a loop.
const REST_TIMEOUT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- config

struct Config {
    /// GUARD_ADDRESS exactly as configured; `/` echoes it back verbatim.
    guard_raw: String,
    guard: Address,
    chain_id: u64,
    poll: Duration,
    port: u16,
    /// 4 min cadence vs 15 min outageThreshold = 2 missed beats of slack.
    heartbeat_every: Duration,
    /// 15 min, well inside maxFeedAge=3600.
    feed_refresh_every: Duration,
    telegram: Option<(String, String)>,
}

impl Config {
    fn from_env() -> Result<(Self, String, Option<String>)> {
        let rpc_url = env::var("RPC_URL").unwrap_or_else(|| env::DEFAULT_RPC_URL.to_string());
        let chain_id = env::parse_or("CHAIN_ID", env::DEFAULT_CHAIN_ID)?;
        let guard_raw = env::required("GUARD_ADDRESS")?;
        let guard = guard_raw.trim().parse().with_context(|| format!("invalid GUARD_ADDRESS {guard_raw}"))?;
        let cfg = Self {
            guard_raw,
            guard,
            chain_id,
            poll: Duration::from_millis(env::parse_or("POLL_MS", 30_000)?),
            port: env::parse_or("PORT", 8787)?,
            heartbeat_every: Duration::from_millis(env::parse_or("HEARTBEAT_MS", 4 * 60 * 1000)?),
            feed_refresh_every: Duration::from_millis(env::parse_or("FEED_REFRESH_MS", 15 * 60 * 1000)?),
            telegram: env::var("TELEGRAM_BOT_TOKEN").zip(env::var("TELEGRAM_CHAT_ID")),
        };
        for (name, d) in
            [("POLL_MS", cfg.poll), ("HEARTBEAT_MS", cfg.heartbeat_every), ("FEED_REFRESH_MS", cfg.feed_refresh_every)]
        {
            if d.is_zero() {
                bail!("{name} must be greater than 0");
            }
        }
        Ok((cfg, rpc_url, env::var("KEEPER_PRIVATE_KEY")))
    }
}

// ---------------------------------------------------------------- Robinhood REST

#[derive(Deserialize)]
struct AssetsResponse {
    #[serde(default)]
    assets: Vec<RhAsset>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RhAsset {
    token_symbol: Option<String>,
    status: Option<String>,
    deployments: Option<Vec<RhDeployment>>,
    #[serde(deserialize_with = "present")]
    pending_multiplier: Option<Value>,
    #[serde(deserialize_with = "present")]
    pending_multiplier_effective_time: Option<Value>,
    trading_capabilities: Option<RhCapabilities>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RhDeployment {
    contract_address: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RhCapabilities {
    fractional_tradability: Option<String>,
    all_day_tradability: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QuotesResponse {
    quotes: Option<Vec<RhQuote>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RhQuote {
    #[serde(deserialize_with = "present")]
    bid: Option<Value>,
    #[serde(deserialize_with = "present")]
    ask: Option<Value>,
    is_trading_halt: Option<bool>,
}

async fn get_json<T: DeserializeOwned>(http: &reqwest::Client, url: &str) -> Result<T> {
    let r = http.get(url).header("accept", "application/json").timeout(REST_TIMEOUT).send().await?;
    if !r.status().is_success() {
        bail!("{url} -> {}", r.status().as_u16());
    }
    Ok(r.json().await?)
}

/// Tradability enum order in contract: Unknown=0, Tradable=1, Untradable=2, ClosingOnly=3, OpeningOnly=4
fn tradability_code(a: &RhAsset) -> u8 {
    let caps = a.trading_capabilities.as_ref();
    let t = caps
        .and_then(|c| c.all_day_tradability.as_deref())
        .or_else(|| caps.and_then(|c| c.fractional_tradability.as_deref()));
    match t {
        Some("tradable") => 1,
        Some("untradable") => 2,
        Some("position_closing_only") => 3,
        Some("position_opening_only") => 4,
        _ => 0,
    }
}

// ---------------------------------------------------------------- state

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    #[serde(skip)]
    addr: Address,
    token: String,
    symbol: String,
    session: u8,
    session_name: &'static str,
    halted: bool,
    active: bool,
    tradability: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    bid: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ask: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_multiplier: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_effective: Option<Value>,
    at: String,
}

struct App {
    cfg: Config,
    read: DynProvider,
    /// `None` in dry-run (no KEEPER_PRIVATE_KEY).
    write: Option<DynProvider>,
    http: reqwest::Client,
    /// Latest snapshot per lowercase token address, in first-seen order.
    latest: Mutex<Vec<(String, Snapshot)>>,
    /// Any successful status write or heartbeat counts as a beat.
    last_onchain_write: Mutex<Option<Instant>>,
}

impl App {
    fn mark_written(&self) {
        *self.last_onchain_write.lock().unwrap() = Some(Instant::now());
    }
}

// ---------------------------------------------------------------- heartbeat
// Runs on its own timer so a Robinhood API outage (503s) never looks like a chain outage.

async fn heartbeat(app: &App, wallet: &DynProvider) {
    let recent = app.last_onchain_write.lock().unwrap().is_some_and(|t| t.elapsed() < app.cfg.heartbeat_every);
    if recent {
        return; // a status write already counted as a beat
    }
    let guard = IStockGuard::new(app.cfg.guard, wallet.clone());
    match guard.heartbeat().send().await {
        Ok(pending) => {
            app.mark_written();
            println!("heartbeat tx {}", pending.tx_hash());
        }
        Err(e) => eprintln!("heartbeat failed: {e}"),
    }
}

// ---------------------------------------------------------------- testnet feed refresher
// Testnet-only: mock Chainlink feeds never self-update like the real thing does 24/5 on mainnet,
// so re-stamp the same answer periodically to keep FEED_STALE from firing between real price
// changes. Mainnet relies entirely on Chainlink's own heartbeat; the refresher never runs there.

async fn refresh_testnet_feeds(app: &App, wallet: &DynProvider) {
    if let Err(e) = try_refresh_feeds(app, wallet).await {
        eprintln!("feed refresh failed: {e}");
    }
}

async fn try_refresh_feeds(app: &App, wallet: &DynProvider) -> Result<()> {
    let guard = IStockGuard::new(app.cfg.guard, app.read.clone());
    for t in guard.tokens().call().await? {
        let feed = guard.feedOf(t).call().await?;
        if feed == Address::ZERO {
            continue;
        }
        let answer: I256 = IMockFeed::new(feed, app.read.clone()).latestRoundData().call().await?._1;
        let now = U256::from(chrono::Utc::now().timestamp());
        let pending = IMockFeed::new(feed, wallet.clone()).set(answer, now).send().await?;
        println!("refreshed mock feed {feed} {}", pending.tx_hash());
    }
    Ok(())
}

// ---------------------------------------------------------------- tick

async fn tick(app: &App) -> Result<()> {
    let guard = IStockGuard::new(app.cfg.guard, app.read.clone());
    let tokens = guard.tokens().call().await?;
    if tokens.is_empty() {
        println!("no registered tokens yet");
        return Ok(());
    }

    let AssetsResponse { assets } = get_json(&app.http, &format!("{RH}/assets")).await?;
    let mut by_addr: HashMap<String, usize> = HashMap::new();
    for (i, a) in assets.iter().enumerate() {
        for d in a.deployments.iter().flatten() {
            if let Some(addr) = &d.contract_address {
                by_addr.insert(addr.to_lowercase(), i);
            }
        }
    }

    let session = session_now();
    let mut rows = Vec::with_capacity(tokens.len());
    for t in tokens {
        let a = by_addr.get(&t.to_string().to_lowercase()).map(|&i| &assets[i]);
        // On testnet the REST roster only lists mainnet deployments; fall back to on-chain symbol.
        let symbol = match a.and_then(|a| a.token_symbol.clone()) {
            Some(s) => s,
            None => guard.status(t).call().await?.symbol,
        };
        let mainnet = a.or_else(|| assets.iter().find(|x| x.token_symbol.as_deref() == Some(symbol.as_str())));

        let (mut halted, mut bid, mut ask) = (false, None, None);
        match get_json::<QuotesResponse>(&app.http, &format!("{RH}/prices/{symbol}")).await {
            Ok(q) => {
                if let Some(quote) = q.quotes.and_then(|qs| qs.into_iter().next()) {
                    halted = quote.is_trading_halt.unwrap_or(false);
                    bid = quote.bid;
                    ask = quote.ask;
                }
            }
            Err(e) => eprintln!("price {symbol}: {e}"),
        }

        rows.push(Snapshot {
            addr: t,
            token: t.to_string(),
            symbol,
            session: session.code(),
            session_name: session.name(),
            halted,
            active: mainnet.is_none_or(|m| m.status.as_deref() == Some("ASSET_STATUS_ACTIVE")),
            tradability: mainnet.map_or(0, tradability_code),
            bid,
            ask,
            pending_multiplier: mainnet.and_then(|m| m.pending_multiplier.clone()).filter(js_truthy),
            pending_effective: mainnet.and_then(|m| m.pending_multiplier_effective_time.clone()),
            at: iso_now(),
        });
    }

    // only write when something a contract cares about changed
    let changed: Vec<Snapshot> = {
        let mut latest = app.latest.lock().unwrap();
        let changed = rows
            .iter()
            .filter(|r| {
                let key = r.token.to_lowercase();
                latest.iter().find(|(k, _)| *k == key).is_none_or(|(_, p)| {
                    p.session != r.session
                        || p.halted != r.halted
                        || p.active != r.active
                        || p.tradability != r.tradability
                })
            })
            .cloned()
            .collect();
        for r in rows {
            let key = r.token.to_lowercase();
            match latest.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = r,
                None => latest.push((key, r)),
            }
        }
        changed
    };

    if changed.is_empty() {
        println!("[{}] {} — no change", iso_now(), session.name());
        return Ok(());
    }
    let summary: Vec<String> = changed
        .iter()
        .map(|c| format!("{}:{}{}", c.symbol, c.session_name, if c.halted { ":HALT" } else { "" }))
        .collect();
    println!("[{}] {} change(s): {}", iso_now(), changed.len(), summary.join(" "));
    notify(app, &changed).await;

    let Some(wallet) = &app.write else {
        println!("DRY_RUN: not writing on-chain");
        return Ok(());
    };
    let pending = IStockGuard::new(app.cfg.guard, wallet.clone())
        .updateStatusBatch(
            changed.iter().map(|c| c.addr).collect(),
            changed.iter().map(|c| c.session).collect(),
            changed.iter().map(|c| c.halted).collect(),
            changed.iter().map(|c| c.active).collect(),
            changed.iter().map(|c| c.tradability).collect(),
        )
        .send()
        .await?;
    app.mark_written();
    println!("tx {}", pending.tx_hash());
    Ok(())
}

async fn notify(app: &App, changed: &[Snapshot]) {
    let Some((tok, chat)) = &app.cfg.telegram else { return };
    let text = changed
        .iter()
        .map(|c| {
            format!(
                "{} {}: {}{}{}",
                if c.halted { "🛑" } else { "•" },
                c.symbol,
                c.session_name,
                if c.halted { " (HALTED)" } else { "" },
                if c.active { "" } else { " (INACTIVE)" },
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let _ = app
        .http
        .post(format!("https://api.telegram.org/bot{tok}/sendMessage"))
        .timeout(REST_TIMEOUT)
        .json(&serde_json::json!({ "chat_id": chat, "text": text }))
        .send()
        .await;
}

// ---------------------------------------------------------------- HTTP API (mirrors the on-chain answer)

type Shared = Arc<App>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Root<'a> {
    ok: bool,
    guard: &'a str,
    chain_id: u64,
    session: &'static str,
}

async fn root(State(app): State<Shared>) -> Response {
    Json(Root { ok: true, guard: &app.cfg.guard_raw, chain_id: app.cfg.chain_id, session: session_now().name() })
        .into_response()
}

async fn status_all(State(app): State<Shared>) -> Response {
    let all: Vec<Snapshot> = app.latest.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    Json(all).into_response()
}

async fn status_one(State(app): State<Shared>, Path(token): Path<String>) -> Response {
    let key = token.to_lowercase();
    match app.latest.lock().unwrap().iter().find(|(k, _)| *k == key) {
        Some((_, s)) => Json(s.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "unknown token" }))).into_response(),
    }
}

#[derive(Deserialize)]
struct CheckQuery {
    price: Option<String>,
    #[serde(rename = "maxBps")]
    max_bps: Option<String>,
}

#[derive(Serialize)]
struct CheckResponse {
    token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    verdict: Option<&'static str>,
    reasons: Vec<&'static str>,
    bits: String,
}

async fn check(State(app): State<Shared>, Path(token): Path<String>, Query(q): Query<CheckQuery>) -> Response {
    match try_check(&app, token, q).await {
        Ok(body) => Json(body).into_response(),
        Err(e) => internal_error(e),
    }
}

async fn try_check(app: &App, token: String, q: CheckQuery) -> Result<CheckResponse> {
    let addr = util::parse_strict_address(&token).ok_or_else(|| anyhow!("Address \"{token}\" is invalid."))?;
    let quoted = parse_query_uint("price", q.price.as_deref())?;
    let bps = parse_query_uint("maxBps", q.max_bps.as_deref())?;
    let res = IStockGuard::new(app.cfg.guard, app.read.clone()).check(addr, quoted, bps).call().await?;
    Ok(CheckResponse {
        token,
        verdict: util::VERDICTS.get(usize::from(res.verdict)).copied(),
        reasons: decode_reasons(res.reasons),
        bits: res.reasons.to_string(),
    })
}

fn parse_query_uint(name: &str, raw: Option<&str>) -> Result<U256> {
    let raw = raw.unwrap_or("0");
    util::parse_js_uint(raw).ok_or_else(|| anyhow!("cannot use {name}={raw:?} as uint256"))
}

/// Plain-text body with the exact header Hono's `c.text()` sends.
fn text(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")], body).into_response()
}

/// Hono's default error handler: log the error, answer 500 with a plain-text body.
fn internal_error(e: anyhow::Error) -> Response {
    eprintln!("{e:#}");
    text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

/// Hono answers unknown routes and unsupported methods alike with a plain 404.
async fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, "404 Not Found")
}

fn router(app: Shared) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/status", get(status_all))
        .route("/status/{token}", get(status_one))
        .route("/check/{token}", get(check))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .with_state(app)
}

/// Dual-stack listener on `[::]:port`, falling back to `0.0.0.0:port` where IPv6 is
/// unavailable. Same as Node's default `listen(port)`, and reachable over Railway's
/// IPv6 private network as well as the public proxy.
fn bind(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    use socket2::{Domain, Socket, Type};
    let open = |v6: bool| -> std::io::Result<Socket> {
        let (domain, addr) = if v6 {
            (Domain::IPV6, SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)))
        } else {
            (Domain::IPV4, SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
        };
        let s = Socket::new(domain, Type::STREAM, None)?;
        if v6 {
            s.set_only_v6(false)?;
        }
        #[cfg(unix)]
        s.set_reuse_address(true)?;
        s.bind(&addr.into())?;
        s.listen(511)?;
        Ok(s)
    };
    let s = open(true).or_else(|_| open(false))?;
    s.set_nonblocking(true)?;
    tokio::net::TcpListener::from_std(s.into())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { () = ctrl_c => {}, () = term => {} }
}

/// Runs `job` now and then every `every`, one run at a time.
fn every<F, Fut>(every: Duration, mut job: F)
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(every);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            job().await;
        }
    });
}

// ---------------------------------------------------------------- main

async fn run() -> Result<()> {
    env::load_dotenv();
    let (cfg, rpc_url, key) = Config::from_env()?;
    let http = chain::http_client()?;
    let read = chain::reader(&http, &rpc_url)?;
    let write = match key {
        Some(k) => Some(chain::writer(&http, &rpc_url, cfg.chain_id, chain::signer(&k)?)?),
        None => None,
    };
    let dry_run = write.is_none();
    let port = cfg.port;

    let app =
        Arc::new(App { cfg, read, write, http, latest: Mutex::new(Vec::new()), last_onchain_write: Mutex::new(None) });

    let listener = bind(port).with_context(|| format!("listening on :{port}"))?;
    println!("keeper api on :{port} ({})", if dry_run { "dry-run" } else { "live" });

    let a = app.clone();
    every(app.cfg.poll, move || {
        let a = a.clone();
        async move {
            if let Err(e) = tick(&a).await {
                eprintln!("tick failed: {e}");
            }
        }
    });
    if let Some(wallet) = app.write.clone() {
        let (a, w) = (app.clone(), wallet.clone());
        every(app.cfg.heartbeat_every, move || {
            let (a, w) = (a.clone(), w.clone());
            async move { heartbeat(&a, &w).await }
        });
        if app.cfg.chain_id == TESTNET_CHAIN_ID {
            let a = app.clone();
            every(app.cfg.feed_refresh_every, move || {
                let (a, w) = (a.clone(), wallet.clone());
                async move { refresh_testnet_feeds(&a, &w).await }
            });
        }
    }

    axum::serve(listener, router(app)).with_graceful_shutdown(shutdown_signal()).await?;
    Ok(())
}

fn main() -> ExitCode {
    // One thread is plenty for a 30 s poll loop and a tiny API, and keeps the footprint small.
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Error: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper::session::Session;

    fn asset(json: &str) -> RhAsset {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn tradability_prefers_all_day_then_fractional() {
        let a = asset(
            r#"{"tradingCapabilities":{"allDayTradability":null,"fractionalTradability":"position_closing_only"}}"#,
        );
        assert_eq!(tradability_code(&a), 3);
        let a =
            asset(r#"{"tradingCapabilities":{"allDayTradability":"tradable","fractionalTradability":"untradable"}}"#);
        assert_eq!(tradability_code(&a), 1);
        assert_eq!(tradability_code(&asset(r#"{"tradingCapabilities":null}"#)), 0);
        assert_eq!(tradability_code(&asset("{}")), 0);
    }

    #[test]
    fn lenient_asset_parse_keeps_null_vs_absent() {
        let a = asset(
            r#"{"tokenSymbol":"NVDA","pendingMultiplier":"","pendingMultiplierEffectiveTime":null,"deployments":null}"#,
        );
        assert_eq!(a.token_symbol.as_deref(), Some("NVDA"));
        assert_eq!(a.pending_multiplier, Some(Value::from("")));
        assert_eq!(a.pending_multiplier_effective_time, Some(Value::Null));
        assert!(asset("{}").pending_multiplier_effective_time.is_none());
    }

    #[test]
    fn snapshot_json_matches_typescript_shape() {
        let s = Snapshot {
            addr: Address::ZERO,
            token: "0xcc2e5173B4b7A025536991be893AE5945A3ba144".into(),
            symbol: "NVDA".into(),
            session: Session::Regular.code(),
            session_name: Session::Regular.name(),
            halted: false,
            active: true,
            tradability: 1,
            bid: Some(Value::from("180.1")),
            ask: None,
            pending_multiplier: None,
            pending_effective: Some(Value::Null),
            at: "2026-12-15T15:00:00.000Z".into(),
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"token":"0xcc2e5173B4b7A025536991be893AE5945A3ba144","symbol":"NVDA","session":2,"sessionName":"Regular","halted":false,"active":true,"tradability":1,"bid":"180.1","pendingEffective":null,"at":"2026-12-15T15:00:00.000Z"}"#
        );
    }
}
