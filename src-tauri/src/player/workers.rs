use super::*;

impl Player {
    /// Save measured tempos into the music files (see tempo_tag.rs), so
    /// other JukeBox copies and DJ apps needn't measure them. Only while
    /// nothing is playing and no library scan is running (a file that must
    /// grow is copied whole, which a party on Wi-Fi can do without), and
    /// never a song that's playing or queued.
    pub(super) fn tempo_save(w: Weak<Self>) {
        let mut later: HashSet<i64> = HashSet::new();
        let v = crate::analysis::VERSION;
        loop {
            std::thread::sleep(Duration::from_secs(10));
            let Some(p) = w.upgrade() else { return };
            let Some(e) = &p.engine else { return };
            let busy = |p: &Player| {
                let st = p.lock();
                !st.save_tempo
                    || st.scanning
                    || p.out.playing()
                    || (!e.paused() && e.status().current.is_some())
            };
            if busy(&p) {
                continue;
            }
            let skip: Vec<i64> = later.iter().copied().collect();
            let todo = p.db.tempos_to_save(&skip, 20);
            for (track, tempo) in todo {
                let (id, path) = (track.id, &track.path);
                if busy(&p) {
                    break;
                }
                let in_use = {
                    let s = e.status();
                    let st = p.lock();
                    s.current == Some(id)
                        || s.upcoming.iter().any(|t| t.id == id)
                        || st.queue.iter().any(|q| q.id == id)
                };
                if in_use || !crate::tempo_tag::writable(path) {
                    later.insert(id);
                    continue;
                }
                let standard =
                    crate::mix::sort_bpm(&tempo).map(|_| crate::tempo_tag::dj_bpm(tempo.bpm));
                if p.db.analysis_file(id).as_ref() != Some(&track) {
                    continue;
                }
                let file = std::path::Path::new(path);
                match crate::tempo_tag::write(
                    file,
                    (track.mtime, track.size),
                    tempo.bpm,
                    tempo.confidence,
                    v,
                    standard,
                ) {
                    Ok(stamp) => {
                        let (mtime, size) = stamp
                            .or_else(|| crate::library::file_stamp(file))
                            .unwrap_or((0, 0));
                        p.db.saved_tempo(
                            &track,
                            &crate::tempo_tag::format(tempo.bpm, tempo.confidence, v),
                            v as i64,
                            mtime,
                            size,
                        );
                    }
                    Err(err) => {
                        // Retry transient I/O errors on a later run. Only a typed
                        // validation failure may suppress writes across restarts.
                        let lasting = err.is::<crate::tempo_tag::UnsafeEdit>();
                        log::warn!("tempo not saved track={id} path={path:?} error={err:#}");
                        if lasting {
                            p.db.saved_tempo_failed(&track, v as i64);
                        } else {
                            later.insert(id);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }

    /// Saving tempos into music files on or off.
    pub fn set_save_tempo(&self, on: bool) {
        self.lock().save_tempo = on;
        self.db
            .set_setting("save_tempo", if on { "1" } else { "0" });
    }

    /// Loudness levelling: give the engine the gain of the song playing and
    /// the next few queued, measuring (once, then stored) any not yet
    /// measured. Songs are measured before they play where possible; one
    /// measured late eases to its level in its first seconds.
    pub(super) fn level_scan(w: Weak<Self>) {
        let mut sent: HashSet<i64> = HashSet::new();
        let mut failed: HashSet<i64> = HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let Some(p) = w.upgrade() else { return };
            let Some(e) = &p.engine else { return };
            let ids: Vec<i64> = {
                let status = e.status();
                let st = p.lock();
                if !st.level_on {
                    continue;
                }
                status
                    .current
                    .into_iter()
                    .chain(status.upcoming.into_iter().map(|q| q.id))
                    .chain(st.queue.iter().take(4).map(|q| q.id))
                    .collect()
            };
            for id in ids {
                if sent.contains(&id) || failed.contains(&id) {
                    continue;
                }
                let found = p.db.loudness(id).or_else(|| {
                    // Leave the network to the library scan.
                    if p.lock().scanning {
                        return None;
                    }
                    let path = p.db.track_file(id).ok()??.0;
                    let t = std::time::Instant::now();
                    match crate::loudness::measure(std::path::Path::new(&path)) {
                        Ok(Some((lufs, peak))) => {
                            p.db.set_loudness(id, lufs, peak);
                            log::info!(
                                "loudness {id}: {lufs:.1} LUFS, peak {peak:.2} ({} ms)",
                                t.elapsed().as_millis()
                            );
                            Some((lufs, peak))
                        }
                        Ok(None) => {
                            failed.insert(id);
                            None
                        }
                        Err(err) => {
                            log::warn!("loudness {id}: {err:#}");
                            failed.insert(id);
                            None
                        }
                    }
                });
                if let Some((lufs, peak)) = found {
                    e.set_gain(id, crate::loudness::gain_for(lufs, peak));
                    sent.insert(id);
                }
                break; // one song per pass: the list may have changed
            }
            if sent.len() > 2000 {
                sent.clear(); // the engine forgets old songs too
            }
        }
    }

    /// While DJ mixing is on, measure every song's tempo in the background,
    /// one at a time, so BPM shuffle and Auto-DJ know them up front.
    pub(super) fn tempo_scan(w: Weak<Self>) {
        let mut failed: Vec<i64> = Vec::new();
        loop {
            let Some(p) = w.upgrade() else { return };
            if !p.lock().mix_on {
                p.lock().tempo_left = 0;
                drop(p);
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            let (ids, left) = p.db.unanalysed_tracks(&failed, 20);
            p.lock().tempo_left = left;
            if ids.is_empty() {
                drop(p);
                std::thread::sleep(Duration::from_secs(60)); // wait for new songs
                continue;
            }
            for id in ids {
                if !p.lock().mix_on {
                    break;
                }
                if p.analysis_of(id).is_none() {
                    failed.push(id);
                }
                let mut st = p.lock();
                st.tempo_left = st.tempo_left.saturating_sub(1);
                drop(st);
                // Leave the disk / NAS to playback between songs.
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}
