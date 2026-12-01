//! Sign-in sessions for the remote inbox: a random server-side id carried in a cookie. A session
//! is issued only after a passkey sign-in succeeds, expires, can be ended by logout, and holds
//! nothing but its own expiry: no passkey data, no identity, no token.

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// The cookie's name. The `__Host-` prefix makes browsers accept it only over HTTPS, with
/// `Path=/` and no `Domain`, so a sibling host cannot plant or overwrite it.
pub const COOKIE_NAME: &str = "__Host-orq-session";

/// How long a session lasts when no other time is given.
pub const DEFAULT_LIFETIME_SECS: u64 = 12 * 60 * 60;

/// Most sessions kept at once; past this the oldest go first, so sign-ins cannot grow memory.
const MAX_SESSIONS: usize = 256;

/// An id is 32 random bytes as 43 base64url characters.
const ID_LEN: usize = 43;

/// Proof that a passkey sign-in just succeeded. Only code in this crate can make one, so the
/// passkey login step is the only way to a session.
pub struct PasskeySignIn(());

impl PasskeySignIn {
    #[allow(dead_code)] // the passkey login step is the only caller
    pub(crate) fn verified() -> Self {
        PasskeySignIn(())
    }
}

/// A new session: the id to put in the cookie and the lifetime to give the cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issued {
    pub id: String,
    pub cookie: String,
}

/// The live sessions, in memory only: a restart signs everyone out. A session ends once it has gone unused
/// for the idle limit or reached the absolute limit since sign-in, whichever comes first.
pub struct Sessions {
    idle: AtomicU64,
    max: AtomicU64,
    live: Mutex<HashMap<String, Entry>>,
}

/// One open session as the session list shows it. `handle` names it for Revoke; it is not the cookie's id,
/// so the list never hands out a way into another session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub handle: String,
    pub credential: String,
    pub created: u64,
    pub last_used: u64,
    /// Whether this is the session the list was asked for from.
    pub this_session: bool,
}

struct Entry {
    handle: String,
    credential: String,
    csrf: String,
    created: u64,
    last_used: u64,
    /// When the passkey last confirmed a risky action for this session (a step-up), if it has.
    stepped_up: Option<u64>,
}

impl Sessions {
    /// Sessions that end `lifetime_secs` after sign-in, used or not.
    pub fn new(lifetime_secs: u64) -> Sessions {
        Sessions::with_limits(lifetime_secs, lifetime_secs)
    }

    /// Sessions that end after `idle_secs` unused or `max_secs` after sign-in.
    pub fn with_limits(idle_secs: u64, max_secs: u64) -> Sessions {
        let sessions = Sessions {
            idle: AtomicU64::new(1),
            max: AtomicU64::new(1),
            live: Mutex::new(HashMap::new()),
        };
        sessions.set_limits(idle_secs, max_secs);
        sessions
    }

    /// Changes both limits; they apply at once to the sessions already open.
    pub fn set_limits(&self, idle_secs: u64, max_secs: u64) {
        self.idle.store(idle_secs.max(1), Ordering::SeqCst);
        self.max.store(max_secs.max(1), Ordering::SeqCst);
    }

    /// The idle and absolute limits, in seconds.
    pub fn limits(&self) -> (u64, u64) {
        (
            self.idle.load(Ordering::SeqCst),
            self.max.load(Ordering::SeqCst),
        )
    }

    fn alive(&self, entry: &Entry, now: u64) -> bool {
        let (idle, max) = self.limits();
        now < entry.created.saturating_add(max) && now < entry.last_used.saturating_add(idle)
    }

    /// Starts a session at `now` (seconds since the epoch) for the signed-in passkey with this credential id.
    pub fn issue(
        &self,
        _proof: PasskeySignIn,
        credential: &str,
        now: u64,
    ) -> Result<Issued, String> {
        let id = new_id()?;
        let csrf = new_id()?;
        let handle = new_id()?;
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.retain(|_, entry| self.alive(entry, now));
        while live.len() >= MAX_SESSIONS {
            let Some(oldest) = live
                .iter()
                .min_by_key(|(_, entry)| entry.created)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            live.remove(&oldest);
        }
        live.insert(
            id.clone(),
            Entry {
                handle,
                credential: credential.to_string(),
                csrf,
                created: now,
                last_used: now,
                stepped_up: None,
            },
        );
        Ok(Issued {
            cookie: set_cookie(&id, self.limits().1),
            id,
        })
    }

    /// Whether `id` is a live session at `now`. An expired session is forgotten.
    pub fn is_live(&self, id: &str, now: u64) -> bool {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match live.get(id) {
            Some(entry) if self.alive(entry, now) => true,
            Some(_) => {
                live.remove(id);
                false
            }
            None => false,
        }
    }

    /// The credential id of the passkey that opened this session, if it is live at `now`. This is the
    /// session being used, so it counts as its last use.
    pub fn credential(&self, id: &str, now: u64) -> Option<String> {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = live.get_mut(id)?;
        if !self.alive(entry, now) {
            live.remove(id);
            return None;
        }
        entry.last_used = entry.last_used.max(now);
        Some(entry.credential.clone())
    }

    /// The CSRF token of this session, if it is live at `now`: a random value of its own, handed to the
    /// signed-in page and asked back on every state-changing request.
    pub fn csrf(&self, id: &str, now: u64) -> Option<String> {
        let live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.get(id)
            .filter(|entry| self.alive(entry, now))
            .map(|entry| entry.csrf.clone())
    }

    /// Whether `presented` is this live session's CSRF token (compared without stopping at the first difference).
    pub fn csrf_matches(&self, id: &str, presented: &str, now: u64) -> bool {
        let Some(token) = self.csrf(id, now) else {
            return false;
        };
        token.len() == presented.len()
            && token
                .bytes()
                .zip(presented.bytes())
                .fold(0u8, |diff, (a, b)| diff | (a ^ b))
                == 0
    }

    /// Records that the passkey confirmed a step-up for this live session at `now`; false when it is not live.
    pub fn mark_stepped_up(&self, id: &str, now: u64) -> bool {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match live.get_mut(id).filter(|entry| self.alive(entry, now)) {
            Some(entry) => {
                entry.stepped_up = Some(now);
                true
            }
            None => false,
        }
    }

    /// Whether this live session's last step-up is less than `window` seconds before `now`.
    pub fn stepped_up_within(&self, id: &str, now: u64, window: u64) -> bool {
        let live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.get(id)
            .filter(|entry| self.alive(entry, now))
            .and_then(|entry| entry.stepped_up)
            .is_some_and(|at| at <= now && now - at < window)
    }

    /// Logout: ends the session, if it exists, and gives the header that clears the cookie.
    pub fn end(&self, id: &str) -> String {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        clear_cookie()
    }

    /// The live sessions at `now`, newest first; `own` is the id of the session asking.
    pub fn list(&self, own: &str, now: u64) -> Vec<Listed> {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.retain(|_, entry| self.alive(entry, now));
        let mut rows: Vec<Listed> = live
            .iter()
            .map(|(id, entry)| Listed {
                handle: entry.handle.clone(),
                credential: entry.credential.clone(),
                created: entry.created,
                last_used: entry.last_used,
                this_session: id == own,
            })
            .collect();
        rows.sort_by(|a, b| {
            b.created
                .cmp(&a.created)
                .then_with(|| a.handle.cmp(&b.handle))
        });
        rows
    }

    /// Ends the session the list names `handle`; whether there was one.
    pub fn revoke(&self, handle: &str) -> bool {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = live.len();
        live.retain(|_, entry| entry.handle != handle);
        live.len() != before
    }

    /// Ends every session opened with the passkey that has this credential id, for when it is removed.
    pub fn end_for(&self, credential: &str) {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|_, entry| entry.credential != credential);
    }

    /// Ends every session, for when the passkeys behind them change.
    pub fn end_all(&self) {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub fn count(&self) -> usize {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

/// The `Set-Cookie` value for a session: not readable by scripts, sent only over HTTPS, not sent
/// on cross-site subrequests, for the whole site, and gone when the session is.
pub fn set_cookie(id: &str, lifetime_secs: u64) -> String {
    format!("{COOKIE_NAME}={id}; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age={lifetime_secs}")
}

/// The `Set-Cookie` value that removes the cookie from the browser.
pub fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=0")
}

/// The session id in a request's `Cookie` header: only a cookie with exactly our name and a
/// well-formed id counts, and a header that sets it twice is ambiguous, so it counts for nothing.
pub fn id_from_cookie_header(header: &str) -> Option<&str> {
    let mut found = None;
    for pair in header.split(';') {
        let Some((name, value)) = pair.trim().split_once('=') else {
            continue;
        };
        if name == COOKIE_NAME {
            if found.is_some() {
                return None;
            }
            found = Some(value);
        }
    }
    found.filter(|id| {
        id.len() == ID_LEN
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("cannot generate a session id: {}", e.kind()))?;
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut id = String::with_capacity(ID_LEN);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            id.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Sessions {
        Sessions::new(100)
    }

    fn start(s: &Sessions, now: u64) -> Issued {
        s.issue(PasskeySignIn::verified(), "credential", now)
            .unwrap()
    }

    #[test]
    fn a_session_has_a_random_url_safe_id_and_a_protected_cookie() {
        let s = sessions();
        let a = start(&s, 1000);
        let b = start(&s, 1000);
        assert_ne!(a.id, b.id);
        assert_eq!(a.id.len(), 43);
        assert!(
            a.id.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "{}",
            a.id
        );
        let attrs: Vec<&str> = a.cookie.split("; ").collect();
        assert_eq!(
            attrs,
            [
                format!("{COOKIE_NAME}={}", a.id).as_str(),
                "HttpOnly",
                "Secure",
                "SameSite=Lax",
                "Path=/",
                "Max-Age=100"
            ]
        );
        assert!(!a.cookie.contains("Domain"));
    }

    #[test]
    fn a_session_has_its_own_csrf_token() {
        let s = sessions();
        let (a, b) = (start(&s, 1000), start(&s, 1000));
        let (ta, tb) = (s.csrf(&a.id, 1000).unwrap(), s.csrf(&b.id, 1000).unwrap());
        assert_ne!(ta, tb);
        assert_ne!(ta, a.id, "the token is not the session id");
        assert!(ta.len() >= 32);
        assert!(s.csrf_matches(&a.id, &ta, 1000));
        assert!(!s.csrf_matches(&a.id, &tb, 1000), "another session's token");
        assert!(!s.csrf_matches(&a.id, "", 1000) && !s.csrf_matches(&a.id, &ta[1..], 1000));
        assert!(!s.csrf_matches("unknown", &ta, 1000));
        assert_eq!(s.csrf(&a.id, 1100), None, "gone with the session");
        assert!(!s.csrf_matches(&a.id, &ta, 1100));
    }

    #[test]
    fn a_session_is_live_until_it_expires_and_then_forgotten() {
        let s = sessions();
        let a = start(&s, 1000);
        assert!(s.is_live(&a.id, 1000) && s.is_live(&a.id, 1099));
        assert!(!s.is_live(&a.id, 1100), "expired at the stated time");
        assert_eq!(s.count(), 0, "an expired session is dropped");
        assert!(!s.is_live(&a.id, 1000), "and does not come back");
    }

    #[test]
    fn unknown_or_malformed_ids_are_not_sessions() {
        let s = sessions();
        start(&s, 1000);
        for id in ["", "x", &"A".repeat(43), "../../etc", &"A".repeat(500)] {
            assert!(!s.is_live(id, 1000), "{id}");
        }
    }

    #[test]
    fn logout_ends_only_that_session_and_clears_the_cookie() {
        let s = sessions();
        let (a, b) = (start(&s, 1000), start(&s, 1000));
        let cleared = s.end(&a.id);
        assert!(
            cleared.starts_with(&format!("{COOKIE_NAME}=;"))
                && cleared.contains("Max-Age=0")
                && cleared.contains("HttpOnly")
                && cleared.contains("Secure")
        );
        assert!(!s.is_live(&a.id, 1001) && s.is_live(&b.id, 1001));
        s.end(&a.id); // ending twice is harmless
        s.end_all();
        assert!(!s.is_live(&b.id, 1001));
    }

    #[test]
    fn the_session_table_is_bounded_and_drops_the_oldest_first() {
        let s = Sessions::new(1_000_000);
        let first = start(&s, 1);
        let ids: Vec<Issued> = (0..MAX_SESSIONS as u64).map(|i| start(&s, 2 + i)).collect();
        assert_eq!(s.count(), MAX_SESSIONS);
        assert!(!s.is_live(&first.id, 10), "the oldest made room");
        assert!(s.is_live(&ids[0].id, 10) && s.is_live(&ids[MAX_SESSIONS - 1].id, 10));
    }

    #[test]
    fn expired_sessions_make_room_before_live_ones_are_dropped() {
        let s = Sessions::new(10);
        let old: Vec<Issued> = (0..MAX_SESSIONS).map(|_| start(&s, 1)).collect();
        let fresh = start(&s, 500);
        assert_eq!(s.count(), 1);
        assert!(s.is_live(&fresh.id, 501) && !s.is_live(&old[0].id, 501));
    }

    #[test]
    fn the_cookie_header_yields_an_id_only_when_it_is_ours_and_unambiguous() {
        let id = "A".repeat(43);
        let ok = |h: &str| id_from_cookie_header(h).map(str::to_string);
        assert_eq!(ok(&format!("{COOKIE_NAME}={id}")), Some(id.clone()));
        assert_eq!(
            ok(&format!("theme=dark; {COOKIE_NAME}={id}; other=1")),
            Some(id.clone())
        );
        assert_eq!(
            ok(&format!("orq-session={id}")),
            None,
            "another name, such as one without the prefix"
        );
        assert_eq!(ok(&format!("x{COOKIE_NAME}={id}")), None);
        assert_eq!(
            ok(&format!("{COOKIE_NAME}={id}; {COOKIE_NAME}={id}")),
            None,
            "set twice"
        );
        assert_eq!(ok(&format!("{COOKIE_NAME}={}", "A".repeat(42))), None);
        assert_eq!(ok(&format!("{COOKIE_NAME}={}!", "A".repeat(42))), None);
        assert_eq!(ok(&format!("{COOKIE_NAME}=\"{id}\"")), None);
        assert_eq!(ok(""), None);
    }
}
