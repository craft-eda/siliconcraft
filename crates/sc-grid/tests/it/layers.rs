//! The tracks of a layer without track patterns, from its pitch and offset. The layers and
//! shapes of a whole design are tested end to end in `sc-app` (`place_congestion`).

use sc_grid::capacity::{TrackPattern, track_positions};
use sc_grid::layers::pitch_pattern;

#[test]
fn pitch_tracks_start_at_the_first_offset_multiple_in_the_span() {
    // Offset 340, pitch 680 over 0..10880: 340, 1020, ..., 10540.
    let p = pitch_pattern(0, 10_880, 680, 340);
    assert_eq!(
        p,
        TrackPattern {
            start: 340,
            count: 16,
            step: 680
        }
    );
    // A span that starts on a track keeps it; one that starts past it takes the next.
    assert_eq!(pitch_pattern(1020, 2000, 680, 340).start, 1020);
    assert_eq!(pitch_pattern(1021, 2000, 680, 340).start, 1700);
    // An offset beyond the start, and a negative span.
    assert_eq!(pitch_pattern(0, 1000, 100, 950).start, 50);
    assert_eq!(pitch_pattern(-500, 500, 300, 0).start, -300);
    // The upper end is inside.
    let t = track_positions(0, 1000, &[pitch_pattern(0, 1000, 250, 0)]).unwrap();
    assert_eq!(t, [0, 250, 500, 750, 1000]);
    // A span shorter than the distance to the next track has none.
    assert_eq!(pitch_pattern(1021, 1600, 680, 340).count, 0);
}
