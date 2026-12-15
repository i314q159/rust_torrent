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

#[test]
fn in_flight_for_tracks_and_clears_requests() {
    // (a) picks increment and take_block decrements.
    let mut picker = Picker::new(3 * 16, 16);
    picker.add_peer(1, &[true, true, true]);
    let first = picker.pick_for_peer(1).unwrap();
    let second = picker.pick_for_peer(1).unwrap();
    assert_ne!(first.piece, second.piece);
    assert_eq!(picker.in_flight_for(1), 2);
    assert_eq!(picker.in_flight_for(2), 0);
    assert!(picker.take_block(1, &first));
    assert_eq!(picker.in_flight_for(1), 1);
    assert!(!picker.take_block(1, &first));
    assert_eq!(picker.in_flight_for(1), 1);
    // (c) discard_piece clears the counted request of that piece.
    picker.discard_piece(second.piece);
    assert_eq!(picker.in_flight_for(1), 0);

    // (b) endgame duplicate cleared by mark_piece_owned for both peers.
    let mut endgame = Picker::new(16, 16);
    endgame.add_peer(1, &[true]);
    endgame.add_peer(2, &[true]);
    let block = endgame.pick_for_peer(1).unwrap();
    let duplicate = endgame.pick_for_peer(2).unwrap();
    assert_eq!(duplicate, block);
    assert_eq!(endgame.in_flight_for(1), 1);
    assert_eq!(endgame.in_flight_for(2), 1);
    assert!(endgame.mark_piece_owned(0));
    assert_eq!(endgame.in_flight_for(1), 0);
    assert_eq!(endgame.in_flight_for(2), 0);

    // (c) cancel_peer and remove_peer clear counted requests.
    let mut cancel = Picker::new(16, 16);
    cancel.add_peer(1, &[true]);
    cancel.add_peer(2, &[true]);
    assert!(cancel.pick_for_peer(1).is_some());
    assert_eq!(cancel.in_flight_for(1), 1);
    cancel.cancel_peer(1);
    assert_eq!(cancel.in_flight_for(1), 0);
    assert!(cancel.pick_for_peer(2).is_some());
    assert_eq!(cancel.in_flight_for(2), 1);
    cancel.remove_peer(2);
    assert_eq!(cancel.in_flight_for(2), 0);
}

#[test]
fn peer_has_piece_registers_unknown_peer() {
    let mut picker = Picker::new(3 * 16, 16);
    // Out-of-range updates and duplicates do not register or double count.
    picker.peer_has_piece(9, 99);
    assert!(picker.peers.is_empty());
    picker.peer_has_piece(9, 1);
    picker.peer_has_piece(9, 1);
    assert_eq!(picker.peers.len(), 1);
    assert_eq!(picker.availability, vec![0, 1, 0]);

    // The lazily registered peer can pick the announced piece only.
    let block = picker.pick_for_peer(9).unwrap();
    assert_eq!(block.piece, 1);
    assert_eq!(picker.pick_for_peer(9), None);

    // Availability and request accounting stay consistent across peers.
    picker.add_peer(10, &[false, true, false]);
    assert_eq!(picker.availability, vec![0, 2, 0]);
    picker.remove_peer(9);
    assert_eq!(picker.availability, vec![0, 1, 0]);
    assert_eq!(picker.pick_for_peer(9), None);
    assert_eq!(picker.pick_for_peer(10), Some(block));
}

#[test]
fn received_block_is_not_picked_again_until_discarded() {
    let piece_length = BLOCK_SIZE * 2;
    let mut picker = Picker::new(u64::from(piece_length), piece_length);
    picker.add_peer(1, &[true]);
    let first = picker.pick_for_peer(1).unwrap();
    assert!(picker.take_block(1, &first));
    picker.mark_block_received(&first);
    let second = picker.pick_for_peer(1).unwrap();
    assert_ne!(first, second);
    assert!(picker.take_block(1, &second));
    picker.mark_block_received(&second);
    assert_eq!(picker.pick_for_peer(1), None);
    picker.discard_piece(0);
    assert!(picker.pick_for_peer(1).is_some());
}

#[test]
fn owned_bits_reflects_piece_state() {
    let mut picker = Picker::new(2 * 16, 16);
    assert_eq!(picker.owned_bits(), vec![false, false]);
    picker.mark_piece_owned(1);
    assert_eq!(picker.owned_bits(), vec![false, true]);
}
