use andthen_core::volume::*;

#[test]
fn v1_format_tags_keep_their_original_precedence() {
    let samples: &[(&[u8], &str)] = &[
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF8ftypWEBP", "image/gif"),
        (b"1234ftypWEBP", "image/heif"),
        (b"12345678WEBP", "image/webp"),
        (b"II*\0", "image/tiff"),
        (b"MM\0*", "image/tiff"),
        (b"\x89PNG", "application/octet-stream"),
        (b"", "application/octet-stream"),
    ];
    for (bytes, tag) in samples {
        assert_eq!(media_type(bytes).to_bytes(), tag.as_bytes());
    }
}

#[test]
fn v1_parts_avoid_empty_trailers_and_keep_the_last_byte() {
    assert_eq!(CHUNK_SIZE, 4 * 1024 * 1024);
    assert_eq!(chunk_range(0, 0), None);
    assert_eq!(chunk_range(CHUNK_SIZE, 0), Some(0..CHUNK_SIZE));
    assert_eq!(chunk_range(CHUNK_SIZE, 1), None);
    let end = CHUNK_SIZE * 3 + 1;
    assert_eq!(chunk_range(end, 3), Some(end - 1..end));
    assert_eq!(chunk_range(end, usize::MAX), None);
}

#[test]
fn only_complete_ordered_blobs_match_the_original_lowercase_digest() {
    let abc = b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let mut check = ImageVerifier::new(3);
    assert!(check.push(0, b"ab"));
    assert!(!check.matches(abc));
    assert!(check.push(1, b"c"));
    assert!(check.matches(abc));
    assert!(!check.matches(&abc.to_ascii_uppercase()));
    assert!(!check.matches(&abc[..63]));
    assert!(!check.push(2, b"d"));
    assert!(!check.matches(abc));

    let mut corrupt = ImageVerifier::new(3);
    assert!(corrupt.push(0, b"abd"));
    assert!(!corrupt.matches(abc));

    for (part, data) in [(0, &b""[..]), (1, b"a"), (-1, b"a"), (0, b"abcd")] {
        let mut check = ImageVerifier::new(3);
        assert!(!check.push(part, data));
        assert!(!check.push(0, b"abc"));
    }
    let huge = vec![0u8; CHUNK_SIZE + 1];
    assert!(!ImageVerifier::new(huge.len() as i64).push(0, &huge));
}

#[test]
fn roll_only_nonempty_volumes_and_count_reusable_pages() {
    assert_eq!(estimated_bytes(4087), 4087 + 8 + 4096);
    assert_eq!(estimated_bytes(4088), 4088 + 16 + 4096);
    assert!(!should_roll(0, 12, 0, 100, 90));
    assert!(!should_roll(1, 80, 20, 30, 90));
    assert!(should_roll(1, 80, 20, 31, 90));
    assert!(should_roll(1, i64::MAX, 0, 1, i64::MAX));
}

#[test]
fn only_a_reserved_open_catalog_accepts_the_next_sealed_revision() {
    assert!(version_matches(3, true, 3, true, false));
    assert!(version_matches(4, true, 3, false, true));
    assert!(!version_matches(4, true, 3, false, false));
    assert!(!version_matches(4, false, 3, true, true));
    assert!(!version_matches(5, true, 3, false, true));
    assert!(!version_matches(i64::MIN, true, i64::MAX, false, true));
}

#[test]
fn new_limits_do_not_retroactively_resize_open_volumes() {
    let active = Some(Capacity {
        count: 1,
        bytes: 80,
        reusable: 20,
        target: 100,
    });
    assert_eq!(
        placement(active, 40, 35, 10),
        Placement {
            seal_current: false,
            create: false,
            seal_written: false
        }
    );
    assert_eq!(
        placement(active, 41, 35, 10),
        Placement {
            seal_current: true,
            create: true,
            seal_written: true
        }
    );
    assert_eq!(
        placement(None, 41, 35, 35),
        Placement {
            seal_current: false,
            create: true,
            seal_written: false
        }
    );
}
