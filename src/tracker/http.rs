use std::time::Duration;

use reqwest::Client;

use super::{
    AnnounceRequest, AnnounceResponse, TrackerError, parse_announce_response, percent_encode,
};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub(super) async fn announce(
    url: &str,
    request: &AnnounceRequest,
) -> Result<AnnounceResponse, TrackerError> {
    let request_url = build_announce_url(url, request);
    let client = Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|err| TrackerError::Http(err.to_string()))?;
    let mut response = client
        .get(&request_url)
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
    let separator = if base.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{base}{separator}info_hash={}&peer_id={}&port={}&uploaded={}&downloaded={}&left={}&compact=1",
        percent_encode(&request.info_hash),
        percent_encode(&request.peer_id),
        request.port,
        request.uploaded,
        request.downloaded,
        request.left,
    );
    if let Some(event) = request.event.as_str() {
        url.push_str("&event=");
        url.push_str(event);
    }
    // BF-TD-04：回传 tracker 下发的 tracker id（BEP 3）。
    if let Some(tracker_id) = request.tracker_id.as_deref() {
        if !tracker_id.is_empty() {
            url.push_str("&trackerid=");
            url.push_str(&percent_encode(tracker_id.as_bytes()));
        }
    }
    url
}
