//! Leitura de respostas HTTP com limite rígido de bytes em memória.

use anyhow::{Result, ensure};
use reqwest::Response;

pub async fn read_bounded(
    mut response: Response,
    limit: usize,
    too_large_message: &str,
) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= limit as u64),
        "{too_large_message}"
    );
    let capacity = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(0, |len| len.min(limit));
    let mut body = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - body.len(), "{too_large_message}");
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
