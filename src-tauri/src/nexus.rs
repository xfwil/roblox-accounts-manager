use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

use crate::local_auth::LocalAuth;
use crate::storage::AccountStore;

/// Nexus message types
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum NexusMessage {
    /// Request to get account list
    GetAccounts,
    /// Response with account list
    AccountList {
        accounts: Vec<NexusAccount>,
    },
    /// Request to get cookie for an account
    GetCookie {
        account_id: String,
    },
    /// Response with cookie
    Cookie {
        account_id: String,
        cookie: String,
    },
    /// Error response
    Error {
        message: String,
    },
    /// Ping/Pong for keepalive
    Ping,
    Pong,
}

/// Simplified account info for Nexus
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NexusAccount {
    pub id: String,
    pub username: String,
    pub user_id: Option<u64>,
    pub display_name: Option<String>,
    pub group: Option<String>,
    pub alias: Option<String>,
}

/// Run the Nexus WebSocket server
pub async fn start_nexus(store: Arc<Mutex<AccountStore>>, auth: Arc<LocalAuth>, port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            log::error!("Failed to bind Nexus WebSocket on port {}: {}", port, e);
            return;
        }
    };
    log::info!("Nexus WebSocket server listening on ws://{}", addr);
    serve(listener, store, auth).await;
}

async fn serve(listener: TcpListener, store: Arc<Mutex<AccountStore>>, auth: Arc<LocalAuth>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(handle_connection(stream, store.clone(), auth.clone()));
            }
            Err(e) => {
                log::error!("Nexus: accept error: {}", e);
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

async fn handle_connection(stream: TcpStream, store: Arc<Mutex<AccountStore>>, auth: Arc<LocalAuth>) {
    #[allow(clippy::result_large_err)] // the shape tungstenite asks for
    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        if auth.allows(req.headers(), req.uri().query()) {
            return Ok(resp);
        }
        let mut refused = ErrorResponse::new(Some("Missing or wrong API token".into()));
        *refused.status_mut() = StatusCode::UNAUTHORIZED;
        Err(refused)
    };
    let mut ws = match tokio_tungstenite::accept_hdr_async(stream, check).await {
        Ok(ws) => ws,
        Err(e) => {
            log::warn!("Nexus: connection refused: {}", e);
            return;
        }
    };

    while let Some(msg) = ws.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                let Ok(json) = serde_json::to_string(&handle_message(&text, &store)) else { continue };
                if ws.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) => {
                log::warn!("Nexus: receive error: {}", e);
                break;
            }
        }
    }
}

fn handle_message(text: &str, store: &Mutex<AccountStore>) -> NexusMessage {
    let error = |message: String| NexusMessage::Error { message };
    let msg: NexusMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => return error(format!("Invalid message: {}", e)),
    };
    let Ok(store) = store.lock() else {
        return error("Lock poisoned".into());
    };

    match msg {
        NexusMessage::GetAccounts => NexusMessage::AccountList {
            accounts: store
                .list_accounts()
                .into_iter()
                .map(|a| NexusAccount {
                    id: a.id.to_string(),
                    username: a.username,
                    user_id: a.user_id,
                    display_name: a.display_name,
                    group: a.group,
                    alias: a.alias,
                })
                .collect(),
        },
        NexusMessage::GetCookie { account_id } => match uuid::Uuid::parse_str(&account_id) {
            Ok(id) => match store.get_cookie(&id) {
                Ok(cookie) => NexusMessage::Cookie { account_id, cookie },
                Err(e) => error(e.to_string()),
            },
            Err(_) => error("Invalid UUID".into()),
        },
        NexusMessage::Ping => NexusMessage::Pong,
        _ => error("Unsupported message type".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Error;

    #[tokio::test]
    async fn only_a_client_with_the_token_gets_in() {
        let dir = std::env::temp_dir().join(format!("ram-nexus-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Mutex::new(AccountStore::new(dir.clone(), [0; 32]).unwrap()));
        let auth = Arc::new(LocalAuth::load_or_create(&dir).unwrap());
        let token = std::fs::read_to_string(dir.join("api_token")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(serve(listener, store, auth));

        let refused = |r: Result<_, Error>| matches!(r, Err(Error::Http(resp)) if resp.status() == 401);
        assert!(refused(tokio_tungstenite::connect_async(&url).await.map(|_| ())));
        assert!(refused(tokio_tungstenite::connect_async(format!("{url}?token=nope")).await.map(|_| ())));
        // What a web page would send: the browser always adds Origin.
        let mut page = format!("{url}?token={token}").into_client_request().unwrap();
        page.headers_mut().insert("origin", "https://evil.example".parse().unwrap());
        assert!(refused(tokio_tungstenite::connect_async(page).await.map(|_| ())));

        // Two clients: each gets its own answer, and only that.
        let (mut a, _) = tokio_tungstenite::connect_async(format!("{url}?token={token}")).await.unwrap();
        let (mut b, _) = tokio_tungstenite::connect_async(format!("{url}?token={token}")).await.unwrap();
        a.send(Message::Text(r#"{"type":"GetAccounts"}"#.into())).await.unwrap();
        assert!(a.next().await.unwrap().unwrap().to_text().unwrap().contains("AccountList"));
        b.send(Message::Text(r#"{"type":"Ping"}"#.into())).await.unwrap();
        assert!(b.next().await.unwrap().unwrap().to_text().unwrap().contains("Pong"));

        server.abort();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
