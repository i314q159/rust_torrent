use std::sync::Arc;

use super::{SessionInner, TorrentId};
use crate::metainfo::TorrentMeta;
use crate::storage::TorrentStorage;

pub(super) async fn run_torrent(
    _id: TorrentId,
    _meta: TorrentMeta,
    _storage: Arc<TorrentStorage>,
    _shared: Arc<SessionInner>,
) {
}
