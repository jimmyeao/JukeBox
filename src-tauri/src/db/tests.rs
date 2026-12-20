use super::*;

fn rec(path: &str, title: &str) -> TrackRecord {
    TrackRecord {
        path: path.into(),
        mtime: 0,
        size: 0,
        title: title.into(),
        artist: "Artist".into(),
        album_artist: "Artist".into(),
        album: "Album".into(),
        genre: "Pop".into(),
        year: None,
        track_no: None,
        disc_no: None,
        duration_ms: 1000,
        has_lyrics: false,
        is_video: false,
        art: None,
        server_path: None,
        tempo_tag: None,
    }
}

#[test]
fn analysis_follows_file_identity() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("music").unwrap();
    let v = crate::analysis::VERSION;
    let json=serde_json::json!({"version":v,"bpm":125,"confidence":3,"beats":[],"downbeats":[],"sections":[]}).to_string();
    db.write_batch(src, &[rec("a.mp3", "A")], &[]).unwrap();
    let a = db
        .analysis_file(db.track_by_path("a.mp3").unwrap())
        .unwrap();
    assert!(db.save_analysis(&a, v, &json).unwrap());
    assert_eq!(db.tempos_to_save(&[], 10).len(), 1);
    db.write_batch(
        src,
        &[TrackRecord {
            mtime: 9,
            ..rec("a.mp3", "A")
        }],
        &[],
    )
    .unwrap();
    assert!(!db.save_analysis(&a, v, &json).unwrap());
    assert_eq!(db.analysis(a.id, v), None);
    assert!(db.analysed_bpms().is_empty());
    let changed = db.analysis_file(a.id).unwrap();
    assert!(db.save_analysis(&changed, v, &json).unwrap());
    db.write_batch(src, &[rec("b.mp3", "B")], &[a.id]).unwrap();
    assert_ne!(db.track_by_path("b.mp3"), Some(a.id));
    assert!(db.tempos_to_save(&[], 10).is_empty());
    assert_eq!(
        db.c()
            .query_row("SELECT COUNT(*) FROM analysis", [], |r| r
                .get::<_, usize>(0))
            .unwrap(),
        0
    );
}

#[test]
fn upgrade_preserves_library_and_discards_legacy_grids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    let db = Db::open(&path).unwrap();
    let src = db.add_source("music").unwrap();
    db.write_batch(src, &[rec("a.mp3", "A")], &[]).unwrap();
    let id = db.track_by_path("a.mp3").unwrap();
    db.mark_played(id).unwrap();
    db.add_to_playlist(db.create_playlist("Favorites").unwrap(), &[id])
        .unwrap();
    db.c().execute_batch("PRAGMA user_version=0; DROP INDEX playlist_by_path;
      DROP TABLE analysis; CREATE TABLE analysis(track_id INTEGER PRIMARY KEY); INSERT INTO analysis VALUES(1);").unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    assert_eq!(db.tracks().unwrap()[0].play_count, 1);
    assert_eq!(db.playlists().unwrap()[0].track_ids, vec![id]);
    assert!(
        !db.c()
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert_eq!(db.analysis(id, crate::analysis::VERSION), None);
}

#[test]
fn phone_and_auto_dj_only_offer_available_listed_tracks() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("music").unwrap();
    db.write_batch(src, &[rec("a.mp3", "Same"), rec("a.flac", "Same")], &[])
        .unwrap();
    db.mark_duplicates().unwrap();
    let shown = db.track_by_path("a.flac").unwrap();
    assert_eq!(
        db.search("Same", 20)
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![shown]
    );
    assert_eq!(db.suggest(10).unwrap().len(), 1);
    db.set_source_offline(src, true).unwrap();
    assert!(db.suggest(10).unwrap().is_empty());
    assert!(db.search("Same", 10).unwrap().is_empty());
    for genre in [Some("Pop"), None] {
        assert!(db.random_tracks(genre, &[], 10).unwrap().is_empty());
        assert_eq!(db.random_track(genre, &[]).unwrap(), None);
    }
}

#[test]
fn folders_list_one_level_with_counts() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source(r"Z:\Music").unwrap();
    let recs = [
        rec(r"Z:\Music\loose.mp3", "Loose"),
        rec(r"Z:\Music\Abba\Gold\01.mp3", "G1"),
        rec(r"Z:\Music\Abba\Gold\02.mp3", "G2"),
        rec(r"Z:\Music\Abba\live.mp3", "Live"),
        rec(r"Z:\Music\Mix\set.flac#cue=2-1000-2000", "Cue2"),
        rec(r"Z:\Music\Mix\set.flac#cue=1-0-1000", "Cue1"),
        rec(r"Z:\Musical\other.mp3", "Other"),
    ];
    db.write_batch(src, &recs, &[]).unwrap();
    let title = |id: i64| {
        db.tracks()
            .unwrap()
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .title
    };

    let top = db.browse_folder(r"Z:\Music\").unwrap();
    let names: Vec<_> = top
        .folders
        .iter()
        .map(|f| (f.name.as_str(), f.count))
        .collect();
    assert_eq!(names, vec![("Abba", 3), ("Mix", 2)]);
    assert_eq!(
        top.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(),
        vec!["Loose"]
    );
    assert_eq!(
        top.all_ids.len(),
        6,
        "a sibling folder with the same prefix is not inside"
    );

    let abba = db.browse_folder(&top.folders[0].path).unwrap();
    assert_eq!(abba.folders[0].name, "Gold");
    assert_eq!(
        abba.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(),
        vec!["Live"]
    );

    let mix = db.browse_folder(r"Z:\Music\Mix").unwrap();
    assert!(mix.folders.is_empty());
    assert_eq!(
        mix.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(),
        vec!["Cue1", "Cue2"]
    );
}

#[test]
fn tempos_saved_in_files_count_as_measured() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("C:/music").unwrap();
    let v = crate::analysis::VERSION;
    let mut tagged = rec("C:/music/tagged.mp3", "Tagged");
    tagged.tempo_tag = Some(format!("128.00 c4.00 v{v}"));
    let mut old = rec("C:/music/old.mp3", "Old");
    old.tempo_tag = Some(format!("90.00 c4.00 v{}", v + 1)); // another version: not trusted
    let plain = rec("C:/music/plain.flac", "Plain");
    let cue = rec("C:/music/set.flac#cue=1-0-1000", "Cue");
    db.write_batch(src, &[tagged, old, plain, cue], &[])
        .unwrap();
    let id = |t: &str| {
        db.tracks()
            .unwrap()
            .into_iter()
            .find(|x| x.title == t)
            .unwrap()
            .id
    };

    assert_eq!(
        db.tempo(id("Tagged")),
        Some(crate::mix::Tempo {
            bpm: 128.0,
            confidence: 4.0
        })
    );
    assert_eq!(db.tempo(id("Old")), None);
    let (todo, _) = db.unanalysed_tracks(&[], 10);
    assert!(
        !todo.contains(&id("Tagged")),
        "a saved tempo needn't be measured"
    );
    assert!(todo.contains(&id("Old")) && todo.contains(&id("Plain")));
    assert_eq!(db.analysed_bpms().get(&id("Tagged")), Some(&Some(128.0)));

    // A file the tag came from is already done; a measured one is next.
    let a = crate::analysis::Analysis {
        version: v,
        bpm: 125.0,
        confidence: 3.0,
        beats: vec![],
        downbeats: vec![],
        sections: vec![],
    };
    for t in ["Tagged", "Plain", "Cue"] {
        db.save_analysis(
            &db.analysis_file(id(t)).unwrap(),
            v,
            &serde_json::to_string(&a).unwrap(),
        )
        .unwrap();
    }
    let next: Vec<i64> = db
        .tempos_to_save(&[], 10)
        .into_iter()
        .map(|(file, _)| file.id)
        .collect();
    assert_eq!(
        next,
        vec![id("Plain")],
        "not the tagged file, not a cue track"
    );
    db.saved_tempo(
        &db.analysis_file(id("Plain")).unwrap(),
        &format!("125.00 c3.00 v{v}"),
        v as i64,
        0,
        0,
    );
    assert!(db.tempos_to_save(&[], 10).is_empty());
    // A rescan of the unchanged file keeps it done.
    let mut plain = rec("C:/music/plain.flac", "Plain");
    plain.tempo_tag = Some(format!("125.00 c3.00 v{v}"));
    db.write_batch(src, &[plain], &[]).unwrap();
    assert!(db.tempos_to_save(&[], 10).is_empty());
}

#[test]
fn copies_of_an_album_list_the_best_one() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let nas = db.add_source(r"\\nas\music").unwrap();
    let plex = db.add_source("plex://server/library/sections/1").unwrap();
    let local = db.add_source(r"C:\Music").unwrap();
    let song = |path: &str, title: &str, ms: i64| {
        let mut r = rec(path, title);
        r.duration_ms = ms;
        r
    };
    db.write_batch(
        plex,
        &[
            song("plex://server/library/parts/1/file.mp3", "El Niño", 236_500),
            song("plex://server/library/parts/2/file.mp3", "Other", 200_000),
        ],
        &[],
    )
    .unwrap();
    db.write_batch(
        nas,
        &[song(r"\\nas\music\a\01 El Niño.mp3", "El Niño", 236_300)],
        &[],
    )
    .unwrap();
    // A different edit (well over 2 s longer) stays as its own song.
    db.write_batch(
        local,
        &[song(
            r"C:\Music\a\El Niño (Extended).mp3",
            "El Niño",
            300_000,
        )],
        &[],
    )
    .unwrap();
    db.prune_albums().unwrap();
    let listed: Vec<(String, f64)> = db
        .tracks()
        .unwrap()
        .into_iter()
        .map(|t| (t.title, t.duration))
        .collect();
    assert_eq!(listed.len(), 3, "{listed:?}");
    let id_of = |p: &str| {
        db.c()
            .query_row("SELECT id FROM tracks WHERE path = ?1", [p], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let shown: Vec<i64> = db.tracks().unwrap().into_iter().map(|t| t.id).collect();
    assert!(
        shown.contains(&id_of(r"\\nas\music\a\01 El Niño.mp3")),
        "the NAS copy beats Plex"
    );
    assert!(!shown.contains(&id_of("plex://server/library/parts/1/file.mp3")));
    assert_eq!(
        db.albums()
            .unwrap()
            .iter()
            .map(|a| a.track_count)
            .sum::<i64>(),
        3
    );
    // The NAS switched off: the Plex copy stands in, and steps back when it returns.
    let plex_copy = id_of("plex://server/library/parts/1/file.mp3");
    assert!(db.set_source_offline(nas, true).unwrap());
    db.mark_duplicates().unwrap();
    assert!(db.tracks().unwrap().iter().any(|t| t.id == plex_copy));
    db.set_source_offline(nas, false).unwrap();
    db.mark_duplicates().unwrap();
    assert!(!db.tracks().unwrap().iter().any(|t| t.id == plex_copy));
    // Losing the NAS brings the Plex copy back.
    db.remove_source(nas).unwrap();
    let shown: Vec<i64> = db.tracks().unwrap().into_iter().map(|t| t.id).collect();
    assert!(shown.contains(&id_of("plex://server/library/parts/1/file.mp3")));
}

#[test]
fn auto_dj_skips_copies_of_songs_it_avoids() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("C:/music").unwrap();
    db.write_batch(
        src,
        &[
            rec("C:/music/00s/adagio.mp3", "Adagio"),
            rec("C:/music/Trance/adagio.mp3", "adagio"),
            rec("C:/music/b.mp3", "Other"),
        ],
        &[],
    )
    .unwrap();
    let id = |p: &str| {
        db.tracks()
            .unwrap()
            .into_iter()
            .find(|t| t.title == p)
            .unwrap()
            .id
    };
    let playing = id("Adagio");
    for _ in 0..20 {
        assert_eq!(
            db.random_track(None, &[playing]).unwrap(),
            Some(id("Other"))
        );
        assert_eq!(
            db.random_tracks(None, &[playing], 5).unwrap(),
            vec![id("Other")]
        );
    }
}

#[test]
fn loudness_survives_rescans_until_the_file_changes() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("C:/music").unwrap();
    db.write_batch(src, &[rec("C:/music/a.mp3", "A")], &[])
        .unwrap();
    let id = db.tracks().unwrap()[0].id;
    assert_eq!(db.loudness(id), None);
    db.set_loudness(id, -9.5, 0.98);
    db.write_batch(src, &[rec("C:/music/a.mp3", "A")], &[])
        .unwrap();
    assert_eq!(db.loudness(id), Some((-9.5, 0.98)), "same file: kept");
    let changed = TrackRecord {
        mtime: 5,
        ..rec("C:/music/a.mp3", "A")
    };
    db.write_batch(src, &[changed], &[]).unwrap();
    assert_eq!(db.loudness(id), None, "file changed: measured again");
}

#[test]
fn plex_songs_browse_by_their_folders_on_the_server() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let source = "plex://abc/3";
    let src = db.add_source(source).unwrap();
    let on = |key: &str, file: &str, title: &str| TrackRecord {
        server_path: Some(file.into()),
        ..rec(&format!("plex://abc/library/parts/{key}/file.flac"), title)
    };
    let recs = [
        on("1", r"D:\Media\Music\Abba\Gold\01.flac", "G1"),
        on("2", r"D:\Media\Music\Abba\Gold\02.flac", "G2"),
        on("3", r"D:\Media\Music\Abba\live.flac", "Live"),
        on("4", r"D:\Media\Music\Moby\Play\01.flac", "P1"),
    ];
    db.write_batch(src, &recs, &[]).unwrap();
    let title = |id: i64| {
        db.tracks()
            .unwrap()
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .title
    };

    let top = db.browse_folder(&format!("{source}::")).unwrap();
    let names: Vec<_> = top
        .folders
        .iter()
        .map(|f| (f.name.as_str(), f.count))
        .collect();
    assert_eq!(
        names,
        vec![("Abba", 3), ("Moby", 1)],
        "starts below the folder every file shares"
    );
    assert!(top.track_ids.is_empty());
    assert_eq!(top.all_ids.len(), 4);

    let abba = db.browse_folder(&top.folders[0].path).unwrap();
    assert_eq!(top.folders[0].path, "plex://abc/3::Abba");
    assert_eq!(
        abba.folders
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Gold"]
    );
    assert_eq!(
        abba.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(),
        vec!["Live"]
    );

    let gold = db.browse_folder(&abba.folders[0].path).unwrap();
    assert_eq!(
        gold.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(),
        vec!["G1", "G2"]
    );
}

#[test]
fn playlists_keep_songs_through_rescans_and_outages() {
    let db = Db::open(Path::new(":memory:")).unwrap();
    let src = db.add_source("C:/music").unwrap();
    let recs = [
        rec("C:/music/a.mp3", "A"),
        rec("C:/music/b.mp3", "B"),
        rec("C:/music/c.mp3", "C"),
    ];
    db.write_batch(src, &recs, &[]).unwrap();
    let id_of = |t: &str| {
        db.tracks()
            .unwrap()
            .into_iter()
            .find(|x| x.title == t)
            .unwrap()
            .id
    };
    let (a, b, c) = (id_of("A"), id_of("B"), id_of("C"));

    let pl = db.create_playlist("Party").unwrap();
    assert_eq!(
        db.add_to_playlist(pl, &[a, b, a]).unwrap(),
        2,
        "duplicates are skipped"
    );
    assert_eq!(db.add_to_playlist(pl, &[c]).unwrap(), 1);
    assert_eq!(db.playlists().unwrap()[0].track_ids, vec![a, b, c]);

    // B goes offline: hidden, not forgotten; reordering keeps it.
    db.write_batch(src, &[], &[b]).unwrap();
    let l = &db.playlists().unwrap()[0];
    assert_eq!((l.track_ids.clone(), l.missing), (vec![a, c], 1));
    db.set_playlist(pl, &[c, a]).unwrap();

    // B comes back under a new id and reappears.
    db.write_batch(src, &[rec("C:/music/b.mp3", "B")], &[])
        .unwrap();
    let b2 = id_of("B");
    assert_ne!(b, b2);
    let l = &db.playlists().unwrap()[0];
    assert_eq!((l.track_ids.clone(), l.missing), (vec![c, a, b2], 0));

    db.set_playlist(pl, &[a]).unwrap();
    assert_eq!(db.playlists().unwrap()[0].track_ids, vec![a]);
    assert_eq!(db.track_by_path("c:/MUSIC/c.mp3"), Some(c));
    db.delete_playlist(pl).unwrap();
    assert!(db.playlists().unwrap().is_empty());
}

#[test]
fn snapshot_includes_only_new_tracks_and_their_updated_albums() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("library.db")).unwrap();
    let src = db.add_source("music").unwrap();
    db.write_batch(src, &[rec("a.mp3", "A")], &[]).unwrap();
    let (_, initial) = db.snapshot(None).unwrap();
    let last = initial[0].id;
    assert!(db.snapshot(Some(last)).unwrap().1.is_empty());
    db.write_batch(src, &[rec("b.mp3", "B")], &[]).unwrap();
    let (albums, new) = db.snapshot(Some(last)).unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].title, "B");
    assert_eq!(albums[0].track_count, 2);
    assert_eq!(db.snapshot(None).unwrap().1.len(), 2);
}
