use andthen_core::palette::palette;

#[test]
fn transparent_pixels_are_ignored_and_nonzero_alpha_is_not_a_weight() {
    let row = [
        [255, 0, 0, 1],
        [255, 0, 0, 2],
        [0, 0, 255, 255],
        [0, 255, 0, 0],
        [0, 255, 0, 0],
        [0, 255, 0, 0],
    ];
    let colors = palette(&[&row], 6, || false);
    assert_eq!(colors.len(), 2);
    assert_eq!(colors[0].red, 1.0);
    assert_eq!(colors[1].blue, 1.0);
    assert!(palette(&[&row[3..]], 6, || false).is_empty());
}

#[test]
fn colliding_runs_and_equal_rows_retain_their_weight() {
    let line: Vec<_> = (0..259)
        .map(|i| [if i % 2 == 0 { 0 } else { 233 }, 0, 0, 255])
        .collect();
    let rows = vec![line.as_slice(); 128];
    let colors = palette(&rows, 6, || false);
    assert_eq!(colors.len(), 2);
    assert_eq!(colors[0].red, 0.0);
    assert_eq!((palette(&rows, 1, || false)[0].red * 255.0).round(), 116.0);
    assert!(palette(&rows, 6, || true).is_empty());
}

#[test]
fn sparse_coverage_and_photo_sampling_are_deterministic() {
    let mut row = vec![[0, 0, 0, 0]; 100_000];
    for (i, pixel) in row.iter_mut().take(100).enumerate() {
        *pixel = [i as u8, (i * 3) as u8, 255, 127];
    }
    let sparse = palette(&[&row], 6, || false);
    assert_eq!(sparse.len(), 6);
    assert!(sparse.iter().all(|c| c.blue == 1.0));
    for (i, pixel) in row.iter_mut().enumerate() {
        *pixel = [i as u8, (i / 7) as u8, (i / 19) as u8, 255];
    }
    let photo = palette(&[&row], 6, || false);
    assert_eq!(photo.len(), 6);
    assert_eq!(photo, palette(&[&row], 6, || false));
}
