//! Downloading files.

use super::json::{self, Value};
use super::progress::Progress;
use std::io::{self, Read};
use std::sync::OnceLock;
use std::time::Duration;

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(30))
            .user_agent("MiEx")
            .build()
    })
}

/// Downloads a file of at most `limit` bytes into memory. Adds the size to `progress`.
pub fn get(url: &str, limit: u64, progress: &Progress) -> io::Result<Vec<u8>> {
    let response = agent().get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => io::Error::other(format!("{url} answered with the status {code}")),
        ureq::Error::Transport(e) => io::Error::other(e),
    })?;
    if let Some(size) = response.header("Content-Length").and_then(|v| v.parse().ok()) {
        progress.add_total(size);
    }
    let mut input = response.into_reader();
    let mut data = Vec::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        if progress.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "The download was cancelled"));
        }
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&buffer[..count]);
        progress.advance(count as u64);
        if data.len() as u64 > limit {
            return Err(io::Error::other(format!("{url} is too large")));
        }
    }
}

pub fn get_json(url: &str) -> io::Result<Value> {
    let data = get(url, 64 << 20, &Progress::default())?;
    json::parse_bytes(&data).map_err(io::Error::other)
}
