//! Where the user can talk to Pi itself: in pi-mobile, if it was added. The page links to its
//! list of sessions. Of its files only the two settings of its README are read, and never a
//! secret.
use super::{Server, address, api::reading, http::Refusal, login::Door};
use crate::doctor;
use hyper::StatusCode;
use oms_core::config::Tailscale;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};

const CONFIG: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Mobile {
    port: u16,
    public_url: Option<String>,
}

impl Default for Mobile {
    fn default() -> Self {
        Self {
            port: 7878,
            public_url: None,
        }
    }
}

/// Its settings, or None where Pi does not load it.
fn mobile() -> Result<Option<Mobile>, String> {
    let agent = doctor::agent_dir();
    let listed = doctor::settings(&agent).ok_or("cannot read the settings of Pi")?;
    let ours = |(source, on): &(String, bool)| *on && doctor::npm_name(source) == Some("pi-mobile");
    if !listed.iter().any(ours) {
        return Ok(None);
    }
    let path = agent.join("pi-mobile/config.json");
    let Some(text) = doctor::read(&path, CONFIG)? else {
        return Ok(Some(Mobile::default()));
    };
    let read = serde_json::from_str(&text);
    read.map(Some)
        .map_err(|_| format!("cannot read {}: its form is unknown", path.display()))
}

/// Where Tailscale Serve passes on to it.
pub struct Served {
    port: u16,
    pub https: u16,
    url: String,
}

/// Asked once, when the server starts: no page asks Tailscale.
pub async fn served(tailscale: &Tailscale) -> Option<Served> {
    let port = mobile().ok()??.port;
    let args = ["serve", "status", "--json"];
    let (code, out, _) = tailscale.ask(&args, Duration::from_secs(5)).await.ok()?;
    if code != 0 {
        return None;
    }
    let status: Value = serde_json::from_str(&out).ok()?;
    status["Web"].as_object()?.iter().find_map(|(at, web)| {
        let to = web["Handlers"]["/"]["Proxy"].as_str()?;
        let (name, https) = at.rsplit_once(':')?;
        let ours = ["127.0.0.1", "localhost"].map(|h| format!("http://{h}:{port}"));
        let ours = ours.iter().any(|o| o == to.trim_end_matches('/'));
        let secure = status["TCP"][https]["HTTPS"] == true;
        let https = https.parse().ok()?;
        (ours && secure).then(|| Served {
            port,
            https,
            url: address(name, https) + "/",
        })
    })
}

pub async fn state(server: &Arc<Server>, door: Door) -> Result<Value, Refusal> {
    let mobile = reading(server, |_| {
        let failed = |e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "unknown", e);
        mobile().map_err(failed)
    });
    let Some(mobile) = mobile.await? else {
        return Ok(json!({"installed": false, "answers": false, "url": null}));
    };
    // That something listens there, and no more.
    let there = TcpStream::connect((Ipv4Addr::LOCALHOST, mobile.port));
    let answers = matches!(timeout(Duration::from_millis(200), there).await, Ok(Ok(_)));
    let own = mobile.public_url;
    let own = own.filter(|u| u.starts_with("https://") && !u.contains('@'));
    let found = server.pi.as_ref().filter(|s| s.port == mobile.port);
    // A browser is paired with one address: also here the one that a phone would use.
    let url = own.or_else(|| found.map(|s| s.url.clone()));
    let here = || (door == Door::Local).then(|| format!("http://127.0.0.1:{}/", mobile.port));
    Ok(json!({"installed": true, "answers": answers, "url": url.or_else(here)}))
}
