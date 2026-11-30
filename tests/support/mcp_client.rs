#![allow(dead_code)]
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
const WAIT: Duration = Duration::from_secs(10);
const WIRE_LIMIT: usize = 128 * 1024;
const STDERR_LIMIT: u64 = 4096;
const PROTOCOL: &str = "2025-11-25";
pub struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<io::Result<Vec<u8>>>,
    stderr: Receiver<io::Result<Vec<u8>>>,
    last_id: u32,
}

impl Client {
    pub fn spawn(data_dir: &OsStr) -> Result<Self> {
        Self::spawn_with(data_dir, &[])
    }

    pub fn spawn_with(data_dir: &OsStr, extra: &[&OsStr]) -> Result<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_my-memory-mcp"))
            .arg("--data-dir")
            .arg(data_dir)
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = child.stderr.take().unwrap();
        let (stdout_tx, output) = sync_channel(4);
        thread::spawn(move || {
            loop {
                let mut line = Vec::new();
                let read = stdout
                    .by_ref()
                    .take(WIRE_LIMIT as u64 + 1)
                    .read_until(b'\n', &mut line);
                let result = match read {
                    Ok(0) => break,
                    Ok(_) if line.len() <= WIRE_LIMIT && line.ends_with(b"\n") => Ok(line),
                    Ok(_) => Err(io::Error::other("stdout is oversized or not line framed")),
                    Err(error) => Err(error),
                };
                let failed = result.is_err();
                if stdout_tx.send(result).is_err() || failed {
                    break;
                }
            }
        });
        let (stderr_tx, stderr_rx) = channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stderr.take(STDERR_LIMIT + 1).read_to_end(&mut bytes);
            let _ = stderr_tx.send(result.map(|_| bytes));
        });
        Ok(Self {
            child,
            input,
            output,
            stderr: stderr_rx,
            last_id: 0,
        })
    }

    pub fn connect(data_dir: &Path) -> Result<(Self, Value)> {
        Self::connect_with(data_dir, &[])
    }

    pub fn connect_with(data_dir: &Path, extra: &[&OsStr]) -> Result<(Self, Value)> {
        let mut client = Self::spawn_with(data_dir.as_os_str(), extra)?;
        let reply = client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL, "capabilities": {},
                "clientInfo": {"name":"synthetic-mcp-test", "version":"1"}
            }),
        )?;
        let info = reply.get("result").context("initialize failed")?.clone();
        assert_eq!(info["protocolVersion"], PROTOCOL);
        client.send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))?;
        Ok((client, info))
    }

    pub fn send(&mut self, request: Value) -> Result<()> {
        let input = self.input.as_mut().context("child stdin is closed")?;
        serde_json::to_writer(&mut *input, &request)?;
        writeln!(input)?;
        input.flush()?;
        Ok(())
    }

    pub fn begin(&mut self, method: &str, params: Value) -> Result<u32> {
        self.last_id += 1;
        self.send(json!({"jsonrpc":"2.0", "id":self.last_id, "method":method, "params":params}))?;
        Ok(self.last_id)
    }

    pub fn reply(&self, id: u32) -> Result<Value> {
        let line = self.output.recv_timeout(WAIT)??;
        let response: Value = serde_json::from_slice(&line).context("stdout is not JSON-RPC")?;
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id);
        Ok(response)
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.begin(method, params)?;
        self.reply(id)
    }

    pub fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request("tools/call", json!({"name":name, "arguments":arguments}))
    }

    pub fn success(&mut self, name: &str, arguments: Value) -> Result<Value> {
        result(self.call(name, arguments)?)
    }

    pub fn finish(mut self) -> Result<(ExitStatus, Vec<u8>)> {
        drop(self.input.take());
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                assert!(matches!(
                    self.output.recv_timeout(WAIT),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ));
                let stderr = self.stderr.recv_timeout(WAIT)??;
                assert!(stderr.len() < STDERR_LIMIT as usize);
                return Ok((status, stderr));
            }
            thread::sleep(Duration::from_millis(5));
        }
        bail!("MCP process did not exit after stdin EOF")
    }

    pub fn finish_clean(self) -> Result<()> {
        let (status, stderr) = self.finish()?;
        assert!(status.success(), "MCP process exited with {status}");
        assert!(
            stderr.is_empty(),
            "MCP emitted stderr on a normal connection"
        );
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn result(reply: Value) -> Result<Value> {
    let result = reply
        .get("result")
        .context("tools/call returned a JSON-RPC error")?;
    assert_eq!(result["isError"], false, "tool failure: {result}");
    let structured = result
        .get("structuredContent")
        .context("missing structured content")?;
    let text = result["content"][0]["text"]
        .as_str()
        .context("missing text content")?;
    assert_eq!(serde_json::from_str::<Value>(text)?, *structured);
    Ok(structured.clone())
}

pub fn error(reply: Value) -> Result<String> {
    if let Some(error) = reply.get("error") {
        assert_eq!(error["code"], -32602);
        return Ok(error["message"]
            .as_str()
            .context("missing error message")?
            .to_owned());
    }
    assert_eq!(reply["result"]["isError"], true);
    Ok(reply["result"]["content"][0]["text"]
        .as_str()
        .context("missing error text")?
        .to_owned())
}
