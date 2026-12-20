use super::*;

#[test]
fn incomplete_walk_defers_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let index = HashMap::from([
        ("seen.mp3".to_string(), (1, 0, 0)),
        ("offline/song.mp3".to_string(), (2, 0, 0)),
    ]);
    let seen = std::collections::HashSet::from(["seen.mp3".to_string()]);
    assert!(removals(&index, &seen, false).is_empty());
    assert_eq!(removals(&index, &seen, true), [2]);
    assert!(walk(dir.path()).1);
    assert!(!walk(&dir.path().join("missing")).1);
}

use crate::fixture;

fn write_wav(path: &Path, rate: u32, secs: f32) {
    let frames = (rate as f32 * secs) as usize;
    let mut data = Vec::new();
    for i in 0..frames {
        let v = ((i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 12000.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

#[test]
fn cue_sheet_expands_a_long_file_into_tracks() {
    let dir = std::env::temp_dir().join(format!("jukebox-cue-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let audio = dir.join("mix.wav");
    write_wav(&audio, 8000, 3.0);
    std::fs::write(
        dir.join("mix.cue"),
        r#"PERFORMER "DJ Test"
TITLE "The Mix"
REM GENRE "house"
FILE "./mix.wav" WAVE
  TRACK 01 AUDIO
    TITLE "One"
    PERFORMER "Artist A"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Two"
    INDEX 01 00:01:00
  TRACK 03 AUDIO
    TITLE "Three"
    INDEX 01 00:02:00
"#,
    )
    .unwrap();
    let art = ArtCache::new(dir.join("art"));
    let (base, recs) =
        expand_cue(&dir.join("mix.cue"), 10, 100, &art, &Mutex::default()).expect("cue expands");
    assert_eq!(base, audio.to_string_lossy());
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[0].title, "One");
    assert_eq!(recs[0].artist, "Artist A");
    assert_eq!(recs[0].album, "The Mix");
    assert_eq!(recs[0].genre, "House");
    assert_eq!(recs[0].duration_ms, 1000);
    assert_eq!(recs[1].duration_ms, 1000);
    assert_eq!(recs[2].duration_ms, 1000);
    assert!(recs[0].path.contains("#cue=1-0-1000"));
    assert_eq!(recs[1].track_no, Some(2));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn reads_tags_art_and_lyrics() {
    let p = fixture("tagged.flac");
    let dir = std::env::temp_dir().join(format!("jukebox-art-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let art = ArtCache::new(dir.clone());
    let r = read_track(&p, 0, 0, &art, &Mutex::default()).expect("readable");
    assert_eq!(r.title, "Test Title");
    assert_eq!(r.artist, "Test Artist");
    assert_eq!(r.album, "Test Album");
    assert_eq!(r.album_artist, "Test Album Artist");
    assert_eq!(r.genre, "Electronic");
    assert_eq!(r.year, Some(2021));
    assert_eq!(r.track_no, Some(3));
    assert!(
        (r.duration_ms - 3000).abs() < 20,
        "duration {}",
        r.duration_ms
    );
    assert!(r.has_lyrics);
    let (hash, colors) = r.art.expect("cover art");
    assert!(art.path_for(&hash).exists());
    assert!(colors.iter().all(|c| c.starts_with('#') && c.len() == 7));
    assert_eq!(
        lyrics(&r.path).as_deref().map(str::trim),
        Some("line one\nline two")
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn untagged_file_falls_back_and_finds_lrc() {
    let p = fixture("synced.flac");
    let art = ArtCache::new(std::env::temp_dir());
    let r = read_track(&p, 0, 0, &art, &Mutex::default()).unwrap();
    assert_eq!(r.title, "synced");
    assert_eq!(r.artist, "Unknown artist");
    assert_eq!(r.album, "fixtures"); // folder name
    assert!(r.has_lyrics, "sidecar .lrc not detected");
    assert!(lyrics(&r.path).unwrap().contains("[00:01.00]second"));
}

#[test]
fn genres_are_tidied() {
    assert_eq!(normalise_genre("(17)"), "Rock");
    assert_eq!(normalise_genre("Electronic/Dance"), "Electronic");
    assert_eq!(normalise_genre("house, vocal house"), "House");
    assert_eq!(normalise_genre("pop, pop dance"), "Pop");
    assert_eq!(normalise_genre("trance"), "Trance");
    assert_eq!(normalise_genre("TRANCE"), "Trance");
    assert_eq!(normalise_genre("UK GARAGE"), "UK Garage");
    assert_eq!(normalise_genre("R&B"), "R&B");
    assert_eq!(normalise_genre("dance-pop"), "Dance-Pop");
    assert_eq!(normalise_genre("Drum & Bass"), "Drum & Bass");
    assert_eq!(normalise_genre("00s House"), "00s House");
    assert_eq!(normalise_genre("  Electro "), "Electro");
    assert_eq!(normalise_genre(""), UNKNOWN_GENRE);
    assert_eq!(normalise_genre("Other"), UNKNOWN_GENRE);
    assert_eq!(normalise_genre("Unknown Genre"), UNKNOWN_GENRE);
    // idempotent: cleaning a clean value changes nothing
    for g in [
        "House",
        "UK Garage",
        "Dance-Pop",
        UNKNOWN_GENRE,
        "00s House",
        "R&B",
    ] {
        assert_eq!(normalise_genre(g), g);
    }
}

#[test]
fn damaged_covers_are_detected() {
    use image::{DynamicImage, Rgb, RgbImage};
    let mut cut = RgbImage::from_pixel(100, 100, Rgb([128, 128, 128]));
    for x in 0..100 {
        for y in 0..10 {
            cut.put_pixel(x, y, Rgb([30, 60, 200]));
        }
    }
    assert!(crate::art::looks_truncated(&DynamicImage::ImageRgb8(cut)));
    let mut fine = RgbImage::from_pixel(100, 100, Rgb([128, 128, 128]));
    fine.put_pixel(50, 95, Rgb([255, 0, 0]));
    for x in 0..100 {
        fine.put_pixel(x, 90, Rgb([20, 20, 20]));
    }
    assert!(!crate::art::looks_truncated(&DynamicImage::ImageRgb8(fine)));
}

#[test]
fn untagged_file_names_are_split() {
    let c = |s: &str| split_stem(s);
    assert_eq!(
        c("Swedish House Mafia feat Tinie Tempah - Miami 2 Ibiza (Instrumental)"),
        (
            Some("Swedish House Mafia feat Tinie Tempah".into()),
            "Miami 2 Ibiza (Instrumental)".into()
        )
    );
    assert_eq!(
        c("01 - Daft Punk - One More Time"),
        (Some("Daft Punk".into()), "One More Time".into())
    );
    assert_eq!(c("07. Teardrop"), (None, "Teardrop".into()));
    assert_eq!(
        c("2 Unlimited - No Limit"),
        (Some("2 Unlimited".into()), "No Limit".into())
    );
    assert_eq!(
        c("50 Cent - In Da Club"),
        (Some("50 Cent".into()), "In Da Club".into())
    );
    assert_eq!(
        c("808 State - Pacific"),
        (Some("808 State".into()), "Pacific".into())
    );
    assert_eq!(
        c("Moby_-_Porcelain"),
        (Some("Moby".into()), "Porcelain".into())
    );
    assert_eq!(c("1999"), (None, "1999".into()));
    assert_eq!(c("Song-Title"), (None, "Song-Title".into()));
    assert_eq!(
        c("Alexandra Stan - Get Back Asap (Extended Mix) - 5A - 128"),
        (
            Some("Alexandra Stan".into()),
            "Get Back Asap (Extended Mix)".into()
        )
    );
    assert_eq!(
        c("Edward Maya - Stereo Love - 12A - 127"),
        (Some("Edward Maya".into()), "Stereo Love".into())
    );
    assert_eq!(
        c("Artist - Title - F#m - 124"),
        (Some("Artist".into()), "Title".into())
    );
    // A numeric title is kept when it's all that's left.
    assert_eq!(
        c("Taylor Swift - 22"),
        (Some("Taylor Swift".into()), "22".into())
    );
}
