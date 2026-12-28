//! Web push: the server's VAPID key pair, and (in later parts of this module) the encrypted
//! messages sent to subscribed devices. The private half of the key never leaves the config dir.

use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use orq_core::storage::StorageRoots;
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::rand_core::OsRng;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded URL-safe base64, as push keys and tokens are written.
pub fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// The bytes of unpadded (or padded) URL-safe base64; `None` when the text is not that.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    for chunk in text.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            let v = ALPHABET.iter().position(|a| a == c)? as u32;
            n |= v << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

/// Where the VAPID private key is kept: the config dir, readable by its owner only.
pub fn vapid_key_file(roots: &StorageRoots) -> PathBuf {
    roots.config.join("vapid-key")
}

/// The server's VAPID signing key, made on first use.
pub(crate) fn vapid_key(roots: &StorageRoots) -> Result<SigningKey> {
    vapid_key_with(roots, &RealFs)
}

/// The file operations that put a new key in place, apart so a test can make each one fail.
trait ScratchOps {
    fn write(&self, out: &mut std::fs::File, contents: &[u8]) -> Result<()> {
        out.write_all(contents)
    }
    fn sync(&self, out: &std::fs::File) -> Result<()> {
        out.sync_all()
    }
    fn link(&self, scratch: &std::path::Path, file: &std::path::Path) -> Result<()> {
        std::fs::hard_link(scratch, file)
    }
}

struct RealFs;
impl ScratchOps for RealFs {}

fn vapid_key_with(roots: &StorageRoots, ops: &dyn ScratchOps) -> Result<SigningKey> {
    let file = vapid_key_file(roots);
    for _ in 0..2 {
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let bytes = base64url_decode(text.trim()).ok_or_else(|| {
                    Error::new(ErrorKind::InvalidData, "the VAPID key file is not readable")
                })?;
                return SigningKey::from_slice(&bytes).map_err(|_| {
                    Error::new(
                        ErrorKind::InvalidData,
                        "the VAPID key file does not hold a key",
                    )
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let key = SigningKey::random(&mut OsRng);
        if publish_new(&file, base64url_encode(&key.to_bytes()).as_bytes(), ops)? {
            return Ok(key);
        }
    }
    Err(Error::other("the VAPID key file could not be made"))
}

/// Puts `contents` at `file` only if nothing is there yet, never showing a half-written file: it is written in
/// full to a private scratch file first, then linked into place. `false` when another first use got there first.
fn publish_new(file: &std::path::Path, contents: &[u8], ops: &dyn ScratchOps) -> Result<bool> {
    use p256::elliptic_curve::rand_core::RngCore;
    let scratch = file.with_extension(format!(
        "{}-{:016x}.tmp",
        std::process::id(),
        OsRng.next_u64()
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&scratch)
        .and_then(|mut out| {
            ops.write(&mut out, contents)?;
            ops.sync(&out)
        });
    let linked = written.and_then(|()| ops.link(&scratch, file));
    let _ = std::fs::remove_file(&scratch);
    match linked {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// How long one push may take, connecting included.
pub const SEND_TIMEOUT_SECS: u64 = 10;
// A push service that never answers holds a sender, and the pushes behind it, no longer than this.
const _: () = assert!(SEND_TIMEOUT_SECS == 10);
/// The most a push message carries (RFC 8291 §4): a 4096-byte body less the 86-byte header, the 16-byte
/// AES-GCM tag and the padding delimiter.
const MAX_PAYLOAD: usize = 4096 - 86 - 16 - 1;

/// A device's push subscription as the browser gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub endpoint: String,
    /// The device's public key, base64url.
    pub p256dh: String,
    /// The device's 16-byte authentication secret, base64url.
    pub auth: String,
}

/// Why a push was not delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// The push service no longer knows the subscription (404 or 410).
    Gone,
    /// Anything else, said in words that name no endpoint.
    Failed(String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Gone => f.write_str("the push service no longer knows this subscription"),
            SendError::Failed(why) => f.write_str(why),
        }
    }
}

/// `scheme://host[:port]` of an endpoint that may be pushed to: https anywhere, http only on this machine.
fn endpoint_origin(endpoint: &str) -> Option<String> {
    let (scheme, rest) = endpoint.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().filter(|a| {
        !a.is_empty() && !a.contains('@') && !a.chars().any(|c| c.is_whitespace() || c.is_control())
    })?;
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    let local = host == "127.0.0.1" || host == "localhost";
    (scheme == "https" || (scheme == "http" && local)).then(|| format!("{scheme}://{authority}"))
}

/// The message as RFC 8291 (`aes128gcm`) sends it to `subscription`.
pub(crate) fn encrypt(
    subscription: &Subscription,
    payload: &[u8],
) -> std::result::Result<Vec<u8>, String> {
    use aes_gcm::aead::Aead;
    use aes_gcm::KeyInit;
    use p256::elliptic_curve::rand_core::RngCore;
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    if payload.len() > MAX_PAYLOAD {
        return Err("the push message is too long".to_string());
    }
    let device = base64url_decode(&subscription.p256dh)
        .and_then(|bytes| p256::PublicKey::from_sec1_bytes(&bytes).ok())
        .ok_or("the subscription's key is not valid")?;
    let auth = base64url_decode(&subscription.auth)
        .filter(|auth| auth.len() == 16)
        .ok_or("the subscription's secret is not valid")?;
    let ephemeral = p256::ecdh::EphemeralSecret::random(&mut OsRng);
    let sender = p256::PublicKey::from(&ephemeral).to_encoded_point(false);
    let shared = ephemeral.diffie_hellman(&device);
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(device.to_encoded_point(false).as_bytes());
    info.extend_from_slice(sender.as_bytes());
    let mut ikm = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(&auth), shared.raw_secret_bytes())
        .expand(&info, &mut ikm)
        .map_err(|_| "key derivation failed")?;
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let prk = hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), &ikm);
    let (mut key, mut nonce) = ([0u8; 16], [0u8; 12]);
    prk.expand(b"Content-Encoding: aes128gcm\0", &mut key)
        .map_err(|_| "key derivation failed")?;
    prk.expand(b"Content-Encoding: nonce\0", &mut nonce)
        .map_err(|_| "key derivation failed")?;
    let mut record = payload.to_vec();
    record.push(2);
    let sealed = aes_gcm::Aes128Gcm::new(&key.into())
        .encrypt(&nonce.into(), record.as_slice())
        .map_err(|_| "encryption failed")?;
    let mut body = Vec::with_capacity(21 + sender.len() + sealed.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(sender.len() as u8);
    body.extend_from_slice(sender.as_bytes());
    body.extend_from_slice(&sealed);
    Ok(body)
}

/// Who to contact about this server's pushes: its own https origin, once known.
static CONTACT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// The contact when the server has no https origin.
const FALLBACK_CONTACT: &str = "mailto:orq@localhost";

/// Makes `origin` the VAPID contact (`sub`) of every push this process sends. Only an `https://`
/// origin is taken, and only the first; some push services (Apple's) refuse a `localhost` contact.
pub fn set_contact(origin: &str) {
    let Some(host) = origin.strip_prefix("https://") else {
        return;
    };
    if host.is_empty()
        || host.contains(['/', '?', '#', '@'])
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return;
    }
    let _ = CONTACT.set(origin.to_string());
}

/// The `Authorization` value that proves the push comes from this server (RFC 8292).
fn vapid_authorization(roots: &StorageRoots, origin: &str) -> Result<String> {
    use p256::ecdsa::signature::Signer;
    let key = vapid_key(roots)?;
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        + 12 * 3600;
    let contact = CONTACT.get().map_or(FALLBACK_CONTACT, String::as_str);
    let claims = serde_json::json!({"aud": origin, "exp": expires, "sub": contact});
    let signing_input = format!(
        "{}.{}",
        base64url_encode(br#"{"typ":"JWT","alg":"ES256"}"#),
        base64url_encode(claims.to_string().as_bytes())
    );
    let signature: p256::ecdsa::Signature = key.sign(signing_input.as_bytes());
    let public = base64url_encode(key.verifying_key().to_encoded_point(false).as_bytes());
    Ok(format!(
        "vapid t={signing_input}.{}, k={public}",
        base64url_encode(&signature.to_bytes())
    ))
}

/// Pushes `payload` to `subscription`, encrypted for it; waits at most `SEND_TIMEOUT_SECS`.
pub fn send(
    roots: &StorageRoots,
    subscription: &Subscription,
    payload: &[u8],
) -> std::result::Result<(), SendError> {
    use std::process::{Command, Stdio};
    let origin = endpoint_origin(&subscription.endpoint).ok_or_else(|| {
        SendError::Failed("the subscription's endpoint is not one to push to".to_string())
    })?;
    let body = encrypt(subscription, payload).map_err(SendError::Failed)?;
    let authorization = vapid_authorization(roots, &origin).map_err(|error| {
        SendError::Failed(format!("the server's push key could not be read: {error}"))
    })?;
    let mut curl = Command::new("curl")
        // --globoff: an endpoint is one literal URL, never a curl pattern that fans out into many requests.
        // The reply body comes first on stdout, then the status on a line of its own.
        .args([
            "--silent",
            "--show-error",
            "--globoff",
            "--max-time",
            &orq_core::test_timing::shortened(
                "ORQ_TEST_PUSH_SEND_TIMEOUT_MS",
                std::time::Duration::from_secs(SEND_TIMEOUT_SECS),
            )
            .as_secs_f64()
            .to_string(),
            "--proto",
            "=http,https",
            "--request",
            "POST",
            "--write-out",
            "\\n%{http_code}",
        ])
        .args([
            "--header",
            "Content-Encoding: aes128gcm",
            "--header",
            "Content-Type: application/octet-stream",
            "--header",
            "TTL: 3600",
            "--header",
            "Urgency: high",
        ])
        .args([
            "--header",
            &format!("Authorization: {authorization}"),
            "--data-binary",
            "@-",
            "--url",
            &subscription.endpoint,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| SendError::Failed("curl could not be started".to_string()))?;
    if let Some(mut stdin) = curl.stdin.take() {
        let _ = stdin.write_all(&body);
    }
    let reply = curl.stdout.take().map(read_reply).unwrap_or_default();
    curl.wait()
        .map_err(|_| SendError::Failed("curl did not finish".to_string()))?;
    let (status, head) = split_reply(&reply);
    match status {
        200..=299 => Ok(()),
        404 | 410 => Err(SendError::Gone),
        0 => Err(SendError::Failed(
            "the push service could not be reached".to_string(),
        )),
        other => Err(SendError::Failed(match refusal_reason(head) {
            Some(reason) => format!("the push service answered {other}: {reason}"),
            None => format!("the push service answered {other}"),
        })),
    }
}

/// How much of a refusal's body is read for its reason.
const REASON_BYTES: usize = 512;
/// How long a reason may be, in characters.
const REASON_CHARS: usize = 200;
/// The status line's longest form: a newline and three digits, with room to spare.
const STATUS_TAIL: usize = 16;

/// What curl wrote: at most the body's first `REASON_BYTES` and the last bytes, where the status is,
/// however long the reply. A push service cannot make the server hold its whole reply.
#[derive(Default)]
struct Reply {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

fn read_reply(mut out: impl std::io::Read) -> Reply {
    let mut reply = Reply::default();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = out.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let read = &chunk[..n];
        let room = (REASON_BYTES + STATUS_TAIL).saturating_sub(reply.head.len());
        reply.head.extend_from_slice(&read[..room.min(n)]);
        reply.tail.extend_from_slice(read);
        let excess = reply.tail.len().saturating_sub(STATUS_TAIL);
        reply.tail.drain(..excess);
        reply.total += n;
    }
    reply
}

/// The status from the last line (`0` when there is none), and the start of the body before it.
fn split_reply(reply: &Reply) -> (u16, &[u8]) {
    let Some(newline) = reply.tail.iter().rposition(|b| *b == b'\n') else {
        return (0, &[]);
    };
    let status = std::str::from_utf8(&reply.tail[newline + 1..])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let body_len = reply.total - (reply.tail.len() - newline);
    (
        status,
        &reply.head[..body_len.min(REASON_BYTES).min(reply.head.len())],
    )
}

/// Why a push service refused: the JSON `reason` or `message`, otherwise the text; redacted, on one line
/// and cut to `REASON_CHARS`. `None` when the body says nothing.
fn refusal_reason(head: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let parsed = serde_json::from_str::<serde_json::Value>(&text).ok();
    let field = parsed.as_ref().and_then(|v| {
        ["reason", "message"]
            .iter()
            .find_map(|k| v.get(k).and_then(|f| f.as_str()).map(str::to_string))
    });
    let reason = orq_core::redact::redact(field.as_deref().unwrap_or(&text));
    let reason: String = reason
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(REASON_CHARS)
        .collect();
    (!reason.is_empty()).then_some(reason)
}

/// Pushes `payload` to one stored device; a device the push service no longer knows is deleted.
pub fn deliver(
    roots: &StorageRoots,
    store: &orq_core::store::Store,
    device: &orq_core::store::push::PushSubscription,
    payload: &[u8],
) -> std::result::Result<(), SendError> {
    let subscription = Subscription {
        endpoint: device.endpoint.clone(),
        p256dh: device.p256dh.clone(),
        auth: device.auth.clone(),
    };
    let result = send(roots, &subscription, payload);
    if result == Err(SendError::Gone) {
        let _ = store.remove_push_subscription(device.id);
    }
    result
}

/// Every kind of notification Settings can switch on or off.
pub const KINDS: [&str; 10] = [
    "needs_input",
    "failed",
    "stalled",
    "review",
    "merged",
    "finished",
    "started",
    "queue_paused",
    "queue_finished",
    "restarted",
];
/// The kinds that stay off until switched on.
const OFF_BY_DEFAULT: [&str; 1] = ["started"];
/// A (run, kind) is notified at most once in this long, in seconds.
pub const REPEAT_WINDOW_SECS: i64 = 300;

/// Something worth a notification. Only these four ids ever reach the push service.
pub struct PushEvent<'a> {
    pub kind: &'a str,
    pub project_id: &'a str,
    pub run_id: Option<&'a str>,
    pub event_id: Option<&'a str>,
}

/// Pushes `event` to every subscribed device, one at a time, unless its kind is off, its project is muted or
/// the same run and kind was notified in the last five minutes. Returns how many devices were pushed to.
/// A failure is never an error to the caller: a run must not feel a push service.
pub fn notify(roots: &StorageRoots, event: &PushEvent) -> usize {
    notify_claiming(roots, event, None).unwrap_or(0)
}

/// Like [`notify`], but sent at most once ever for `event`'s run (or project) and `once`, which names what
/// happened (a review merged, a review stale at one head), however often it is seen again. An error when the
/// database could not be used: nothing was sent then, and the caller may try again.
pub fn notify_once(roots: &StorageRoots, event: &PushEvent, once: &str) -> std::io::Result<usize> {
    notify_claiming(roots, event, Some(once))
}

fn notify_claiming(
    roots: &StorageRoots,
    event: &PushEvent,
    once: Option<&str>,
) -> std::io::Result<usize> {
    let store = orq_core::store::Store::open(&roots.database())?;
    let choices = store.push_kind_choices()?;
    let enabled = choices
        .iter()
        .find(|(kind, _)| kind == event.kind)
        .map_or(!OFF_BY_DEFAULT.contains(&event.kind), |(_, on)| *on);
    if !enabled
        || !KINDS.contains(&event.kind)
        || store
            .push_muted_projects()
            .is_ok_and(|muted| muted.iter().any(|p| p == event.project_id))
    {
        return Ok(0);
    }
    let devices = store.push_subscriptions()?;
    if devices.is_empty() {
        return Ok(0);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    // A queue has no run: it is the project's own.
    let subject = event
        .run_id
        .map_or_else(|| format!("project:{}", event.project_id), str::to_string);
    let (subject, window) = match once {
        Some(once) => (format!("{subject}#{once}"), i64::MAX),
        None => (subject, REPEAT_WINDOW_SECS),
    };
    if !store.claim_push(&subject, event.kind, now, window)? {
        return Ok(0);
    }
    let payload = serde_json::json!({ "kind": event.kind, "project": event.project_id, "run": event.run_id, "event": event.event_id }).to_string();
    let mut sent = 0;
    for device in &devices {
        match deliver(roots, &store, device, payload.as_bytes()) {
            Ok(()) => sent += 1,
            Err(error) => eprintln!("orq-remote: push to device {} failed: {error}", device.id),
        }
    }
    Ok(sent)
}

/// At most this many pushes are claimed and sent at once for one server's database, each by a thread of its
/// own; the rest wait their turn, so a push service that hangs holds a few threads, never one per event.
pub const SENDS_IN_FLIGHT: usize = 8;
/// At most this many pushes wait their turn for one database; more are dropped.
pub const SENDS_WAITING: usize = 1024;

/// One database's pushes waiting to be sent, each with where to say how many devices it reached, and how many
/// threads are sending them.
#[derive(Default)]
struct Outbox {
    waiting: std::collections::VecDeque<(Push, std::sync::mpsc::Sender<usize>)>,
    senders: usize,
}

/// The outboxes, per database.
static OUTBOXES: std::sync::Mutex<Option<std::collections::HashMap<std::path::PathBuf, Outbox>>> =
    std::sync::Mutex::new(None);

fn outboxes(
) -> std::sync::MutexGuard<'static, Option<std::collections::HashMap<std::path::PathBuf, Outbox>>> {
    OUTBOXES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether every push queued for `roots` has been sent or given up, so none is still on its way.
pub fn nothing_in_flight(roots: &StorageRoots) -> bool {
    outboxes()
        .as_ref()
        .and_then(|boxes| boxes.get(&roots.database()))
        .map_or(true, |outbox| {
            outbox.senders == 0 && outbox.waiting.is_empty()
        })
}

/// Claims and sends `database`'s waiting pushes one after another, until none is left.
fn send_waiting(roots: &StorageRoots, database: &std::path::Path) {
    loop {
        let next = {
            let mut boxes = outboxes();
            let Some(outbox) = boxes.as_mut().and_then(|boxes| boxes.get_mut(database)) else {
                return;
            };
            match outbox.waiting.pop_front() {
                Some(next) => next,
                None => {
                    outbox.senders -= 1;
                    return;
                }
            }
        };
        let (push, tell) = next;
        let event = PushEvent {
            kind: push.kind,
            project_id: &push.project_id,
            run_id: push.run_id.as_deref(),
            event_id: push.event_id.as_deref(),
        };
        // A send that panics must not take its place among the senders with it.
        let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            notify_claiming(roots, &event, push.once.as_deref()).unwrap_or(0)
        }))
        .unwrap_or(0);
        let _ = tell.send(sent);
    }
}

/// A push taken to be sent; [`Sending::join`] waits for it and gives how many devices it reached.
pub struct Sending(std::sync::mpsc::Receiver<usize>);

impl Sending {
    /// Waits for the push to be sent (or found to have nothing to send) and gives how many devices it reached.
    pub fn join(self) -> std::thread::Result<usize> {
        Ok(self.0.recv().unwrap_or(0))
    }
}

/// A [`PushEvent`] that owns its ids, so it can be sent from another thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Push {
    pub kind: &'static str,
    pub project_id: String,
    pub run_id: Option<String>,
    pub event_id: Option<String>,
    /// Set when the push goes out at most once ever for what this names (see [`notify_once`]).
    pub once: Option<String>,
}

/// Leaves `push` to be claimed and sent off the caller's thread, so neither a slow or failing push service nor
/// a busy database ever holds up the caller: it waits its turn behind at most [`SENDS_IN_FLIGHT`] sends. The
/// handle gives how many devices were pushed to, for whoever wants to wait; `None` when [`SENDS_WAITING`]
/// pushes are already waiting, and this one is dropped.
pub fn notify_later(roots: &StorageRoots, push: Push) -> Option<Sending> {
    let database = roots.database();
    let (tell, told) = std::sync::mpsc::channel();
    let mut boxes = outboxes();
    let outbox = boxes
        .get_or_insert_with(Default::default)
        .entry(database.clone())
        .or_default();
    if outbox.waiting.len() >= SENDS_WAITING {
        eprintln!("orq-remote: {SENDS_WAITING} pushes are already waiting on the push service; the {} push is dropped", push.kind);
        return None;
    }
    outbox.waiting.push_back((push, tell));
    if outbox.senders < SENDS_IN_FLIGHT {
        let roots = roots.clone();
        let started = std::thread::Builder::new().name("orq-push".into()).spawn({
            let database = database.clone();
            move || send_waiting(&roots, &database)
        });
        match started {
            Ok(_) => outbox.senders += 1,
            // No thread to be had: the push waits for a sender already going, or the next push's.
            Err(error) => eprintln!("orq-remote: a push sender could not be started: {error}"),
        }
    }
    Some(Sending(told))
}

/// The kind of notification a run's event is, if any.
pub fn kind_of(event: &orq_orchestrator::Event) -> Option<&'static str> {
    match event.kind.as_str() {
        "run.needs_input" => Some("needs_input"),
        "run.failed" | "run.blocked" | orq_orchestrator::LEFT_STOPPED => Some("failed"),
        orq_orchestrator::LEFT_FOR_REVIEW => Some("review"),
        "run.launched" | "run.started" => Some("started"),
        "run.completed" => match event
            .payload
            .get("ending")
            .and_then(|ending| ending.as_str())
        {
            Some("failed" | "blocked") => Some("failed"),
            // Merged locally, or pushed with no review at a forge.
            Some("merged" | "pushed") => Some("finished"),
            Some("review_ready") => Some("review"),
            _ => None,
        },
        _ => None,
    }
}

/// What a push's notification shows, and the page it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushText {
    pub title: String,
    pub body: String,
    pub path: String,
}

/// Which page a notification opens.
pub enum PushPage<'a> {
    /// A run's own page, in its project.
    Run {
        project: &'a str,
        run: &'a str,
    },
    /// A run's review, in its project.
    Review {
        project: &'a str,
        run: &'a str,
    },
    /// A project's Queue page.
    Queue {
        project: &'a str,
    },
    Dashboard,
}

impl PushPage<'_> {
    fn path(&self) -> String {
        match self {
            PushPage::Run { project, run } => format!("/projects/{project}/orchestrations/{run}"),
            PushPage::Review { project, run } => format!("/projects/{project}/reviews/{run}"),
            PushPage::Queue { project } => format!("/projects/{project}/queue"),
            PushPage::Dashboard => "/dashboard".to_string(),
        }
    }
}

/// The longest detail (a question, a reason) a notification's body carries, in characters.
const DETAIL_CHARS: usize = 200;

/// The words for a notification of `kind` about `subject` (a feature, or a project for queue kinds), with
/// `detail` (redacted and cut short) as its body when there is one. `stale` tells a review that went out of
/// date from one that is ready.
pub fn push_text(
    kind: &str,
    stale: bool,
    subject: &str,
    detail: Option<&str>,
    page: PushPage,
) -> PushText {
    let (title, fallback) = match kind {
        "needs_input" => (
            format!("{subject} needs your input"),
            "A run is waiting for an answer.",
        ),
        "failed" => (
            format!("{subject} failed"),
            "The run stopped before it finished.",
        ),
        "stalled" => (
            format!("{subject} has stalled"),
            "The run has not moved for a while.",
        ),
        "finished" => (format!("{subject} finished"), "The run is done."),
        "started" => (format!("{subject} started"), "A run began."),
        "review" if stale => (
            format!("{subject}'s review is out of date"),
            "The MR moved on since it was reviewed.",
        ),
        "review" => (
            format!("{subject}'s review is ready"),
            "A review is waiting for you.",
        ),
        "merged" => (format!("{subject}'s MR merged"), "The change is in."),
        "queue_paused" => (
            format!("{subject}'s queue paused"),
            "Nothing more starts until it goes on.",
        ),
        "queue_finished" => (
            format!("{subject}'s queue finished"),
            "Nothing is left to start.",
        ),
        "restarted" => ("Orq restarted".to_string(), "The server is back."),
        _ => (subject.to_string(), ""),
    };
    let body = match detail.map(str::trim).filter(|detail| !detail.is_empty()) {
        Some(detail) => orq_core::redact::redact(detail)
            .chars()
            .take(DETAIL_CHARS)
            .collect(),
        None => fallback.to_string(),
    };
    PushText {
        title,
        body,
        path: page.path(),
    }
}

/// Opens `file` to read it, when it is a regular file: opening anything else, such as a pipe, must not wait.
fn open_regular(file: &std::path::Path) -> Result<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(file)?;
    if !f.metadata()?.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok(f)
}

/// Every event of the events file `file`, and when it was last written as of the end of the read; an error when
/// it is not a regular file or a line of it is not an event.
fn all_events(
    file: &std::path::Path,
) -> Result<(Vec<orq_orchestrator::Event>, std::time::SystemTime)> {
    let f = open_regular(file)?;
    let text = std::io::read_to_string(&f)?;
    let written = f.metadata()?.modified()?;
    let events = text
        .lines()
        .map(|line| serde_json::from_str(line).map_err(Error::from))
        .collect::<Result<_>>()?;
    Ok((events, written))
}

/// How many bytes of `file` are whole lines: up to and with its last newline, so a line still being written
/// is read in full once it ends. Read back from the end a block at a time; 0 when there is none.
fn whole_lines_len(file: &std::path::Path) -> u64 {
    use std::io::{Read, Seek, SeekFrom};
    const BLOCK: u64 = 64 * 1024;
    let Ok(mut f) = open_regular(file) else {
        return 0;
    };
    let Ok(mut end) = f.metadata().map(|meta| meta.len()) else {
        return 0;
    };
    let mut block = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(BLOCK);
        block.clear();
        if f.seek(SeekFrom::Start(start)).is_err()
            || (&mut f).take(end - start).read_to_end(&mut block).is_err()
        {
            return 0;
        }
        if let Some(at) = block.iter().rposition(|b| *b == b'\n') {
            return start + at as u64 + 1;
        }
        end = start;
    }
    0
}

/// How long a running run may record no event and write no log output before it is said to have stalled.
const STALLED_AFTER: std::time::Duration = std::time::Duration::from_secs(45 * 60);
/// How long a quiet run that could not be told about is left alone, so its events are not read at every look.
const LOOK_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// A run that should be moving and is not.
pub(crate) struct QuietRun {
    pub(crate) run_id: String,
    /// The git project id its events name.
    pub(crate) git_project_id: String,
    /// When it last moved, which tells one quiet spell from the next.
    pub(crate) since: std::time::SystemTime,
}

impl QuietRun {
    /// What names this quiet spell, the same after a restart of the server.
    pub(crate) fn spell(&self) -> String {
        let since = self
            .since
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        format!("stalled:{since}")
    }
}

/// When any file of the run's log folder was last written. Links are not followed.
fn last_output(roots: &StorageRoots, run: &str) -> Option<std::time::SystemTime> {
    std::fs::read_dir(orq_core::storage::run_log_dir(&roots.state, run))
        .ok()?
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .filter_map(|meta| meta.modified().ok())
        .max()
}

/// Follows every run's `events.jsonl` from where it was when the watch began, reading only what was appended.
pub struct RunWatch {
    runs: std::path::PathBuf,
    /// How far into each run's events have been read, in bytes.
    read: std::collections::HashMap<String, u64>,
    /// When each run's events were last written, as the latest [`new_events`](Self::new_events) saw them.
    written: Vec<(String, std::time::SystemTime)>,
    /// When each quiet run that could not be told about was last looked into: it is not expected to move, or
    /// its project could not be seen. A new event needs no earlier look, as it starts the quiet time anew.
    put_off: std::collections::HashMap<String, std::time::SystemTime>,
    /// When the events of each run found ended or stopped were last written: only another event sets it going.
    settled: std::collections::HashMap<String, std::time::SystemTime>,
    /// Since when each run was quiet when its stall was last dealt with.
    told: std::collections::HashMap<String, std::time::SystemTime>,
}

impl RunWatch {
    /// A watch that starts after what the runs have already recorded.
    pub fn new(roots: &StorageRoots) -> RunWatch {
        let mut watch = RunWatch {
            runs: roots.state.join("runs"),
            read: Default::default(),
            written: Default::default(),
            put_off: Default::default(),
            settled: Default::default(),
            told: Default::default(),
        };
        for run in orq_orchestrator::RunStore::new(&roots.state)
            .run_ids()
            .unwrap_or_default()
        {
            let len = whole_lines_len(&watch.events_file(&run));
            watch.read.insert(run, len);
        }
        watch
    }

    fn events_file(&self, run: &str) -> PathBuf {
        self.runs.join(run).join("events.jsonl")
    }

    /// The events recorded since the last look, in each run's order. A line still being written waits for the next look.
    pub fn new_events(&mut self, roots: &StorageRoots) -> Vec<orq_orchestrator::Event> {
        use std::io::{Read, Seek, SeekFrom};
        let mut found = Vec::new();
        self.written.clear();
        for run in orq_orchestrator::RunStore::new(&roots.state)
            .run_ids()
            .unwrap_or_default()
        {
            let file = self.events_file(&run);
            // Opening anything but a regular file, such as a pipe, could wait forever.
            let Some(meta) = std::fs::metadata(&file).ok().filter(|meta| meta.is_file()) else {
                continue;
            };
            if let Ok(at) = meta.modified() {
                self.written.push((run.clone(), at));
            }
            let len = meta.len();
            let from = self.read.get(&run).copied().unwrap_or(0);
            if len <= from {
                // A log that shrank was rewritten: what it holds now was seen in some form already.
                self.read.insert(run, len.min(from));
                continue;
            }
            let mut bytes = Vec::new();
            let read = open_regular(&file).and_then(|mut f| {
                f.seek(SeekFrom::Start(from))?;
                f.take(len - from).read_to_end(&mut bytes)
            });
            if read.is_err() {
                continue;
            }
            let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else {
                continue;
            };
            for line in bytes[..end]
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
            {
                if let Ok(event) = serde_json::from_slice::<orq_orchestrator::Event>(line) {
                    found.push(event);
                }
            }
            self.read.insert(run, from + end as u64 + 1);
        }
        found
    }

    /// The runs that should be moving but, at `now`, have been quiet for [`STALLED_AFTER`], less those whose
    /// quiet spell was already [dealt with](Self::dealt_with). Goes over the runs the latest
    /// [`new_events`](Self::new_events) saw, once; a run's events are read only once its files are that old.
    pub(crate) fn quiet_runs(
        &mut self,
        roots: &StorageRoots,
        now: std::time::SystemTime,
    ) -> Vec<QuietRun> {
        use orq_orchestrator::RunPhase;
        let passed = |since, time| now.duration_since(since).is_ok_and(|passed| passed >= time);
        let mut found = Vec::new();
        for (run_id, last_event) in std::mem::take(&mut self.written) {
            let put_off = self.put_off.get(&run_id);
            if !passed(last_event, STALLED_AFTER)
                || put_off.is_some_and(|at| !passed(*at, LOOK_AGAIN_AFTER))
                || self.settled.get(&run_id) == Some(&last_event)
            {
                continue;
            }
            let since = last_output(roots, &run_id).map_or(last_event, |at| at.max(last_event));
            if !passed(since, STALLED_AFTER) || self.told.get(&run_id) == Some(&since) {
                continue;
            }
            let Ok((events, written)) = all_events(&self.events_file(&run_id)) else {
                continue;
            };
            // It moved since the look began, so its quiet time starts anew.
            if written != last_event {
                continue;
            }
            match events.first() {
                Some(first)
                    if orq_orchestrator::expected_to_move(
                        &events,
                        &orq_orchestrator::process_is_alive,
                    ) =>
                {
                    found.push(QuietRun {
                        git_project_id: first.project_id.clone(),
                        run_id,
                        since,
                    })
                }
                // Still running by its events: what it waits for, such as CI, can end without another event.
                _ if matches!(
                    orq_orchestrator::summarize_run(&events).phase,
                    RunPhase::Running | RunPhase::PauseRequested
                ) =>
                {
                    self.put_off(run_id, now)
                }
                _ => {
                    self.settled.insert(run_id, last_event);
                }
            }
        }
        found
    }

    /// Leaves the quiet run `run_id` out of the looks for a while.
    pub(crate) fn put_off(&mut self, run_id: String, now: std::time::SystemTime) {
        self.put_off.insert(run_id, now);
    }

    /// Leaves `run`'s quiet spell out of the next looks.
    pub(crate) fn dealt_with(&mut self, run: QuietRun) {
        self.told.insert(run.run_id, run.since);
    }
}

/// What `/api/push/*` answers: its status and JSON body. The caller has already judged the request's
/// credentials; this only reads the request.
pub fn route(
    roots: &StorageRoots,
    method: &str,
    path: &str,
    body: &[u8],
) -> (u16, serde_json::Value) {
    use serde_json::json;
    let refuse = |code: u16, why: &str| (code, json!({ "error": why }));
    let open = || {
        orq_core::store::Store::open(&roots.database())
            .map_err(|_| refuse(500, "the push settings could not be opened"))
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let rest = path.strip_prefix("/api/push/").unwrap_or("");
    match (method, rest) {
        ("GET", "key") => match vapid_public_key(roots) {
            Ok(key) => (200, json!({ "public_key": key })),
            Err(_) => refuse(500, "the server's push key could not be read"),
        },
        ("GET", "subscriptions") => match open().and_then(|store| {
            store
                .push_subscriptions()
                .map_err(|_| refuse(500, "the subscriptions could not be read"))
        }) {
            Ok(devices) => (
                200,
                json!({ "subscriptions": devices.iter().map(|d| json!({ "id": d.id, "label": d.label, "created_at": d.created_at })).collect::<Vec<_>>() }),
            ),
            Err(failure) => failure,
        },
        ("POST", "subscriptions") => {
            let Ok(request) = serde_json::from_slice::<serde_json::Value>(body) else {
                return refuse(400, "the request body is not JSON");
            };
            let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
            let (Some(endpoint), Some(p256dh), Some(auth)) = (
                text(&request["endpoint"]),
                text(&request["keys"]["p256dh"]),
                text(&request["keys"]["auth"]),
            ) else {
                return refuse(400, "a subscription needs an endpoint and keys");
            };
            let candidate = Subscription {
                endpoint,
                p256dh,
                auth,
            };
            if endpoint_origin(&candidate.endpoint).is_none()
                || candidate.endpoint.len() > 2048
                || encrypt(&candidate, b"").is_err()
            {
                return refuse(400, "that is not a push subscription this server can use");
            }
            let label: String = request["label"]
                .as_str()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            let label = if label.trim().is_empty() {
                "A device".to_string()
            } else {
                label
            };
            let new = orq_core::store::push::NewSubscription {
                endpoint: candidate.endpoint,
                p256dh: candidate.p256dh,
                auth: candidate.auth,
                label,
            };
            match open().and_then(|store| {
                store
                    .add_push_subscription(&new, now)
                    .map_err(|_| refuse(500, "the subscription could not be stored"))
            }) {
                Ok(id) => (201, json!({ "id": id })),
                Err(failure) => failure,
            }
        }
        ("POST", test) if test.starts_with("subscriptions/") && test.ends_with("/test") => {
            let Ok(id) = test["subscriptions/".len()..test.len() - "/test".len()].parse::<i64>()
            else {
                return refuse(404, "not found");
            };
            let Ok(store) = orq_core::store::Store::open(&roots.database()) else {
                return refuse(500, "the push settings could not be opened");
            };
            let Some(device) = store
                .push_subscriptions()
                .ok()
                .and_then(|all| all.into_iter().find(|d| d.id == id))
            else {
                return refuse(404, "not found");
            };
            match deliver(roots, &store, &device, br#"{"kind":"test"}"#) {
                Ok(()) => (200, json!({ "sent": true })),
                Err(error) => (200, json!({ "sent": false, "error": error.to_string() })),
            }
        }
        ("DELETE", id) if id.starts_with("subscriptions/") => {
            let Some(id) = id["subscriptions/".len()..].parse::<i64>().ok() else {
                return refuse(404, "not found");
            };
            match open().and_then(|store| {
                store
                    .remove_push_subscription(id)
                    .map_err(|_| refuse(500, "the subscription could not be removed"))
            }) {
                Ok(true) => (200, json!({ "removed": true })),
                Ok(false) => refuse(404, "not found"),
                Err(failure) => failure,
            }
        }
        ("GET", "kinds") => match open().and_then(|store| {
            kinds_reply(&store).map_err(|_| refuse(500, "the notification kinds could not be read"))
        }) {
            Ok(reply) => (200, reply),
            Err(failure) => failure,
        },
        ("PUT", "kinds") => {
            let Ok(serde_json::Value::Object(request)) =
                serde_json::from_slice::<serde_json::Value>(body)
            else {
                return refuse(400, "the request body is not a JSON object");
            };
            let mut changes = Vec::with_capacity(request.len());
            for (kind, on) in &request {
                let (Some(kind), Some(on)) = (KINDS.iter().find(|k| *k == kind), on.as_bool())
                else {
                    return refuse(
                        400,
                        "each entry must be a notification kind switched true or false",
                    );
                };
                changes.push((*kind, on));
            }
            let changed = open().and_then(|store| {
                store
                    .set_push_kinds(&changes)
                    .and_then(|()| kinds_reply(&store))
                    .map_err(|_| refuse(500, "the notification kinds could not be saved"))
            });
            match changed {
                Ok(reply) => (200, reply),
                Err(failure) => failure,
            }
        }
        ("GET", "mutes") => match open().and_then(|store| {
            store
                .push_muted_projects()
                .map_err(|_| refuse(500, "the muted projects could not be read"))
        }) {
            Ok(muted) => (200, json!({ "muted": muted })),
            Err(failure) => failure,
        },
        (method @ ("PUT" | "DELETE"), project) if project.starts_with("mutes/") => {
            let project = &project["mutes/".len()..];
            if !is_project_id(project) {
                return refuse(400, "that is not a project id");
            }
            let muted = method == "PUT";
            match open().and_then(|store| {
                store
                    .set_push_project_muted(project, muted)
                    .map_err(|_| refuse(500, "the project could not be muted or unmuted"))
            }) {
                Ok(()) => (200, json!({ "project": project, "muted": muted })),
                Err(failure) => failure,
            }
        }
        _ => refuse(404, "not found"),
    }
}

/// Every kind, in Settings' order, with whether it is on: its choice, or its default when never chosen.
fn kinds_reply(store: &orq_core::store::Store) -> Result<serde_json::Value> {
    let choices = store.push_kind_choices()?;
    let kinds = KINDS.iter().map(|kind| {
        let enabled = choices
            .iter()
            .find(|(chosen, _)| chosen == kind)
            .map_or(!OFF_BY_DEFAULT.contains(kind), |(_, on)| *on);
        serde_json::json!({ "kind": kind, "enabled": enabled })
    });
    Ok(serde_json::json!({ "kinds": kinds.collect::<Vec<_>>() }))
}

/// A project id as orq makes them: letters, digits, `-`, `_` and `.`, at most 128 characters.
fn is_project_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The public half, as a browser's `applicationServerKey` takes it: the uncompressed point, base64url.
pub fn vapid_public_key(roots: &StorageRoots) -> Result<String> {
    let key = vapid_key(roots)?;
    Ok(base64url_encode(
        key.verifying_key().to_encoded_point(false).as_bytes(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Step {
        Write,
        Sync,
        Link,
    }

    /// Real file operations, except that `fail` breaks: a write stops halfway, a sync or link is refused.
    struct Faulty {
        fail: Step,
        reached: RefCell<Vec<Step>>,
    }

    impl Faulty {
        fn injected(&self, step: Step) -> Result<()> {
            self.reached.borrow_mut().push(step);
            if step == self.fail {
                Err(Error::other(format!("injected {step:?} failure")))
            } else {
                Ok(())
            }
        }
    }

    impl ScratchOps for Faulty {
        fn write(&self, out: &mut std::fs::File, contents: &[u8]) -> Result<()> {
            if self.fail == Step::Write {
                out.write_all(&contents[..contents.len() / 2])?;
            } else {
                out.write_all(contents)?;
            }
            self.injected(Step::Write)
        }
        fn sync(&self, out: &std::fs::File) -> Result<()> {
            out.sync_all()?;
            self.injected(Step::Sync)
        }
        fn link(&self, scratch: &Path, file: &Path) -> Result<()> {
            self.injected(Step::Link)?;
            std::fs::hard_link(scratch, file)
        }
    }

    fn roots(label: &str) -> StorageRoots {
        let base = orq_test_support::process_temp_dir()
            .join(format!("orq-web-push-unit-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let roots = StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        roots.create_all().unwrap();
        roots
    }

    fn left(roots: &StorageRoots) -> Vec<std::ffi::OsString> {
        std::fs::read_dir(&roots.config)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect()
    }

    #[test]
    fn a_failed_write_sync_or_link_reaches_the_caller_leaves_nothing_behind_and_a_later_use_makes_the_key(
    ) {
        for fail in [Step::Write, Step::Sync, Step::Link] {
            let roots = roots(&format!("{fail:?}"));
            let faulty = Faulty {
                fail,
                reached: RefCell::new(Vec::new()),
            };

            let error =
                vapid_key_with(&roots, &faulty).expect_err("the failure reaches the caller");
            assert_eq!(error.to_string(), format!("injected {fail:?} failure"));
            assert_eq!(
                faulty.reached.borrow().last(),
                Some(&fail),
                "the failing step was reached and nothing ran after it"
            );
            assert_eq!(
                left(&roots),
                Vec::<std::ffi::OsString>::new(),
                "{fail:?}: no key and no scratch file"
            );

            let key = vapid_key(&roots).expect("a later use makes the key");
            assert_eq!(
                vapid_key(&roots).unwrap(),
                key,
                "{fail:?}: the key made later is the one kept"
            );
            assert_eq!(
                left(&roots),
                vec![std::ffi::OsString::from("vapid-key")],
                "{fail:?}: only the key is left"
            );
            let _ = std::fs::remove_dir_all(roots.config.parent().unwrap());
        }
    }

    /// Makes a run that started a stage just now; its events file.
    fn started_run(roots: &StorageRoots) -> PathBuf {
        let run = roots.state.join("runs/run-1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("run.json"), "{}").unwrap();
        let events = run.join("events.jsonl");
        let started = orq_orchestrator::Event {
            schema_version: 1,
            event_id: "run-1-0".into(),
            run_id: "run-1".into(),
            project_id: "alpha".into(),
            feature_id: "COM-01".into(),
            kind: "stage.started".into(),
            stage: Some("implement".into()),
            attempt: 1,
            occurred_at: "2026-12-01T10:00:00Z".into(),
            payload: serde_json::json!({}),
        };
        let line = serde_json::to_string(&started).unwrap();
        std::fs::write(&events, line + "\n").unwrap();
        events
    }

    #[test]
    fn events_replaced_by_a_pipe_during_a_look_do_not_hold_it_up() {
        let roots = roots("swapped-pipe");
        let events = started_run(&roots);
        let mut watch = RunWatch::new(&roots);
        watch.new_events(&roots);
        std::fs::remove_file(&events).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&events).status();
        assert!(made.unwrap().success());

        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let now = std::time::SystemTime::now() + STALLED_AFTER;
            let _ = tell.send(watch.quiet_runs(&roots, now).len());
        });
        let quiet = told.recv_timeout(std::time::Duration::from_secs(20));
        assert_eq!(quiet, Ok(0), "the look opened the pipe and never came back");
    }

    #[test]
    fn a_run_that_moves_during_a_look_is_quiet_only_from_then_on() {
        let roots = roots("moved-during-look");
        let events = started_run(&roots);
        let mut watch = RunWatch::new(&roots);
        watch.new_events(&roots);
        let moved = std::time::SystemTime::now() + STALLED_AFTER;
        let file = std::fs::File::options().append(true).open(&events).unwrap();
        file.set_modified(moved).unwrap();
        assert_eq!(watch.quiet_runs(&roots, moved).len(), 0);

        watch.new_events(&roots);
        assert_eq!(watch.quiet_runs(&roots, moved + STALLED_AFTER).len(), 1);
        let _ = std::fs::remove_dir_all(roots.config.parent().unwrap());
    }
}
