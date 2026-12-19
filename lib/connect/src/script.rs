use serde::{Serialize, de::DeserializeOwned};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

/// One JSON request to trusted, bundled TypeScript. No shell or listening port.
/// This isolates dependencies, not filesystem access. Keep credentials out of source.
pub async fn bun<T: DeserializeOwned>(
    source: &'static str,
    input: impl Serialize,
    limit: Duration,
) -> io::Result<T> {
    let request = serde_json::to_vec(&input)?;
    timeout(limit, async {
        let mut child = Command::new("bun")
            .args(["--no-install", "--no-env-file", "-e", source])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&request).await?;
        drop(stdin);
        const MAX: u64 = 64 * 1024;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > MAX || !child.wait().await?.success() {
            return Err(io::Error::other("invalid plugin exit or output size"));
        }
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await?
}
