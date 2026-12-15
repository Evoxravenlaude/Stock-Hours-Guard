//! Registers assets from a JSON file into StockGuard. Owner key required.
//!
//!   cargo run --release --bin register -- ../registry/assets.46630.json

use std::process::ExitCode;

use alloy::primitives::Address;
use anyhow::{Context, Result, bail};
use keeper::{abi::IStockGuard, chain, env};
use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    symbol: String,
    token: Address,
    feed: Address,
}

async fn run() -> Result<()> {
    env::load_dotenv();
    let Some(file) = std::env::args().nth(1) else {
        bail!("usage: register <assets.json>");
    };
    let rows: Vec<Row> =
        serde_json::from_str(&std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?)
            .with_context(|| format!("parsing {file}"))?;
    let rpc_url = env::var("RPC_URL").unwrap_or_else(|| env::DEFAULT_RPC_URL.to_string());
    let chain_id = env::parse_or("CHAIN_ID", env::DEFAULT_CHAIN_ID)?;
    let signer = chain::signer(&env::required("KEEPER_PRIVATE_KEY")?)?;
    let guard: Address = env::required("GUARD_ADDRESS")?.trim().parse().context("invalid GUARD_ADDRESS")?;

    let http = chain::http_client()?;
    let read = IStockGuard::new(guard, chain::reader(&http, &rpc_url)?);
    let write = IStockGuard::new(guard, chain::writer(&http, &rpc_url, chain_id, signer)?);
    for r in rows {
        if read.registered(r.token).call().await? {
            println!("skip {}", r.symbol);
            continue;
        }
        let pending = write.registerAsset(r.token, r.symbol.clone(), r.feed).send().await?;
        println!("registered {} {}", r.symbol, pending.tx_hash());
    }
    Ok(())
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
