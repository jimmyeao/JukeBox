use super::*;

/// What saving a tempo would do to a sample of real files, without
/// writing anything (opened read-only): JB_DB=library.db JB_N=300.
#[test]
#[ignore]
fn trial_on_library_sample() {
    let db = rusqlite::Connection::open(std::env::var("JB_DB").expect("JB_DB")).unwrap();
    let n: usize = std::env::var("JB_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let paths: Vec<String> = db
        .prepare(&format!("SELECT path FROM tracks WHERE path NOT LIKE 'plex%' AND path NOT LIKE '%#cue=%' AND (lower(path) LIKE '%.mp3' OR lower(path) LIKE '%.flac') ORDER BY RANDOM() LIMIT {n}"))
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .filter_map(|x| x.ok())
        .collect();
    let mut tally: std::collections::BTreeMap<String, usize> = Default::default();
    let t = std::time::Instant::now();
    for p in &paths {
        let k = match trial(Path::new(p), 126.8234, 5.25, 3, Some(126.8234)) {
            Ok(o) => format!("{o:?}"),
            Err(e) => {
                let m = format!("{e:#}");
                format!(
                    "skipped: {}",
                    m.split(": ")
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(": ")
                        .chars()
                        .take(70)
                        .collect::<String>()
                )
            }
        };
        *tally.entry(k).or_default() += 1;
    }
    println!("{} files in {} s", paths.len(), t.elapsed().as_secs());
    for (k, v) in tally {
        println!("{v:5}  {k}");
    }
}

#[test]
fn refuses_changed_files_and_preserves_unrelated_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.mp3");
    let existing = dir.path().join("test.mp3.jukebox-tmp");
    std::fs::write(&existing, b"keep").unwrap();
    std::fs::write(&file, b"old").unwrap();
    let stamp = crate::library::file_stamp(&file).unwrap();
    let modified = file.metadata().unwrap().modified().unwrap();
    let mut ov = Overlay::new(File::open(&file).unwrap()).unwrap();
    ov.write_all(b"longer").unwrap();
    std::fs::write(&file, b"newer").unwrap();
    assert!(ov.commit(&file, stamp, modified).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"newer");
    assert_eq!(std::fs::read(existing).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}
#[test]
fn entry_round_trips() {
    let s = format(126.8234, 5.2476, 3);
    assert_eq!(s, "126.82 c5.25 v3");
    assert_eq!(parse(&s), Some((126.82, 5.25, 3)));
    assert_eq!(parse("128"), None);
}

#[test]
fn only_mp3_and_flac_files_are_written() {
    assert!(writable(r"\\nas\music\a.MP3"));
    assert!(writable("C:/m/b.flac"));
    assert!(!writable("C:/m/c.m4a"));
    assert!(!writable("C:/m/set.flac#cue=1-0-1000"));
    assert!(!writable("plex://abc/library/parts/1/file.mp3"));
}

/// Run on copies of real files: JB_FILE="a.mp3|b.flac" (they're copied to
/// a scratch folder first; the originals are never touched).
#[test]
#[ignore]
fn real_files_keep_their_audio_and_tags() {
    let dir = std::env::temp_dir().join("jukebox-tempo-tag-test");
    let _ = std::fs::create_dir_all(&dir);
    for src in std::env::var("JB_FILE").expect("JB_FILE").split('|') {
        let src = Path::new(src);
        let copy = dir.join(src.file_name().unwrap());
        std::fs::copy(src, &copy).unwrap();
        let before = std::fs::read(&copy).unwrap();
        let t = std::time::Instant::now();
        let wrote = write(
            &copy,
            crate::library::file_stamp(&copy).unwrap(),
            126.8234,
            5.25,
            3,
            Some(126.8234),
        );
        let after = std::fs::read(&copy).unwrap();
        println!(
            "{}: {:?} in {} ms, {} -> {} bytes, {} bytes differ{}",
            src.display(),
            wrote.as_ref().map_err(|e| format!("{e:#}")),
            t.elapsed().as_millis(),
            before.len(),
            after.len(),
            before.iter().zip(&after).filter(|(a, b)| a != b).count(),
            if std::fs::read_dir(&dir).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".jukebox-tmp"))
            {
                " (temp file left!)"
            } else {
                ""
            }
        );
        if wrote.is_ok() {
            // Written again: nothing to do.
            assert_eq!(
                write(
                    &copy,
                    crate::library::file_stamp(&copy).unwrap(),
                    126.8234,
                    5.25,
                    3,
                    Some(126.8234)
                )
                .unwrap(),
                None
            );
            let tagged = lofty::read_from_path(&copy).unwrap();
            let tag = lofty::file::TaggedFileExt::primary_tag(&tagged).unwrap();
            println!(
                "  reads back: {:?} = {:?}",
                KEY,
                tag.get_string(&lofty::tag::ItemKey::Unknown(KEY.into()))
            );
        }
    }
}

#[test]
fn tags_round_trip_on_fixture_copies() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["whole.mp3", "tagged.flac", "a.flac"] {
        let copy = dir.path().join(name);
        std::fs::copy(crate::fixture(name), &copy).unwrap();
        let apply = || {
            write(
                &copy,
                crate::library::file_stamp(&copy).unwrap(),
                126.8234,
                5.25,
                3,
                Some(126.8234),
            )
            .unwrap()
        };
        assert!(apply().is_some());
        assert_eq!(apply(), None);
        let file = lofty::read_from_path(&copy).unwrap();
        assert_eq!(
            lofty::file::TaggedFileExt::primary_tag(&file)
                .unwrap()
                .get_string(&lofty::tag::ItemKey::Unknown(KEY.into())),
            Some("126.82 c5.25 v3")
        );
    }
}
