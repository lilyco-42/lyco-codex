//! 最小可运行网关。生产部署应把 token 与 key 交给密钥管理，而不是 shell 环境。
//!
//! ```bash
//! LYCO_GATEWAY_TOKEN=dev-token \
//! LYCO_RELAY_API_KEY=sk-... \
//! LYCO_SESSIONS_ROOT=/var/lib/lyco/sessions \
//! cargo run -p lyco-web-http --example gateway
//! ```

use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lyco_config::LycoConfig;
use lyco_web_http::WebHttpConfig;
use lyco_web_http::WebHttpState;
use lyco_web_http::serve;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr: SocketAddr = env::var("LYCO_WEB_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()?;
    let state = Arc::new(WebHttpState::new(WebHttpConfig {
        sessions_root: PathBuf::from(
            env::var("LYCO_SESSIONS_ROOT").unwrap_or_else(|_| "./lyco-sessions".to_string()),
        ),
        token: env::var("LYCO_GATEWAY_TOKEN")?,
        api_key: env::var("LYCO_RELAY_API_KEY")?,
        lyco: LycoConfig::load_default()?,
        ttl: Duration::from_secs(3600),
        max_sessions: 64,
        allowed_origin: env::var("LYCO_ALLOWED_ORIGIN").ok(),
    })?);

    println!("Lyco web gateway listening on http://{addr}");
    serve(state, addr).await?;
    Ok(())
}
