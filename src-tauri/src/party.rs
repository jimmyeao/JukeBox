//! Party mode: who may do what.
//!
//! While a party is on, the touchscreen and phones are "guest" surfaces:
//! they can browse and add songs to the end of the queue. Host actions (skip,
//! reorder, remove, play now, volume, settings, ending the party) need the
//! host PIN, which unlocks them for a short window. Enforced here, in Rust,
//! not just hidden in the UI.

use crate::db::Db;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const UNLOCK_FOR: Duration = Duration::from_secs(120);

pub const HOST_ONLY: &str =
    "Only the host can do that during a party. Tap the lock to enter the PIN.";

struct St {
    active: bool,
    pin_hash: Option<String>,
    guest_limit: u32,
    idle_secs: u32,
    unlocked_until: Option<Instant>,
    session: Option<String>,
    remote_url: Option<String>,
    qr_svg: Option<String>,
    failed: u32,
    cooldown_until: Option<Instant>,
}

impl St {
    fn start_pin(&self, pin: Option<&str>) -> Result<Option<String>, String> {
        if self.active {
            return Err("A party is already running.".into());
        }
        match (self.pin_hash.is_some(), pin) {
            (true, Some(_)) => Err("Unlock host controls to change the PIN.".into()),
            (true, None) => Ok(None),
            (false, Some(p)) if valid_pin(p) => Ok(Some(hash_pin(p))),
            _ => Err("Set a 4-digit host PIN before starting the party.".into()),
        }
    }

    fn authorised(&self, session: &str) -> bool {
        self.active && self.session.as_deref() == Some(session)
    }

    fn end(&mut self) {
        self.active = false;
        self.unlocked_until = None;
        self.remote_url = None;
        self.qr_svg = None;
        self.session = None;
    }

    /// Check a PIN, with a lockout after repeated wrong guesses.
    fn check_pin(&mut self, pin: &str) -> Result<(), String> {
        if let Some(t) = self.cooldown_until {
            let left = t.saturating_duration_since(Instant::now()).as_secs();
            if left > 0 {
                return Err(format!(
                    "Too many wrong tries. Try again in {left} seconds."
                ));
            }
        }
        if self.pin_hash.as_deref() == Some(&hash_pin(pin)) {
            self.failed = 0;
            self.cooldown_until = None;
            return Ok(());
        }
        self.failed += 1;
        if self.failed >= 5 {
            self.failed = 0;
            self.cooldown_until = Some(Instant::now() + Duration::from_secs(60));
            return Err("Too many wrong tries. Try again in 60 seconds.".into());
        }
        Err("That PIN isn't right.".into())
    }
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PartyState {
    pub active: bool,
    pub locked: bool,
    /// Seconds until host controls lock again (0 when locked or no party).
    pub unlocked_secs: u64,
    pub has_pin: bool,
    pub guest_limit: u32,
    pub idle_secs: u32,
    pub remote_url: Option<String>,
    pub qr_svg: Option<String>,
}

pub struct Party {
    st: Mutex<St>,
    db: Arc<Db>,
    app: AppHandle,
}

fn hash_pin(pin: &str) -> String {
    crate::art::hash(format!("jukebox-pin:{pin}").as_bytes())
}

fn valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.chars().all(|c| c.is_ascii_digit())
}

impl Party {
    pub fn new(db: Arc<Db>, app: AppHandle) -> Arc<Self> {
        let st = St {
            active: db.setting("party_active").as_deref() == Some("1"),
            pin_hash: db.setting("party_pin"),
            guest_limit: db
                .setting("party_guest_limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(3),
            idle_secs: db
                .setting("party_idle_secs")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60),
            unlocked_until: None,
            session: None,
            remote_url: None,
            qr_svg: None,
            failed: 0,
            cooldown_until: None,
        };
        Arc::new(Self {
            st: Mutex::new(st),
            db,
            app,
        })
    }

    fn lock_st(&self) -> std::sync::MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> PartyState {
        let st = self.lock_st();
        let left = st
            .unlocked_until
            .map(|t| t.saturating_duration_since(Instant::now()).as_secs())
            .unwrap_or(0);
        PartyState {
            active: st.active,
            locked: st.active && left == 0,
            unlocked_secs: if st.active { left } else { 0 },
            has_pin: st.pin_hash.is_some(),
            guest_limit: st.guest_limit,
            idle_secs: st.idle_secs,
            remote_url: st.remote_url.clone(),
            qr_svg: st.qr_svg.clone(),
        }
    }

    fn changed(&self) {
        let _ = self.app.emit("party://state", self.state());
    }

    pub fn active(&self) -> bool {
        self.lock_st().active
    }

    pub fn guest_limit(&self) -> u32 {
        self.lock_st().guest_limit
    }

    /// True when host actions are allowed (no party, or PIN recently entered).
    pub fn host_ok(&self) -> bool {
        let st = self.lock_st();
        !st.active || st.unlocked_until.is_some_and(|t| t > Instant::now())
    }

    pub fn require_host(&self) -> Result<(), String> {
        if self.host_ok() {
            Ok(())
        } else {
            Err(HOST_ONLY.into())
        }
    }

    pub fn accepts(&self, session: &str) -> bool {
        self.lock_st().authorised(session)
    }

    // Check and enqueue under the same lock so a request cannot cross parties.
    pub fn with_guest_session(
        &self,
        session: &str,
        add: impl FnOnce(u32) -> Result<(), String>,
    ) -> Result<(), String> {
        let st = self.lock_st();
        if !st.authorised(session) {
            return Err("The party has ended.".into());
        }
        add(st.guest_limit)
    }

    pub fn set_remote(&self, session: String, url: String, qr_svg: String) {
        let mut st = self.lock_st();
        if !st.active || st.session.is_some() {
            return;
        }
        st.session = Some(session);
        st.remote_url = Some(url);
        st.qr_svg = Some(qr_svg);
        drop(st);
        self.changed();
    }

    /// Start the party. The first time, `pin` sets the host PIN.
    pub fn start(&self, pin: Option<String>) -> Result<(), String> {
        let mut st = self.lock_st();
        if let Some(hash) = st.start_pin(pin.as_deref())? {
            self.db.set_setting("party_pin", &hash);
            st.pin_hash = Some(hash);
        }
        st.active = true;
        st.unlocked_until = None;
        self.db.set_setting("party_active", "1");
        drop(st);
        self.changed();
        Ok(())
    }

    pub fn stop(&self, pin: &str) -> Result<(), String> {
        let mut st = self.lock_st();
        st.check_pin(pin)?;
        st.end();
        self.db.set_setting("party_active", "0");
        drop(st);
        self.changed();
        Ok(())
    }

    pub fn unlock(&self, pin: &str) -> Result<(), String> {
        let mut st = self.lock_st();
        st.check_pin(pin)?;
        st.unlocked_until = Some(Instant::now() + UNLOCK_FOR);
        drop(st);
        self.changed();
        Ok(())
    }

    pub fn lock(&self) {
        self.lock_st().unlocked_until = None;
        self.changed();
    }

    pub fn set_options(&self, guest_limit: u32, idle_secs: u32) -> Result<(), String> {
        self.require_host()?;
        let mut st = self.lock_st();
        st.guest_limit = guest_limit.clamp(1, 20);
        st.idle_secs = idle_secs.clamp(15, 600);
        self.db
            .set_setting("party_guest_limit", &st.guest_limit.to_string());
        self.db
            .set_setting("party_idle_secs", &st.idle_secs.to_string());
        drop(st);
        self.changed();
        Ok(())
    }

    pub fn change_pin(&self, pin: &str) -> Result<(), String> {
        let mut st = self.lock_st();
        if !st.active
            || !st
                .unlocked_until
                .is_some_and(|until| until > Instant::now())
        {
            return Err(HOST_ONLY.into());
        }
        if !valid_pin(pin) {
            return Err("The PIN needs to be 4 digits.".into());
        }
        let h = hash_pin(pin);
        self.db.set_setting("party_pin", &h);
        st.pin_hash = Some(h);
        drop(st);
        self.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> St {
        St {
            active: true,
            pin_hash: Some(hash_pin("1234")),
            guest_limit: 3,
            idle_secs: 60,
            unlocked_until: None,
            session: None,
            remote_url: None,
            qr_svg: None,
            failed: 0,
            cooldown_until: None,
        }
    }

    #[test]
    fn pin_checks_and_locks_out() {
        let mut s = st();
        assert!(s.check_pin("1234").is_ok());
        for _ in 0..4 {
            assert_eq!(s.check_pin("0000").unwrap_err(), "That PIN isn't right.");
        }
        assert!(s.check_pin("0000").unwrap_err().starts_with("Too many"));
        // Even the right PIN is refused during the cooldown.
        assert!(s.check_pin("1234").unwrap_err().starts_with("Too many"));
    }

    #[test]
    fn starts_cannot_replace_pins_or_reuse_remote_sessions() {
        let mut party = st();
        assert!(party.start_pin(None).is_err());
        party.session = Some("first".into());
        assert!(party.authorised("first"));
        party.end();
        assert!(!party.authorised("first"));
        assert!(party.start_pin(Some("5555")).is_err());
        assert_eq!(party.start_pin(None).unwrap(), None);
        party.active = true;
        party.session = Some("second".into());
        assert!(!party.authorised("first"));
        party.end();
        party.pin_hash = None;
        assert!(party.start_pin(None).is_err());
        assert_eq!(
            party.start_pin(Some("5555")).unwrap(),
            Some(hash_pin("5555"))
        );
    }

    #[test]
    fn pin_format() {
        assert!(valid_pin("0042"));
        assert!(!valid_pin("123"));
        assert!(!valid_pin("12a4"));
    }
}
