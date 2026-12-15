//! Environment helpers. An empty variable counts as unset, so a copied `.env.example`
//! with blank optional keys behaves the same as leaving them out.

use std::{fmt::Display, str::FromStr};

use anyhow::{Context, Result, anyhow};

pub const DEFAULT_RPC_URL: &str = "https://rpc.testnet.chain.robinhood.com";
pub const DEFAULT_CHAIN_ID: u64 = 46630;

/// Loads `./.env` if present. Existing process variables win, as with Node's `dotenv`.
pub fn load_dotenv() {
    let _ = dotenvy::from_path(".env");
}

pub fn var(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

pub fn required(key: &str) -> Result<String> {
    var(key).ok_or_else(|| anyhow!("missing env {key}"))
}

pub fn parse_or<T>(key: &str, default: T) -> Result<T>
where
    T: FromStr,
    T::Err: Display,
{
    match var(key) {
        None => Ok(default),
        Some(raw) => raw.trim().parse().map_err(|e| anyhow!("{e}")).with_context(|| format!("invalid env {key}={raw}")),
    }
}
