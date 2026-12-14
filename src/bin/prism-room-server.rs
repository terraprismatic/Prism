use std::env;

use prism_netplay::room_server::{ServerConfig, TurnConfig, router};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listen = env::var("PRISM_BIND").unwrap_or_else(|_| "127.0.0.1:7341".to_owned());
    let stun_url = env::var("PRISM_STUN_URL").ok();
    if stun_url
        .as_deref()
        .is_some_and(|url| !url.starts_with("stun:"))
    {
        return Err("PRISM_STUN_URL must be a stun: URL".into());
    }
    let turn = match (
        env::var("PRISM_TURN_URLS").ok(),
        env::var("PRISM_TURN_SECRET").ok(),
    ) {
        (None, None) => None,
        (Some(urls), Some(secret)) if !secret.is_empty() => {
            let urls: Vec<_> = urls.split(',').map(str::trim).map(str::to_owned).collect();
            if urls
                .iter()
                .any(|url| !url.starts_with("turn:") && !url.starts_with("turns:"))
            {
                return Err("PRISM_TURN_URLS must contain turn: or turns: URLs".into());
            }
            Some(TurnConfig { urls, secret })
        }
        _ => return Err("Set both PRISM_TURN_URLS and PRISM_TURN_SECRET".into()),
    };
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    eprintln!("Prism room server listening on {}", listener.local_addr()?);
    axum::serve(listener, router(ServerConfig { stun_url, turn })).await?;
    Ok(())
}
