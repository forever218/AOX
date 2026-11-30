use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

use crate::config::ServerConfig;
use crate::protocol::{parse_incoming_bytes, Incoming};
use crate::transport::{TransportError, MAX_MESSAGE_BYTES};

pub(crate) struct WsTransport {
    stream: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    send_timeout: std::time::Duration,
}

impl WsTransport {
    pub(crate) async fn connect(config: &ServerConfig) -> Result<Self, TransportError> {
        let url = config
            .url
            .as_deref()
            .ok_or_else(|| TransportError::Spawn("missing WebSocket URL".to_string()))?;
        let mut request = url
            .into_client_request()
            .map_err(|error| TransportError::Network(error.to_string()))?;
        if let Some(variable) = &config.auth_token_env {
            let token = std::env::var(variable).map_err(|_| {
                TransportError::Auth(format!("environment variable {variable} is not set"))
            })?;
            if token.trim().is_empty() {
                return Err(TransportError::Auth(format!(
                    "environment variable {variable} is empty"
                )));
            }
            let value = HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| TransportError::Auth("invalid bearer token".to_string()))?;
            request.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
                value,
            );
        }
        for (name, value) in &config.headers {
            let name = tokio_tungstenite::tungstenite::http::header::HeaderName::from_bytes(
                name.as_bytes(),
            )
            .map_err(|_| TransportError::Network("invalid WebSocket header name".to_string()))?;
            let value = crate::config::expand_templates(value).map_err(TransportError::Auth)?;
            let value = HeaderValue::from_str(&value).map_err(|_| {
                TransportError::Network("invalid WebSocket header value".to_string())
            })?;
            request.headers_mut().insert(name, value);
        }
        let (stream, _) = tokio::time::timeout(
            config.startup_timeout,
            connect_async_with_config(request, None, false),
        )
        .await
        .map_err(|_| TransportError::Network("WebSocket handshake timed out".to_string()))?
        .map_err(|error| TransportError::Network(error.to_string()))?;
        Ok(Self {
            stream,
            send_timeout: config.tool_timeout.min(std::time::Duration::from_secs(30)),
        })
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<(), TransportError> {
        let text = serde_json::to_string(value).map_err(|error| {
            TransportError::Protocol(crate::protocol::ProtocolError::Json(error))
        })?;
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(TransportError::TooLarge);
        }
        tokio::time::timeout(
            self.send_timeout,
            self.stream.send(Message::Text(text.into())),
        )
        .await
        .map_err(|_| TransportError::Network("WebSocket send timed out".to_string()))?
        .map_err(|error| TransportError::Network(error.to_string()))
    }

    pub(crate) async fn recv(&mut self) -> Result<Incoming, TransportError> {
        loop {
            let message = self
                .stream
                .next()
                .await
                .ok_or(TransportError::Closed)?
                .map_err(|error| TransportError::Network(error.to_string()))?;
            match message {
                Message::Text(text) => {
                    if text.len() > MAX_MESSAGE_BYTES {
                        return Err(TransportError::TooLarge);
                    }
                    return parse_incoming_bytes(text.as_str().as_bytes())
                        .map_err(TransportError::Protocol);
                }
                Message::Binary(bytes) => {
                    if bytes.len() > MAX_MESSAGE_BYTES {
                        return Err(TransportError::TooLarge);
                    }
                    return parse_incoming_bytes(&bytes).map_err(TransportError::Protocol);
                }
                Message::Ping(payload) => {
                    tokio::time::timeout(
                        self.send_timeout,
                        self.stream.send(Message::Pong(payload)),
                    )
                    .await
                    .map_err(|_| TransportError::Network("WebSocket pong timed out".to_string()))?
                    .map_err(|error| TransportError::Network(error.to_string()))?;
                }
                Message::Pong(_) => {}
                Message::Close(_) => return Err(TransportError::Closed),
                Message::Frame(_) => {}
            }
        }
    }

    pub(crate) fn sandboxed(&self) -> bool {
        false
    }

    pub(crate) fn stderr_tail(&self) -> String {
        String::new()
    }

    pub(crate) async fn close(&mut self) {
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(5), self.stream.close(None)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn websocket_sends_and_receives_json_rpc() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = accept_async(socket).await.unwrap();
            let message = stream.next().await.unwrap().unwrap();
            let Message::Text(text) = message else {
                panic!("expected text");
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["jsonrpc"], "2.0");
            stream
                .send(Message::Text(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        });
        let config = ServerConfig::new("ws", "").with_url(format!("ws://{address}/mcp"));
        let mut transport = WsTransport::connect(&config).await.unwrap();
        transport
            .send(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize"}))
            .await
            .unwrap();
        let incoming = transport.recv().await.unwrap();
        assert!(matches!(incoming, Incoming::Response { id: 1, .. }));
        transport.close().await;
        server.await.unwrap();
    }
}
