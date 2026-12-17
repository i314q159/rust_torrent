use std::time::Duration;

use reqwest::Client;

use super::{
    AnnounceEvent, AnnounceRequest, AnnounceRequestV2, AnnounceResponse, TrackerError,
    parse_announce_response, percent_encode,
};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub(super) async fn announce(
    url: &str,
    request: &AnnounceRequest,
) -> Result<AnnounceResponse, TrackerError> {
    let request_url = build_announce_url(url, request);
    send_announce(&request_url).await
}

/// v2-only 任务的 HTTP(S) announce：`info_hash` 为 32 字节 SHA-256（BEP 52）。
pub(super) async fn announce_v2(
    url: &str,
    request: &AnnounceRequestV2,
) -> Result<AnnounceResponse, TrackerError> {
    let request_url = build_announce_url_v2(url, request);
    send_announce(&request_url).await
}

async fn send_announce(request_url: &str) -> Result<AnnounceResponse, TrackerError> {
    let client = Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|err| TrackerError::Http(err.to_string()))?;
    let mut response = client
        .get(request_url)
        .send()
        .await
        .map_err(|err| TrackerError::Http(err.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(TrackerError::Http(format!(
            "unexpected HTTP status {}",
            status.as_u16()
        )));
    }
    if let Some(length) = response.content_length() {
        if length > MAX_RESPONSE_BYTES as u64 {
            return Err(TrackerError::InvalidResponse(
                "tracker response exceeds 1 MiB".into(),
            ));
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| TrackerError::Http(err.to_string()))?
    {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(TrackerError::InvalidResponse(
                "tracker response exceeds 1 MiB".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    parse_announce_response(&body)
}

pub(super) fn build_announce_url(base: &str, request: &AnnounceRequest) -> String {
    build_announce_url_with_hash(
        base,
        &request.info_hash,
        &request.peer_id,
        request.port,
        request.uploaded,
        request.downloaded,
        request.left,
        request.event,
        request.tracker_id.as_deref(),
    )
}

/// 构造 v2-only announce URL：`info_hash` 为 32 字节（BEP 52），其余参数与 v1 一致。
pub(super) fn build_announce_url_v2(base: &str, request: &AnnounceRequestV2) -> String {
    build_announce_url_with_hash(
        base,
        &request.info_hash,
        &request.peer_id,
        request.port,
        request.uploaded,
        request.downloaded,
        request.left,
        request.event,
        request.tracker_id.as_deref(),
    )
}

fn build_announce_url_with_hash(
    base: &str,
    info_hash: &[u8],
    peer_id: &[u8],
    port: u16,
    uploaded: u64,
    downloaded: u64,
    left: u64,
    event: AnnounceEvent,
    tracker_id: Option<&str>,
) -> String {
    let separator = if base.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{base}{separator}info_hash={}&peer_id={}&port={}&uploaded={}&downloaded={}&left={}&compact=1",
        percent_encode(info_hash),
        percent_encode(peer_id),
        port,
        uploaded,
        downloaded,
        left,
    );
    if let Some(event) = event.as_str() {
        url.push_str("&event=");
        url.push_str(event);
    }
    // BF-TD-04：回传 tracker 下发的 tracker id（BEP 3）。
    if let Some(tracker_id) = tracker_id {
        if !tracker_id.is_empty() {
            url.push_str("&trackerid=");
            url.push_str(&percent_encode(tracker_id.as_bytes()));
        }
    }
    url
}
