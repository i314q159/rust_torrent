use super::{AnnounceRequest, AnnounceResponse, TrackerError};

pub(super) async fn announce(
    _url: &str,
    _request: &AnnounceRequest,
) -> Result<AnnounceResponse, TrackerError> {
    Err(TrackerError::InvalidUrl("UDP tracker not implemented yet".into()))
}
