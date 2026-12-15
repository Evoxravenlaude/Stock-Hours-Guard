//! RPC wiring. Mirrors the viem defaults the TypeScript keeper relied on:
//! 10 s request timeout, a few retries on 429/503, fresh `pending` nonce per transaction,
//! chain id fixed from config, and fire-and-forget sends (hash returned, no receipt wait).

use std::{str::FromStr, time::Duration};

use alloy::{
    providers::{DynProvider, Provider, ProviderBuilder},
    rpc::client::ClientBuilder,
    signers::local::PrivateKeySigner,
    transports::layers::RetryBackoffLayer,
};
use anyhow::{Context, Result};
use reqwest::Url;

/// viem's `http()` transport times out RPC requests after 10 s.
pub const RPC_TIMEOUT: Duration = Duration::from_secs(10);

/// One pooled HTTP client for RPC and REST calls. REST calls override the timeout per request.
pub fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder().timeout(RPC_TIMEOUT).build().context("building HTTP client")
}

fn rpc(http: &reqwest::Client, url: &str) -> Result<alloy::rpc::client::RpcClient> {
    let url = Url::parse(url).with_context(|| format!("invalid RPC_URL {url}"))?;
    // 3 retries from 150 ms, like viem's transport defaults; only rate-limit and 503-style errors retry.
    Ok(ClientBuilder::default().layer(RetryBackoffLayer::new(3, 150, 10_000)).http_with_client(http.clone(), url))
}

/// Read-only provider (no fillers).
pub fn reader(http: &reqwest::Client, url: &str) -> Result<DynProvider> {
    Ok(ProviderBuilder::new().disable_recommended_fillers().connect_client(rpc(http, url)?).erased())
}

/// Signing provider. Uses the simple nonce manager on purpose: alloy's default cached manager
/// advances its local nonce even when a send fails (e.g. gas estimation on an empty wallet)
/// and never resynchronises, which would wedge every later transaction.
pub fn writer(http: &reqwest::Client, url: &str, chain_id: u64, signer: PrivateKeySigner) -> Result<DynProvider> {
    Ok(ProviderBuilder::new()
        .disable_recommended_fillers()
        .with_gas_estimation()
        .with_simple_nonce_management()
        .with_chain_id(chain_id)
        .wallet(signer)
        .connect_client(rpc(http, url)?)
        .erased())
}

pub fn signer(key: &str) -> Result<PrivateKeySigner> {
    PrivateKeySigner::from_str(key.trim()).context("invalid private key")
}
