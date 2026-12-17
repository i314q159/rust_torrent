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

#[test]
fn file_priority_pieces_handle_crossing_and_skip() {
    assert_eq!(FilePriority::default(), FilePriority::Normal);
    assert_eq!(FilePriority::Skip.as_u8(), 0);
    assert_eq!(FilePriority::Low.as_u8(), 1);
    assert_eq!(FilePriority::Normal.as_u8(), 2);
    assert_eq!(FilePriority::High.as_u8(), 3);
    assert_eq!(FilePriority::from_u8(0), Some(FilePriority::Skip));
    assert_eq!(FilePriority::from_u8(1), Some(FilePriority::Low));
    assert_eq!(FilePriority::from_u8(2), Some(FilePriority::Normal));
    assert_eq!(FilePriority::from_u8(3), Some(FilePriority::High));
    assert_eq!(FilePriority::from_u8(4), None);
    assert!(FilePriority::Low < FilePriority::Normal);
    assert!(FilePriority::Normal < FilePriority::High);

    let files = [(0u64, 5u64), (5, 5)];
    assert_eq!(
        piece_priority_map(10, 4, &files, &[FilePriority::Normal, FilePriority::Skip]),
        vec![
            FilePriority::Normal,
            FilePriority::Normal,
            FilePriority::Skip
        ]
    );
    assert_eq!(
        piece_priority_map(10, 4, &files, &[FilePriority::Low, FilePriority::High]),
        vec![
            FilePriority::Low,
            FilePriority::High,
            FilePriority::High
        ]
    );
    // Zero-length files do not contribute, even when given a high priority.
    assert_eq!(
        piece_priority_map(5, 4, &[(0, 0), (0, 5)], &[FilePriority::High, FilePriority::Low]),
        vec![FilePriority::Low, FilePriority::Low]
    );
    // Missing priority entries default to Normal.
    assert_eq!(
        piece_priority_map(10, 4, &files, &[]),
        vec![
            FilePriority::Normal,
            FilePriority::Normal,
            FilePriority::Normal
        ]
    );
    assert!(
        piece_priority_map(
            0,
            4,
            &files,
            &[FilePriority::High, FilePriority::High]
        )
        .is_empty()
    );
    // No files: all pieces default to Normal.
    assert_eq!(
        piece_priority_map(8, 4, &[], &[]),
        vec![FilePriority::Normal, FilePriority::Normal]
    );
}

#[test]
fn picker_prefers_high_priority_skips_and_completes_on_required() {
    let mut picker = Picker::new(12, 4);
    picker.set_piece_priorities(&[
        FilePriority::Normal,
        FilePriority::Skip,
        FilePriority::High,
    ]);
    assert_eq!(picker.piece_priority(0), FilePriority::Normal);
    assert_eq!(picker.piece_priority(1), FilePriority::Skip);
    assert_eq!(picker.piece_priority(2), FilePriority::High);
    assert_eq!(picker.required_piece_count(), 2);
    assert_eq!(picker.missing_required_count(), 2);

    picker.add_peer(1, &[true, true, true]);
    let high = picker.pick_for_peer(1).expect("high priority piece");
    assert_eq!(high.piece, 2);
    assert_ne!(high.piece, 1);
    assert!(picker.take_block(1, &high));
    picker.mark_block_received(&high);
    assert!(picker.mark_piece_owned(2));
    assert_eq!(picker.missing_required_count(), 1);
    assert!(!picker.is_complete());

    let normal = picker.pick_for_peer(1).expect("normal priority piece");
    assert_eq!(normal.piece, 0);
    assert_ne!(normal.piece, 1);
    // Only the skipped piece is left unowned; it is never handed out.
    assert_eq!(picker.pick_for_peer(1), None);
    assert!(!picker.is_complete());

    assert!(picker.take_block(1, &normal));
    picker.mark_block_received(&normal);
    assert!(picker.mark_piece_owned(0));
    assert!(picker.is_complete());
    assert_eq!(picker.missing_required_count(), 0);
    assert_eq!(picker.required_piece_count(), 2);
    assert!(!picker.is_piece_owned(1));
    assert_eq!(picker.pick_for_peer(1), None);

    let mut all_skipped = Picker::new(8, 4);
    all_skipped.set_piece_priorities(&[FilePriority::Skip, FilePriority::Skip]);
    assert_eq!(all_skipped.required_piece_count(), 0);
    assert_eq!(all_skipped.missing_required_count(), 0);
    assert!(all_skipped.is_complete());
    all_skipped.add_peer(1, &[true, true]);
    assert_eq!(all_skipped.pick_for_peer(1), None);
}

#[test]
fn picker_endgame_skips_skipped_pieces() {
    let mut picker = Picker::new(32, 16);
    picker.set_piece_priorities(&[FilePriority::Normal, FilePriority::Skip]);
    picker.add_peer(1, &[true, true]);
    picker.add_peer(2, &[true, true]);

    let first = picker.pick_for_peer(1).expect("piece 0");
    assert_eq!(first.piece, 0);
    // Peer 2 can duplicate the in-flight non-skipped piece, never piece 1.
    let duplicate = picker.pick_for_peer(2).expect("endgame duplicate");
    assert_eq!(duplicate, first);
    assert_ne!(duplicate.piece, 1);
    assert_eq!(picker.pick_for_peer(2), None);

    // A single peer gets nothing once its only required piece is in flight.
    let mut single = Picker::new(32, 16);
    single.set_piece_priorities(&[FilePriority::Skip, FilePriority::Normal]);
    single.add_peer(7, &[true, true]);
    let only = single.pick_for_peer(7).expect("piece 1");
    assert_eq!(only.piece, 1);
    assert_eq!(single.pick_for_peer(7), None);
}

#[test]
fn set_piece_priorities_pads_truncates_and_clears_skipped_state() {
    let mut picker = Picker::new(16, 4);
    picker.set_piece_priorities(&[FilePriority::High]);
    assert_eq!(picker.piece_priority(0), FilePriority::High);
    assert_eq!(picker.piece_priority(1), FilePriority::Normal);
    assert_eq!(picker.piece_priority(2), FilePriority::Normal);
    assert_eq!(picker.piece_priority(3), FilePriority::Normal);
    assert_eq!(picker.piece_priority(99), FilePriority::Normal);

    picker.set_piece_priorities(&[
        FilePriority::High,
        FilePriority::Skip,
        FilePriority::Low,
        FilePriority::Skip,
        FilePriority::High,
    ]);
    assert_eq!(picker.piece_priority(2), FilePriority::Low);
    assert_eq!(picker.piece_priority(3), FilePriority::Skip);
    assert_eq!(picker.required_piece_count(), 2);

    // Becoming Skip drops in-flight requests and received marks.
    let mut clearing = Picker::new(16, 32);
    clearing.add_peer(1, &[true]);
    let first = clearing.pick_for_peer(1).expect("in-flight block");
    clearing.set_piece_priorities(&[FilePriority::Skip]);
    assert_eq!(clearing.in_flight_for(1), 0);
    assert_eq!(clearing.pick_for_peer(1), None);
    clearing.set_piece_priorities(&[FilePriority::Normal]);
    assert_eq!(clearing.pick_for_peer(1), Some(first));

    assert!(clearing.take_block(1, &first));
    clearing.mark_block_received(&first);
    assert_eq!(clearing.pick_for_peer(1), None);
    clearing.set_piece_priorities(&[FilePriority::Skip]);
    clearing.set_piece_priorities(&[FilePriority::Normal]);
    assert_eq!(clearing.pick_for_peer(1), Some(first));
}

#[test]
fn picker_orders_priority_tiers_high_normal_low() {
    let mut tiers = Picker::new(12, 4);
    tiers.set_piece_priorities(&[
        FilePriority::Low,
        FilePriority::Normal,
        FilePriority::High,
    ]);
    tiers.add_peer(1, &[true, true, true]);
    for expected in [2u32, 1, 0] {
        let block = tiers.pick_for_peer(1).expect("next priority tier");
        assert_eq!(block.piece, expected);
        assert!(tiers.take_block(1, &block));
        assert!(tiers.mark_piece_owned(expected));
    }
    assert_eq!(tiers.pick_for_peer(1), None);

    // Priority tier wins over rarity: the High piece is more common here.
    let mut priority_first = Picker::new(8, 4);
    priority_first.set_piece_priorities(&[FilePriority::High, FilePriority::Normal]);
    priority_first.add_peer(1, &[true, true]);
    priority_first.add_peer(2, &[true, false]);
    assert_eq!(priority_first.pick_for_peer(1).unwrap().piece, 0);
}

#[test]
fn set_piece_priorities_clears_only_skipped_piece_state() {
    let mut picker = Picker::new(12, 4);
    picker.add_peer(1, &[true, false, false]);
    picker.add_peer(2, &[false, true, false]);
    picker.add_peer(3, &[false, false, true]);

    // Piece 0 holds an in-flight request, piece 1 a received mark, piece 2 a request.
    let p0 = picker.pick_for_peer(1).expect("piece 0 request");
    assert_eq!(p0.piece, 0);
    let p1 = picker.pick_for_peer(2).expect("piece 1 request");
    assert_eq!(p1.piece, 1);
    assert!(picker.take_block(2, &p1));
    picker.mark_block_received(&p1);
    let p2 = picker.pick_for_peer(3).expect("piece 2 request");
    assert_eq!(p2.piece, 2);

    picker.set_piece_priorities(&[
        FilePriority::Normal,
        FilePriority::Normal,
        FilePriority::Skip,
    ]);
    // Skipped piece 2 loses its in-flight request.
    assert_eq!(picker.in_flight_for(3), 0);
    assert_eq!(picker.pick_for_peer(3), None);
    // Non-skipped state is preserved: piece 0 stays in flight, piece 1 stays received.
    assert_eq!(picker.in_flight_for(1), 1);
    assert_eq!(picker.pick_for_peer(1), None);
    assert_eq!(picker.pick_for_peer(2), None);

    // Making piece 1 Skip resets its received mark; restoring it makes it pickable.
    picker.set_piece_priorities(&[
        FilePriority::Normal,
        FilePriority::Skip,
        FilePriority::Normal,
    ]);
    assert_eq!(picker.pick_for_peer(2), None);
    picker.set_piece_priorities(&[
        FilePriority::Normal,
        FilePriority::Normal,
        FilePriority::Normal,
    ]);
    assert_eq!(picker.pick_for_peer(2), Some(p1));
    // Piece 0's original in-flight request survived every priority update.
    assert_eq!(picker.in_flight_for(1), 1);
    assert_eq!(picker.pick_for_peer(1), None);
}

#[test]
fn piece_priority_map_handles_zero_piece_length_and_gaps() {
    // Pieces not covered by any file (the gap at piece 1) default to Normal.
    let files = [(0u64, 4u64), (8, 8)];
    assert_eq!(
        piece_priority_map(16, 4, &files, &[FilePriority::High, FilePriority::Low]),
        vec![
            FilePriority::High,
            FilePriority::Normal,
            FilePriority::Low,
            FilePriority::Low
        ]
    );
    // A zero-length file on a piece boundary does not contribute its priority.
    assert_eq!(
        piece_priority_map(
            8,
            4,
            &[(0, 4), (4, 0), (4, 4)],
            &[
                FilePriority::Normal,
                FilePriority::High,
                FilePriority::Low
            ]
        ),
        vec![FilePriority::Normal, FilePriority::Low]
    );
    // A file extending past total_length is clipped to the last piece.
    assert_eq!(
        piece_priority_map(8, 4, &[(4, 100)], &[FilePriority::High]),
        vec![FilePriority::Normal, FilePriority::High]
    );
    // Defensive: zero piece length returns empty instead of dividing by zero.
    assert!(
        piece_priority_map(16, 0, &files, &[FilePriority::High, FilePriority::Low]).is_empty()
    );
}

#[test]
fn stale_in_flight_request_is_evicted_and_repickable() {
    let mut picker = Picker::new(16, 16);
    picker.add_peer(1, &[true]);
    let block = picker.pick_for_peer(1).expect("requested block");
    assert_eq!(picker.in_flight_for(1), 1);

    // 年龄未超过 ttl：不清除。
    let now = std::time::Instant::now();
    assert_eq!(
        picker.expire_stale_requests(now, std::time::Duration::from_secs(60)),
        0
    );
    assert_eq!(picker.in_flight_for(1), 1);

    // 超过 ttl：清除 owner，块恢复可挑选；received_blocks 保持原样（此处为 false）。
    let future = now + std::time::Duration::from_secs(3600);
    assert_eq!(
        picker.expire_stale_requests(future, std::time::Duration::from_secs(1)),
        1
    );
    assert_eq!(picker.in_flight_for(1), 0);
    assert!(picker.block_requests[0].is_empty());
    assert!(!picker.received_blocks[0]);
    let repicked = picker
        .pick_for_peer(1)
        .expect("evicted block is repickable");
    assert_eq!(repicked, block);
    assert_eq!(picker.in_flight_for(1), 1);

    // received_blocks 标记在驱逐后保留，不被重置。
    let mut received = Picker::new(16, 16);
    received.add_peer(1, &[true]);
    let received_block = received.pick_for_peer(1).expect("requested block");
    received.mark_block_received(&received_block);
    assert!(received.received_blocks[0]);
    assert_eq!(
        received.expire_stale_requests(
            std::time::Instant::now() + std::time::Duration::from_secs(3600),
            std::time::Duration::from_secs(1)
        ),
        1
    );
    assert!(received.received_blocks[0]);
    assert_eq!(received.in_flight_for(1), 0);

    // 多 owner 场景：只驱逐陈旧请求，新鲜 owner 保留，计数同步且被驱逐者可重挑。
    let mut multi = Picker::new(16, 16);
    multi.add_peer(1, &[true]);
    multi.add_peer(2, &[true]);
    let shared = multi.pick_for_peer(1).expect("peer 1 request");
    // 白盒塞入一条更早发起的 peer 2 请求，模拟陈旧在途。
    multi.block_requests[0].push(super::InFlightRequest {
        peer: 2,
        started_at: std::time::Instant::now() - std::time::Duration::from_secs(100),
    });
    multi.in_flight_total += 1;
    *multi.in_flight_by_peer.entry(2).or_insert(0) += 1;
    assert_eq!(multi.in_flight_for(1), 1);
    assert_eq!(multi.in_flight_for(2), 1);
    assert_eq!(multi.in_flight_count(), 2);

    let cleared = multi.expire_stale_requests(
        std::time::Instant::now(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(cleared, 1);
    assert_eq!(multi.in_flight_for(2), 0);
    assert_eq!(multi.in_flight_for(1), 1);
    assert_eq!(multi.in_flight_count(), 1);
    assert_eq!(multi.block_requests[0].len(), 1);
    assert_eq!(multi.block_requests[0][0].peer, 1);

    let again = multi.pick_for_peer(2).expect("peer 2 repicks after expiry");
    assert_eq!(again, shared);
    assert_eq!(multi.in_flight_for(2), 1);
    assert_eq!(multi.in_flight_count(), 2);
}

#[test]
fn in_flight_for_matches_manual_count() {
    let mut picker = Picker::new(8 * 16, 16);
    picker.add_peer(1, &[true; 8]);
    picker.add_peer(2, &[true; 8]);
    picker.add_peer(3, &[true; 8]);

    let manual_for = |picker: &Picker, peer: u64| -> usize {
        picker
            .block_requests
            .iter()
            .map(|requests| {
                requests
                    .iter()
                    .filter(|request| request.peer == peer)
                    .count()
            })
            .sum()
    };
    let manual_total = |picker: &Picker| -> usize {
        picker.block_requests.iter().map(Vec::len).sum()
    };
    let assert_matches = |picker: &Picker| {
        for peer in [1u64, 2, 3, 4, 99] {
            assert_eq!(
                picker.in_flight_for(peer),
                manual_for(picker, peer),
                "peer {peer} count mismatch"
            );
        }
        assert_eq!(picker.in_flight_count(), manual_total(picker));
    };

    // peer 1 取走全部 8 个块；peer 2/3 在 endgame 重复请求同一批块。
    let mut first_blocks = Vec::new();
    while let Some(block) = picker.pick_for_peer(1) {
        first_blocks.push(block);
    }
    assert_eq!(first_blocks.len(), 8);
    assert_matches(&picker);

    for _ in 0..8 {
        assert!(picker.pick_for_peer(2).is_some());
    }
    assert_matches(&picker);

    for _ in 0..8 {
        assert!(picker.pick_for_peer(3).is_some());
    }
    assert_matches(&picker);
    assert_eq!(picker.in_flight_for(1), 8);
    assert_eq!(picker.in_flight_for(2), 8);
    assert_eq!(picker.in_flight_for(3), 8);
    assert_eq!(picker.in_flight_count(), 24);

    // take_block 增量扣减；重复 take 不重复扣减。
    let block = first_blocks[0];
    assert!(picker.take_block(1, &block));
    assert_matches(&picker);
    assert_eq!(picker.in_flight_for(1), 7);
    assert_eq!(picker.in_flight_count(), 23);
    assert!(!picker.take_block(1, &block));
    assert_matches(&picker);

    // cancel_peer 清空该 peer 全部请求并同步全局计数。
    picker.cancel_peer(2);
    assert_matches(&picker);
    assert_eq!(picker.in_flight_for(2), 0);
    assert_eq!(picker.in_flight_count(), 15);

    // mark_piece_owned 清空该分片所有 owner。
    picker.mark_piece_owned(block.piece);
    assert_matches(&picker);

    // discard_piece 同样同步计数。
    let other = first_blocks[1];
    picker.discard_piece(other.piece);
    assert_matches(&picker);

    // remove_peer 走 cancel 路径。
    picker.remove_peer(3);
    assert_matches(&picker);
    assert_eq!(picker.in_flight_for(3), 0);
}

#[test]
fn priority_map_oom_does_not_flip_skip_to_normal() {
    // 先把分片 1 设为 Skip（模拟用户选择性下载）。
    let mut picker = Picker::new(3 * 16, 16);
    picker.set_piece_priorities(&[
        FilePriority::Normal,
        FilePriority::Skip,
        FilePriority::High,
    ]);
    assert_eq!(picker.piece_priority(1), FilePriority::Skip);

    // 超大 piece_count 触发 try_reserve_exact 失败，映射函数降级为空 Vec（OOM）。
    let oom_map = piece_priority_map(u64::MAX, 1, &[], &[]);
    assert!(oom_map.is_empty());

    // 生产路径把该 map 直接交给 set_piece_priorities：fail-closed 下空映射不得
    // 覆盖既有优先级，Skip 不得被静默翻成 Normal。
    picker.set_piece_priorities(&oom_map);
    assert_eq!(picker.piece_priority(0), FilePriority::Normal);
    assert_eq!(picker.piece_priority(1), FilePriority::Skip);
    assert_eq!(picker.piece_priority(2), FilePriority::High);

    // 非空映射仍按既有语义覆盖（长度不足补 Normal）。
    picker.set_piece_priorities(&[FilePriority::Low]);
    assert_eq!(picker.piece_priority(0), FilePriority::Low);
    assert_eq!(picker.piece_priority(1), FilePriority::Normal);
    assert_eq!(picker.piece_priority(2), FilePriority::Normal);
}

