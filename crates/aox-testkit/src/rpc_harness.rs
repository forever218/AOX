use std::fmt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub enum RpcHarnessError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Timeout(Duration),
    Eof,
}

impl fmt::Display for RpcHarnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "stdio RPC I/O error: {error}"),
            Self::Json(error) => write!(f, "stdio RPC non-JSON line: {error}"),
            Self::Timeout(duration) => write!(f, "stdio RPC timed out after {duration:?}"),
            Self::Eof => write!(f, "stdio RPC closed stdout unexpectedly"),
        }
    }
}

impl std::error::Error for RpcHarnessError {}

impl From<std::io::Error> for RpcHarnessError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for RpcHarnessError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// Shared newline-delimited JSON-RPC stdio client harness for SDK and ACP
/// integration tests.
pub struct JsonRpcStdioClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    timeout: Duration,
    notifications: Vec<Value>,
    server_requests: Vec<Value>,
}

impl JsonRpcStdioClient {
    pub fn spawn(
        program: impl AsRef<Path>,
        args: &[&str],
        current_dir: &Path,
        env: &[(&str, &str)],
    ) -> std::io::Result<Self> {
        let mut command = Command::new(program.as_ref());
        command
            .args(args)
            .current_dir(current_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| std::io::Error::other("child stdout was not piped"))?,
        );
        Ok(Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            timeout: DEFAULT_RPC_TIMEOUT,
            notifications: Vec::new(),
            server_requests: Vec::new(),
        })
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    #[must_use]
    pub fn notifications(&self) -> &[Value] {
        &self.notifications
    }

    pub fn take_notifications(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.notifications)
    }

    #[must_use]
    pub fn server_requests(&self) -> &[Value] {
        &self.server_requests
    }

    pub fn take_server_requests(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.server_requests)
    }

    pub async fn send(&mut self, value: &Value) -> Result<(), RpcHarnessError> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin closed"))?;
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub async fn send_call(&mut self, method: &str, params: Value) -> Result<u64, RpcHarnessError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        Ok(id)
    }

    pub async fn send_notification(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<(), RpcHarnessError> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    pub async fn read_line_raw(&mut self) -> Result<String, RpcHarnessError> {
        let mut line = String::new();
        let read = tokio::time::timeout(self.timeout, self.stdout.read_line(&mut line))
            .await
            .map_err(|_| RpcHarnessError::Timeout(self.timeout))??;
        if read == 0 {
            return Err(RpcHarnessError::Eof);
        }
        Ok(line)
    }

    pub async fn read_message(&mut self) -> Result<Value, RpcHarnessError> {
        let line = self.read_line_raw().await?;
        let value: Value = serde_json::from_str(&line)?;
        Ok(value)
    }

    pub async fn read_response(
        &mut self,
        id: u64,
    ) -> Result<Result<Value, Value>, RpcHarnessError> {
        self.read_response_with_handler(id, |_| None).await
    }

    pub async fn read_response_with_handler<F>(
        &mut self,
        id: u64,
        mut handler: F,
    ) -> Result<Result<Value, Value>, RpcHarnessError>
    where
        F: FnMut(&Value) -> Option<Value>,
    {
        loop {
            let value = self.read_message().await?;
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                if let Some(error) = value.get("error") {
                    return Ok(Err(error.clone()));
                }
                return Ok(Ok(value.get("result").cloned().unwrap_or(Value::Null)));
            }
            if value.get("method").is_some() {
                if value.get("id").is_some() {
                    if let Some(result) = handler(&value) {
                        self.server_requests.push(value.clone());
                        let req_id = value.get("id").cloned().unwrap_or(Value::Null);
                        self.send(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": result,
                        }))
                        .await?;
                        continue;
                    }
                    self.server_requests.push(value);
                } else {
                    self.notifications.push(value);
                }
            }
        }
    }

    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, Value>, RpcHarnessError> {
        let id = self.send_call(method, params).await?;
        self.read_response(id).await
    }

    pub async fn call_with_handler<F>(
        &mut self,
        method: &str,
        params: Value,
        handler: F,
    ) -> Result<Result<Value, Value>, RpcHarnessError>
    where
        F: FnMut(&Value) -> Option<Value>,
    {
        let id = self.send_call(method, params).await?;
        self.read_response_with_handler(id, handler).await
    }

    pub async fn shutdown(mut self) -> std::io::Result<ExitStatus> {
        drop(self.stdin.take());
        match tokio::time::timeout(self.timeout, self.child.wait()).await {
            Ok(status) => status,
            Err(_) => {
                let _ = self.child.kill().await;
                self.child.wait().await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stdio_rpc_client_handles_notifications_and_server_requests() {
        let dir = crate::test_tempdir();
        #[cfg(windows)]
        let (program, args): (&str, Vec<&str>) = (
            "powershell.exe",
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$line = [Console]::In.ReadLine(); \
                 [Console]::Out.WriteLine('{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"ok\":true}}'); \
                 [Console]::Out.WriteLine('{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"approval/request\",\"params\":{\"tool\":\"shell\"}}'); \
                 [Console]::Out.Flush(); \
                 $ack = [Console]::In.ReadLine(); \
                 [Console]::Out.WriteLine('{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"done\":true}}'); \
                 [Console]::Out.Flush()",
            ],
        );
        #[cfg(not(windows))]
        let (program, args): (&str, Vec<&str>) = (
            "sh",
            vec![
                "-c",
                "IFS= read -r line; \
                 printf '{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"ok\":true}}\\n'; \
                 printf '{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"approval/request\",\"params\":{\"tool\":\"shell\"}}\\n'; \
                 IFS= read -r ack; \
                 printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"done\":true}}\\n'",
            ],
        );

        let mut client = JsonRpcStdioClient::spawn(program, &args, dir.path(), &[])
            .unwrap()
            .with_timeout(Duration::from_secs(10));
        let result = client
            .call_with_handler("session/prompt", json!({"text": "hi"}), |req| {
                if req.get("method").and_then(Value::as_str) == Some("approval/request") {
                    Some(json!({"outcome": "allow_once"}))
                } else {
                    None
                }
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result, json!({"done": true}));
        assert_eq!(client.notifications().len(), 1);
        assert_eq!(client.notifications()[0]["method"], "session/update");
        assert_eq!(client.server_requests().len(), 1);
        assert_eq!(client.server_requests()[0]["id"], 99);
        let status = client.shutdown().await.unwrap();
        assert!(status.success());
    }
}
