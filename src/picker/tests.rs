use super::*;

#[test]
fn block_layout_matches_piece_length() {
    let picker = Picker::new(40, 16);
    assert_eq!(picker.piece_count(), 3);
    assert_eq!(picker.piece_length(0), 16);
    assert_eq!(picker.piece_length(2), 8);
    assert_eq!(picker.blocks_per_piece(0), 1);
    assert_eq!(picker.blocks_per_piece(2), 1);

    let multi = Picker::new(70_000, 32_768);
    assert_eq!(multi.piece_count(), 3);
    assert_eq!(multi.blocks_per_piece(0), 2);
    assert_eq!(multi.blocks_per_piece(1), 2);
    assert_eq!(multi.blocks_per_piece(2), 1);
    assert_eq!(multi.piece_length(2), 70_000 - 65_536);
}

#[test]
fn picks_rarest_piece_first() {
    let mut picker = Picker::new(3 * 16, 16);
    picker.add_peer(1, &[true, true, true]);
    picker.add_peer(2, &[true, false, true]);
    let block = picker.pick_for_peer(1).unwrap();
    assert_eq!(block.piece, 1);
}

#[test]
fn avoids_duplicate_requests_and_tracks_delivery() {
    let mut picker = Picker::new(2 * 16, 16);
    picker.add_peer(1, &[true, true]);
    let first = picker.pick_for_peer(1).unwrap();
    let second = picker.pick_for_peer(1).unwrap();
    assert_ne!(first.piece, second.piece);
    assert_eq!(picker.pick_for_peer(1), None);

    assert!(!picker.take_block(1, &BlockId { piece: 0, begin: 99, length: 1 }));
    assert!(picker.take_block(1, &first));
    assert!(!picker.take_block(1, &first));
    assert_eq!(picker.pick_for_peer(1), Some(first));
}

#[test]
fn remove_peer_releases_requests_and_availability() {
    let mut picker = Picker::new(16, 16);
    picker.add_peer(1, &[true]);
    picker.add_peer(2, &[true]);
    let block = picker.pick_for_peer(1).unwrap();
    assert_eq!(picker.pick_for_peer(1), None);
    picker.remove_peer(1);
    assert_eq!(picker.pick_for_peer(2), Some(block));
}

#[test]
fn completes_when_all_pieces_owned() {
    let mut picker = Picker::new(32, 16);
    picker.add_peer(1, &[true, true]);
    assert!(!picker.is_complete());
    assert!(picker.mark_piece_owned(0));
    assert!(!picker.mark_piece_owned(0));
    assert!(!picker.is_piece_owned(1));
    assert!(picker.mark_piece_owned(1));
    assert!(picker.is_complete());
    assert_eq!(picker.pick_for_peer(1), None);
}

#[test]
fn endgame_allows_duplicate_requests() {
    let mut picker = Picker::new(16, 16);
    picker.add_peer(1, &[true]);
    picker.add_peer(2, &[true]);
    let block = picker.pick_for_peer(1).unwrap();
    let duplicate = picker.pick_for_peer(2).unwrap();
    assert_eq!(duplicate, block);
    assert!(picker.take_block(2, &block));
    assert!(picker.take_block(1, &block));
}

#[test]
fn peer_have_updates_availability() {
    let mut picker = Picker::new(2 * 16, 16);
    picker.add_peer(1, &[true, false]);
    assert_eq!(picker.pick_for_peer(1).unwrap().piece, 0);
    picker.peer_has_piece(1, 1);
    picker.mark_piece_owned(0);
    assert_eq!(picker.pick_for_peer(1).unwrap().piece, 1);
}

#[test]
fn discard_piece_allows_refetch() {
    let mut picker = Picker::new(16, 16);
    picker.add_peer(1, &[true]);
    let block = picker.pick_for_peer(1).unwrap();
    picker.discard_piece(0);
    assert_eq!(picker.pick_for_peer(1), Some(block));
}
