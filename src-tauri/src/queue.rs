use std::collections::VecDeque;

/// A queued song and who asked for it (guests only).
#[derive(Clone, Debug, PartialEq)]
pub struct QItem {
    pub id: i64,
    pub guest: Option<String>,
    pub name: Option<String>,
}

impl QItem {
    pub fn plain(id: i64) -> Self {
        Self {
            id,
            guest: None,
            name: None,
        }
    }
}

/// Who is adding a song, when it isn't the host.
pub struct Guest {
    /// Stable per-device id (phone localStorage), or "kiosk".
    pub id: String,
    pub name: Option<String>,
    /// Max songs this guest may have waiting; None = no limit.
    pub limit: Option<u32>,
}

/// Skip removed songs without telling the decoder the whole queue ended.
pub fn next_available<T>(
    queue: &mut VecDeque<QItem>,
    mut resolve: impl FnMut(QItem) -> Option<T>,
) -> Option<T> {
    // Stops at a song from elsewhere (a negative id): it isn't ours to play.
    while queue.front().is_some_and(|q| q.id >= 0)
        && let Some(item) = queue.pop_front()
    {
        if let Some(track) = resolve(item) {
            return Some(track);
        }
    }
    None
}

pub fn add_guest(
    queue: &mut VecDeque<QItem>,
    upcoming: &[QItem],
    id: i64,
    guest: Guest,
    listed: impl Fn(i64) -> i64,
) -> Result<(), String> {
    let waiting = upcoming.iter().chain(queue.iter());
    if waiting.clone().any(|item| listed(item.id) == id) {
        return Err("That song is already in the queue.".into());
    }
    if let Some(limit) = guest.limit {
        let mine = waiting
            .filter(|q| q.guest.as_deref() == Some(guest.id.as_str()))
            .count();
        if mine >= limit as usize {
            return Err(format!(
                "You've got {mine} songs waiting. Add another when one of yours has played."
            ));
        }
    }
    queue.push_back(QItem {
        id,
        guest: Some(guest.id),
        name: guest.name,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stops_at_a_song_from_elsewhere() {
        let mut q: VecDeque<_> = [1, 2, -9, 3].map(QItem::plain).into();
        let next = |q: &mut _| next_available(q, |i| (i.id != 1).then_some(i.id));
        assert_eq!(next(&mut q), Some(2)); // 1 is gone from the library
        assert_eq!(next(&mut q), None);
        assert_eq!(q.front().map(|i| i.id), Some(-9));
    }
    #[test]
    fn removed_song_does_not_stop_queue_and_buffered_request_still_counts() {
        let guest = || Guest {
            id: "phone".into(),
            name: Some("Sam".into()),
            limit: Some(1),
        };
        let mut q = VecDeque::from([QItem::plain(1)]);
        add_guest(&mut q, &[], 2, guest(), |id| id).unwrap();
        let item = next_available(&mut q, |i| (i.id != 1).then_some(i)).unwrap();
        assert_eq!(item.name.as_deref(), Some("Sam"));
        assert!(add_guest(&mut q, std::slice::from_ref(&item), 3, guest(), |id| id).is_err());
        let other = Guest {
            id: "other".into(),
            name: None,
            limit: Some(1),
        };
        assert!(
            add_guest(&mut q, std::slice::from_ref(&item), 9, other, |id| {
                if id == 2 { 9 } else { id }
            })
            .is_err()
        );
        q.push_front(item);
        assert!(add_guest(&mut q, &[], 3, guest(), |id| id).is_err());
        q.pop_front();
        add_guest(&mut q, &[], 3, guest(), |id| id).unwrap();
    }
}
