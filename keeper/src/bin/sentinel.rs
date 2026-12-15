//! Standalone sentinel: posts heartbeat() on a fixed cadence and nothing else.
//! Give this to other builders on Robinhood Chain. Each sentinel needs its own key,
//! registered by the Guard owner with setSentinel(addr, true).
//!
//!   SENTINEL_PRIVATE_KEY=0x... GUARD_ADDRESS=0x... cargo run --release --bin sentinel

use std::{process::ExitCode, time::Duration};

use alloy::{primitives::Address, providers::DynProvider};
use anyhow::{Result, anyhow, bail};
use keeper::{abi::IStockGuard, chain, env, util::iso_now};
use tokio::time::MissedTickBehavior;

async fn beat(guard: Address, me: Address, read: &DynProvider, write: &DynProvider) -> Result<()> {
    let reader = IStockGuard::new(guard, read.clone());
    if !reader.isSentinel(me).call().await? {
        eprintln!("{me} is not a registered sentinel");
        return Ok(());
    }
    let pending = IStockGuard::new(guard, write.clone()).heartbeat().send().await?;
    let state = reader.sentinelState().call().await?;
    let q = reader.quorum().call().await?;
    println!(
        "[{}] beat {} | silent={} recovering={} quorum={q}",
        iso_now(),
        pending.tx_hash(),
        state.silent,
        state.recovering
    );
    Ok(())
}

async fn run() -> Result<()> {
    env::load_dotenv();
    let rpc_url = env::var("RPC_URL").unwrap_or_else(|| env::DEFAULT_RPC_URL.to_string());
    let chain_id = env::parse_or("CHAIN_ID", env::DEFAULT_CHAIN_ID)?;
    let every = Duration::from_millis(env::parse_or("HEARTBEAT_MS", 4 * 60 * 1000)?);
    let guard = env::var("GUARD_ADDRESS");
    let key = env::var("SENTINEL_PRIVATE_KEY").or_else(|| env::var("KEEPER_PRIVATE_KEY"));
    let (Some(guard), Some(key)) = (guard, key) else {
        bail!("GUARD_ADDRESS and SENTINEL_PRIVATE_KEY required");
    };
    if every.is_zero() {
        bail!("HEARTBEAT_MS must be greater than 0");
    }
    let guard: Address = guard.trim().parse().map_err(|e| anyhow!("invalid GUARD_ADDRESS: {e}"))?;

    let signer = chain::signer(&key)?;
    let me = signer.address();
    let http = chain::http_client()?;
    let read = chain::reader(&http, &rpc_url)?;
    let write = chain::writer(&http, &rpc_url, chain_id, signer)?;

    let mut interval = tokio::time::interval(every);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = interval.tick() => {
                if let Err(e) = beat(guard, me, &read, &write).await {
                    eprintln!("beat failed: {e}");
                }
            }
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

fn main() -> ExitCode {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
