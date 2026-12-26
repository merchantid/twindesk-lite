// TwinDesk Lite. GPL-3.0. The protocol of TwinDesk (docs/protocol.md): discovery, pairing, session.
use crate::app::*;
use crate::kvm::Side;
use crate::log;
use crate::win::In;

/// What this computer says it is, in the protocol.
pub const OS: &str = if cfg!(windows) { "win" } else { "mac" };
use crate::{files, web};
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, Notify};
use tokio::time::{interval, sleep, timeout, timeout_at};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub const PORT: u16 = 47800;
const UDP_PORT: u16 = 47801;
const SILENT_MS: u64 = 8000;
const CLIP_MAX: usize = 256 * 1024;

type Ws = WebSocketStream<TlsStream<TcpStream>>;

/// Why a connection ended or didn't start: the protocol's error code, and words for the person.
#[derive(Debug)]
pub struct Fail { pub code: String, pub text: String }
fn fail(code: &str, text: impl Into<String>) -> Fail { Fail { code: code.into(), text: text.into() } }

fn words(m: &Value) -> Fail {
    let code = m["code"].as_str().unwrap_or("error");
    let text = match code {
        "version_mismatch" => "Versi TwinDesk di komputer lain berbeda. Perbarui keduanya.",
        "bad_token" => "Komputer lain sudah melupakan pasangan ini. Sambungkan lagi.",
        "pair_refused" => "Komputer lain menolak.",
        "pair_timeout" => "Waktu habis. Coba lagi.",
        "busy" => "Komputer lain sedang tersambung ke perangkat lain.",
        "replaced" => "Sambungan diambil alih perangkat lain.",
        "released" => "Diputuskan dari komputer lain.",
        "asleep" => "Komputer lain sedang tidur.",
        _ => "Komputer lain menutup sambungan.",
    };
    fail(code, text)
}

// ---- TLS ----

#[allow(deprecated)] // only says ring has no post-quantum key exchange, nor does the other side
fn crypto() -> Arc<rustls::crypto::CryptoProvider> { Arc::new(rustls::crypto::ring::default_provider()) }

/// One DER value: its tag, the whole of it, what's inside, and what comes after.
fn der(b: &[u8]) -> Option<(u8, &[u8], &[u8], &[u8])> {
    let (tag, first) = (*b.first()?, *b.get(1)? as usize);
    let (head, len) = if first < 0x80 { (2, first) } else {
        let n = first & 0x7f;
        if n == 0 || n > 3 { return None; }
        (2 + n, b.get(2..2 + n)?.iter().fold(0, |l, x| l << 8 | *x as usize))
    };
    Some((tag, b.get(..head + len)?, &b[head..head + len], &b[head + len..]))
}

/// The SubjectPublicKeyInfo of a certificate of any version.
fn public_key(cert: &[u8]) -> Option<&[u8]> {
    let mut rest = der(der(cert)?.2)?.2; // Certificate > TBSCertificate
    if *rest.first()? == 0xA0 { rest = der(rest)?.3; } // the version, absent in version 1
    for _ in 0..5 { rest = der(rest)?.3; } // serial, signature, issuer, validity, subject
    let (tag, key, ..) = der(rest)?;
    (tag == 0x30).then_some(key)
}

/// Certificates are self-signed: the fingerprint is checked by us (paired), or by the two people
/// comparing the code (pairing). The handshake's signature is still really verified.
#[derive(Debug)]
struct Pinned(Arc<rustls::crypto::CryptoProvider>);
impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> { Ok(ServerCertVerified::assertion()) }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { Err(rustls::Error::General("TLS 1.3 only".into())) }
    /// With the certificate's bare key: a Mac's openssl makes X.509 version 1 certificates, which webpki refuses to read.
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        let key = public_key(c).ok_or(rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        rustls::crypto::verify_tls13_signature_with_raw_key(m, &key.into(), d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
}

/// This computer's certificate, made the first time. Sets app.fp.
pub fn identity(app: &App) -> Result<TlsAcceptor, String> {
    if app.cfg().cert.is_empty() {
        let c = rcgen::generate_simple_self_signed(vec!["twindesk-lite".into()]).map_err(|e| e.to_string())?;
        app.edit(|cfg| { cfg.cert = to_hex(c.cert.der()); cfg.key = to_hex(&c.key_pair.serialize_der()); });
    }
    let (cert, key) = { let c = app.cfg(); (from_hex(&c.cert), from_hex(&c.key)) };
    let (cert, key) = cert.zip(key).ok_or("bad certificate")?;
    let _ = app.fp.set(sha(&cert));
    let conf = ServerConfig::builder_with_provider(crypto()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?.with_no_client_auth().with_single_cert(vec![CertificateDer::from(cert)], PrivatePkcs8KeyDer::from(key).into()).map_err(|e| e.to_string())?;
    Ok(TlsAcceptor::from(Arc::new(conf)))
}

fn ws_config() -> WebSocketConfig { WebSocketConfig::default().max_message_size(Some(16 << 20)).max_frame_size(Some(16 << 20)) }

/// A WebSocket to `at`, and the fingerprint of who answered.
async fn dial(at: SocketAddr) -> Result<(Ws, String), Fail> {
    let no = |why: String| { log!("{at}: {why}"); fail("unreachable", "Komputer lain tidak bisa dijangkau.") };
    timeout(Duration::from_secs(6), async {
        let tcp = TcpStream::connect(at).await.map_err(|e| no(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        let conf = ClientConfig::builder_with_provider(crypto()).with_protocol_versions(&[&rustls::version::TLS13]).map_err(|e| no(e.to_string()))?.dangerous().with_custom_certificate_verifier(Arc::new(Pinned(crypto()))).with_no_client_auth();
        let odd = |why: String| { log!("{at}: {why}"); fail("handshake", "Komputer lain menjawab, tapi sambungan amannya gagal. Rinciannya ada di lite.log.") };
        let tls = TlsConnector::from(Arc::new(conf)).connect(ServerName::from(at.ip()), tcp).await.map_err(|e| odd(e.to_string()))?;
        let fp = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| sha(c)).unwrap_or_default();
        let (ws, _) = tokio_tungstenite::client_async_with_config(format!("wss://{at}/"), TlsStream::from(tls), Some(ws_config())).await.map_err(|e| odd(e.to_string()))?;
        Ok((ws, fp))
    }).await.unwrap_or_else(|_| Err(no("timeout".into())))
}

async fn put(ws: &mut Ws, v: Value) -> Result<(), Fail> {
    ws.send(Message::text(v.to_string())).await.map_err(|_| fail("closed", "Sambungan terputus."))
}

/// The next message; `error` ones come back as a Fail.
async fn next(ws: &mut Ws, until: tokio::time::Instant) -> Result<Value, Fail> {
    loop {
        match timeout_at(until, ws.next()).await {
            Err(_) => return Err(fail("pair_timeout", "Komputer lain tidak menjawab.")),
            Ok(Some(Ok(Message::Text(t)))) => {
                let v: Value = serde_json::from_str(&t).map_err(|_| fail("bad_message", "Jawaban tidak dikenal."))?;
                if v["t"] == "error" { return Err(words(&v)); }
                return Ok(v);
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(_) => return Err(fail("closed", "Sambungan terputus.")),
        }
    }
}

async fn refuse(ws: &mut Ws, code: &str, message: &str) {
    let _ = put(ws, json!({"t": "error", "code": code, "message": message})).await;
    let _ = timeout(Duration::from_secs(1), ws.close(None)).await;
}

fn from_now(s: u64) -> tokio::time::Instant { tokio::time::Instant::now() + Duration::from_secs(s) }
fn str_of(v: &Value, max: usize) -> String { v.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(max).collect() }

/// The code both screens show.
pub fn sas(host_fp: &str, guest_nonce: &str, host_nonce: &str) -> Option<String> {
    let mut b = b"macshare-sas-v1".to_vec();
    for h in [host_fp, guest_nonce, host_nonce] { b.extend(from_hex(h)?); }
    let d = from_hex(&sha(&b))?;
    Some(format!("{:06}", u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000))
}

// ---- pairing ----

fn set_pair(app: &App, f: impl FnOnce(&mut Pair)) { if let Some(p) = app.live().pair.as_mut() { f(p); } }

/// Only one pairing at a time. The receiver gets the person's answer here (true: the code matches).
fn begin_pair(app: &App, host: bool, name: &str) -> Option<mpsc::UnboundedReceiver<bool>> {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut l = app.live();
    if l.pair.as_ref().is_some_and(|p| p.answer.is_some()) { return None; }
    l.pair = Some(Pair { host, phase: "connecting", name: name.into(), code: String::new(), error: String::new(), answer: Some(tx) });
    Some(rx)
}

fn end_pair(app: &App, r: Result<(), Fail>) {
    let mut l = app.live();
    match r {
        Err(f) if f.code != "cancelled" => if let Some(p) = l.pair.as_mut() { p.phase = "failed"; p.error = f.text; p.answer = None; },
        _ => l.pair = None,
    }
}

/// The new other computer (the only one): the one before, if any, is let go.
fn paired(app: &App, p: Peer) {
    log!("paired with {} ({})", p.name, p.os);
    if let Some(s) = app.sess() { s.end("released", "Paired with another computer"); }
    app.edit(|c| c.peer = Some(p));
    let mut l = app.live();
    l.stopped = false;
    l.note.clear();
}

pub fn pair_with(app: Arc<App>, at: SocketAddr, name: String) -> bool {
    let Some(mut answer) = begin_pair(&app, false, &name) else { return false };
    tokio::spawn(async move {
        let r = guest_pair(&app, at, &mut answer).await;
        if let Err(f) = &r { log!("pairing with {at}: {}", f.code); }
        end_pair(&app, r);
        app.poke.notify_one();
    });
    true
}

async fn guest_pair(app: &App, at: SocketAddr, answer: &mut mpsc::UnboundedReceiver<bool>) -> Result<(), Fail> {
    let (mut ws, fp) = dial(at).await?;
    let until = from_now(60);
    let nonce = hex(16);
    let (id, name) = { let c = app.cfg(); (c.id.clone(), c.name.clone()) };
    put(&mut ws, json!({"t": "pair.start", "v": 1, "id": id, "name": name, "os": OS, "commit": sha(&from_hex(&nonce).unwrap())})).await?;
    let m = next(&mut ws, until).await?;
    let theirs = m["nonce"].as_str().filter(|n| m["t"] == "pair.nonce" && n.len() == 32).ok_or(fail("bad_message", "Jawaban tidak dikenal."))?;
    let code = sas(&fp, &nonce, theirs).ok_or(fail("bad_message", "Jawaban tidak dikenal."))?;
    put(&mut ws, json!({"t": "pair.reveal", "nonce": nonce})).await?;
    set_pair(app, |p| { p.phase = "code"; p.code = code; });
    let mut confirmed = false;
    loop {
        let m = tokio::select! {
            m = next(&mut ws, until) => m?,
            a = answer.recv() => {
                if a != Some(true) {
                    let _ = put(&mut ws, json!({"t": "pair.cancel"})).await;
                    let _ = ws.close(None).await;
                    return Err(fail("cancelled", ""));
                }
                if !confirmed { put(&mut ws, json!({"t": "pair.confirm"})).await?; }
                confirmed = true;
                set_pair(app, |p| p.phase = "waiting");
                continue;
            }
        };
        match m["t"].as_str() {
            Some("pair.ok") if confirmed => {
                let secret = m["token"].as_str().filter(|t| t.len() == 64).ok_or(fail("bad_message", "Jawaban tidak dikenal."))?.to_string();
                let name = Some(str_of(&m["macName"], 64)).filter(|n| !n.is_empty()).unwrap_or(at.ip().to_string());
                paired(app, Peer { id: str_of(&m["macId"], 128), name, os: Some(str_of(&m["os"], 16)).filter(|o| !o.is_empty()).unwrap_or("mac".into()), guest: true, secret, address: at.ip().to_string(), port: at.port(), fp });
                let _ = ws.close(None).await;
                return Ok(());
            }
            Some("pair.cancel") => return Err(fail("pair_refused", "Dibatalkan di komputer lain.")),
            _ => {}
        }
    }
}

const TRIES: u32 = 5;
const LOCKED: Duration = Duration::from_secs(300);

async fn host_pair(app: &Arc<App>, ws: &mut Ws, m: Value, ip: IpAddr) {
    {
        let locked = {
            let mut l = app.live();
            l.fails.retain(|_, f| f.1.elapsed() < LOCKED);
            l.fails.get(&ip).is_some_and(|f| f.0 >= TRIES)
        };
        if locked { return refuse(ws, "pair_refused", "Too many failed pairing attempts; wait a few minutes").await; }
    }
    if m["v"] != 1 { return refuse(ws, "version_mismatch", "This PC speaks protocol v1").await; }
    let (id, commit, os) = (str_of(&m["id"], 128), str_of(&m["commit"], 64), str_of(&m["os"], 16));
    if id.is_empty() || from_hex(&commit).is_none_or(|c| c.len() != 32) { return refuse(ws, "bad_message", "pair.start needs id and commit").await; }
    if os == "android" || os == "ios" { return refuse(ws, "pair_refused", "TwinDesk Lite connects computers only").await; }
    let name = Some(str_of(&m["name"], 64)).filter(|n| !n.is_empty()).unwrap_or("PC".into());
    let Some(mut answer) = begin_pair(app, true, &name) else { return refuse(ws, "busy", "Another pairing is in progress").await };
    let r = host_pair_go(app, ws, &mut answer, &commit).await;
    match &r {
        Ok(token) => {
            app.live().fails.remove(&ip);
            paired(app, Peer { id, name, os, guest: false, secret: sha(token.as_bytes()), address: ip.to_string(), port: 0, fp: String::new() });
            let (id, name) = { let c = app.cfg(); (c.id.clone(), c.name.clone()) };
            let _ = put(ws, json!({"t": "pair.ok", "token": token, "macId": id, "macName": name, "os": OS})).await;
            let _ = timeout(Duration::from_secs(5), ws.next()).await; // the other side closes
        }
        Err(f) => {
            app.live().fails.entry(ip).or_insert((0, Instant::now())).0 += 1;
            let code = match f.code.as_str() { "cancelled" => "pair_refused", c => c };
            refuse(ws, code, "Pairing ended").await;
        }
    }
    end_pair(app, r.map(|_| ()));
}

async fn host_pair_go(app: &Arc<App>, ws: &mut Ws, answer: &mut mpsc::UnboundedReceiver<bool>, commit: &str) -> Result<String, Fail> {
    let until = from_now(60);
    let mine = hex(16);
    put(ws, json!({"t": "pair.nonce", "nonce": mine, "os": OS})).await?;
    let m = next(ws, until).await?;
    let bad = || fail("pair_refused", "Kode tidak cocok. Coba lagi.");
    let theirs = m["nonce"].as_str().filter(|n| m["t"] == "pair.reveal" && n.len() == 32).ok_or_else(bad)?;
    if sha(&from_hex(theirs).ok_or_else(bad)?) != commit { return Err(bad()); }
    let code = sas(app.fp(), theirs, &mine).ok_or_else(bad)?;
    set_pair(app, |p| { p.phase = "code"; p.code = code; });
    if app.live().page_seen.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) { web::open(app); }
    let (mut confirmed, mut allowed) = (false, false);
    while !(confirmed && allowed) {
        tokio::select! {
            m = next(ws, until) => match m?["t"].as_str() {
                Some("pair.confirm") => confirmed = true,
                Some("pair.cancel") => return Err(fail("pair_refused", "Dibatalkan di komputer lain.")),
                _ => return Err(fail("bad_message", "Jawaban tidak dikenal.")),
            },
            a = answer.recv() => {
                if a != Some(true) { return Err(fail("cancelled", "")); }
                allowed = true;
                set_pair(app, |p| p.phase = "waiting");
            }
        }
    }
    Ok(hex(32))
}

// ---- the server: the other computer comes to us ----

pub async fn listen(app: &App) -> std::io::Result<TcpListener> {
    let want = env("PORT").and_then(|p| p.parse().ok()).unwrap_or(PORT);
    // The full TwinDesk may be running here: it keeps its port, our beacon says which one is ours.
    let taken = timeout(Duration::from_millis(400), TcpStream::connect((Ipv4Addr::LOCALHOST, want))).await.is_ok_and(|r| r.is_ok());
    let mut l = Err(std::io::ErrorKind::AddrInUse.into());
    for p in (want..want + 1).filter(|_| !taken).chain(47810..47820).chain([0]) {
        l = TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)).await;
        if l.is_ok() { break; }
    }
    let l = l?;
    app.port.store(l.local_addr()?.port(), Ordering::Relaxed);
    Ok(l)
}

pub async fn serve(app: Arc<App>, l: TcpListener, tls: TlsAcceptor) {
    static WAITING: AtomicUsize = AtomicUsize::new(0); // not yet authenticated
    struct One;
    impl Drop for One { fn drop(&mut self) { WAITING.fetch_sub(1, Ordering::Relaxed); } }
    loop {
        let Ok((tcp, from)) = l.accept().await else { sleep(Duration::from_millis(200)).await; continue };
        if WAITING.fetch_add(1, Ordering::Relaxed) >= 16 { WAITING.fetch_sub(1, Ordering::Relaxed); continue; }
        let one = One;
        let (app, tls) = (app.clone(), tls.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            let until = from_now(10);
            let hello = async {
                let tls = tls.accept(tcp).await.ok()?;
                let mut ws = tokio_tungstenite::accept_async_with_config(TlsStream::from(tls), Some(ws_config())).await.ok()?;
                let m = next(&mut ws, until).await.ok()?;
                Some((ws, m))
            };
            let Ok(Some((mut ws, m))) = timeout_at(until, hello).await else { return };
            match m["t"].as_str() {
                Some("pair.start") => host_pair(&app, &mut ws, m, from.ip()).await,
                Some("hello") if m.get("resume").is_none() => {
                    if m["v"] != 1 { return refuse(&mut ws, "version_mismatch", "This PC speaks protocol v1").await; }
                    let peer = app.cfg().peer.clone().filter(|p| !p.guest && m["id"] == p.id.as_str() && sha(m["token"].as_str().unwrap_or("").as_bytes()) == p.secret);
                    let Some(peer) = peer else { return refuse(&mut ws, "bad_token", "Not paired with this computer").await };
                    drop(one);
                    let (id, name) = { let c = app.cfg(); (c.id.clone(), c.name.clone()) };
                    if put(&mut ws, json!({"t": "welcome", "v": 1, "macId": id, "macName": name, "os": OS})).await.is_err() { return; }
                    let f = run(&app, ws, &peer).await;
                    log!("session over: {}", f.code);
                    if app.sess().is_none() { app.live().note = if f.code == "bye" { "Diputuskan dari komputer lain.".into() } else { String::new() }; }
                }
                _ => refuse(&mut ws, "bad_message", "Not allowed before welcome").await,
            }
        });
    }
}

// ---- the guest: we go to the other computer ----

pub async fn keep_connected(app: Arc<App>) {
    let mut tries = 0;
    loop {
        let peer = app.cfg().peer.clone().filter(|p| p.guest);
        let Some(peer) = peer.filter(|_| !app.live().stopped) else { app.poke.notified().await; tries = 0; continue };
        let f = match reach(&app, &peer).await {
            Ok(ws) => { tries = 0; app.live().note.clear(); run(&app, ws, &peer).await }
            Err(f) => f,
        };
        if tries == 0 { log!("{}: {}", peer.name, f.code); }
        if app.cfg().peer.as_ref().map(|p| &p.id) != Some(&peer.id) { continue; } // forgotten or another one meanwhile
        tries += 1;
        let mut wait = tries.min(3);
        {
            let mut l = app.live();
            match f.code.as_str() {
                "replaced" | "released" | "identity" => { l.stopped = true; l.note = f.text; }
                "bad_token" => l.note = f.text,
                "local" | "bye" => l.note.clear(),
                "busy" => { wait = 10; l.note = f.text; }
                _ => l.note = f.text,
            }
        }
        if f.code == "bad_token" { app.edit(|c| c.peer = None); continue; }
        tokio::select! { _ = sleep(Duration::from_secs(wait)) => {}, _ = app.poke.notified() => tries = 0 }
    }
}

async fn reach(app: &App, peer: &Peer) -> Result<Ws, Fail> {
    let seen = app.live().found.get(&peer.id).map(|f| SocketAddr::new(f.address, f.port));
    let saved = peer.address.parse().ok().map(|a: IpAddr| SocketAddr::new(a, peer.port));
    let mut last = fail("unreachable", "Komputer lain tidak ditemukan. Pastikan menyala dan di jaringan yang sama.");
    for at in seen.into_iter().chain(saved.filter(|s| Some(*s) != seen)) {
        let (mut ws, fp) = match dial(at).await { Ok(x) => x, Err(f) => { last = f; continue } };
        if fp != peer.fp { last = fail("identity", "Identitas komputer lain berubah. Lupakan lalu sambungkan lagi."); continue; }
        let (id, name) = { let c = app.cfg(); (c.id.clone(), c.name.clone()) };
        let mut hello = json!({"t": "hello", "v": 1, "id": id, "name": name, "os": OS, "token": peer.secret});
        if std::mem::take(&mut app.live().takeover) { hello["takeover"] = json!(true); }
        put(&mut ws, hello).await?;
        let m = next(&mut ws, from_now(8)).await?;
        if m["t"] != "welcome" { return Err(fail("bad_message", "Jawaban tidak dikenal.")); }
        if at != SocketAddr::new(peer.address.parse().unwrap_or(at.ip()), peer.port) || m["macName"].as_str().is_some_and(|n| n != peer.name) {
            app.edit(|c| if let Some(p) = c.peer.as_mut() { p.address = at.ip().to_string(); p.port = at.port(); if let Some(n) = m["macName"].as_str() { p.name = n.chars().take(64).collect(); } });
        }
        return Ok(ws);
    }
    Err(last)
}

// ---- the session ----

enum Post { Say(String), Close }

pub struct Sess {
    ctl: mpsc::UnboundedSender<Post>,
    bulk: mpsc::Sender<String>,
    rx_at: AtomicU64,
    /// Answers about a file we send: file id -> where they go.
    pub waiters: Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>,
    ended: Mutex<Option<Fail>>,
    stop: Notify,
}

impl Sess {
    pub fn send(&self, v: Value) { let _ = self.ctl.send(Post::Say(v.to_string())); }
    /// File bytes: they wait for the network, and behind everything else.
    pub async fn send_bulk(&self, v: Value) -> bool { self.bulk.send(v.to_string()).await.is_ok() }
    pub fn silent_ms(&self) -> u64 { now_ms().saturating_sub(self.rx_at.load(Ordering::Relaxed)) }
    pub fn end(&self, code: &str, message: &str) {
        self.send(if code == "bye" { json!({"t": "bye"}) } else { json!({"t": "error", "code": code, "message": message}) });
        self.finish(fail("local", ""));
    }
    fn finish(&self, f: Fail) {
        self.ended.lock().unwrap().get_or_insert(f);
        let _ = self.ctl.send(Post::Close);
        self.stop.notify_one();
    }
}

async fn run(app: &Arc<App>, ws: Ws, peer: &Peer) -> Fail {
    let (mut sink, mut stream) = ws.split();
    let (ctl, mut ctl_rx) = mpsc::unbounded_channel();
    let (bulk, mut bulk_rx) = mpsc::channel::<String>(4);
    let s = Arc::new(Sess { ctl, bulk, rx_at: AtomicU64::new(now_ms()), waiters: Default::default(), ended: Mutex::new(None), stop: Notify::new() });
    let writer = tokio::spawn({
        let s = s.clone();
        async move {
            loop {
                // Input first, always: a big file never makes the mouse wait for more than what is on its way.
                let text = tokio::select! { biased; c = ctl_rx.recv() => match c { Some(Post::Say(t)) => t, _ => break }, b = bulk_rx.recv() => match b { Some(t) => t, None => break } };
                if !timeout(Duration::from_secs(10), sink.send(Message::text(text))).await.is_ok_and(|r| r.is_ok()) { s.finish(fail("closed", "Sambungan terputus.")); return; }
            }
            let _ = timeout(Duration::from_secs(1), sink.close()).await;
        }
    });
    if let Some(old) = app.sess.lock().unwrap().replace(s.clone()) { old.end("replaced", "Another connection from this device replaced this one"); }
    log!("connected to {}", peer.name);
    { let mut l = app.live(); l.note.clear(); l.kvm_note.clear(); l.rtt = None; l.want = None; }
    app.input(In::Connected { swap: (peer.os == "mac") != (OS == "mac") });
    let (side, mouse, clip) = { let c = app.cfg(); (c.side, c.mouse, c.clip) };
    if !peer.guest { if let Some(side) = side { s.send(json!({"t": "kvm.layout", "pcSide": side.name(), "along": null})); } }
    s.send(json!({"t": "kvm.link", "on": mouse}));
    s.send(json!({"t": "clip.policy", "accept": clip, "images": false, "queue": false}));

    let mut recv = files::Recv::new(app.clone(), s.clone());
    let mut tick = interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    s.rx_at.store(now_ms(), Ordering::Relaxed);
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if let Some(f) = hear(app, &s, &mut recv, v) { s.finish(f); }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => s.finish(fail("closed", "Sambungan terputus. Menyambung lagi…")),
                Some(Ok(_)) => s.rx_at.store(now_ms(), Ordering::Relaxed),
            },
            _ = tick.tick() => {
                if s.silent_ms() > SILENT_MS { s.finish(fail("silent", "Komputer lain berhenti menjawab. Menyambung lagi…")); }
                else { s.send(json!({"t": "ping", "ts": now_ms()})); }
            }
            _ = s.stop.notified() => break,
        }
    }
    drop(recv); // half-received files go
    s.waiters.lock().unwrap().clear(); // whoever waits hears it's over
    let _ = timeout(Duration::from_millis(1500), writer).await;
    {
        let mut cur = app.sess.lock().unwrap();
        if cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, &s)) { *cur = None; app.input(In::Closed); }
    }
    let f = s.ended.lock().unwrap().take();
    f.unwrap_or(fail("closed", ""))
}

fn hear(app: &Arc<App>, s: &Arc<Sess>, recv: &mut files::Recv, m: Value) -> Option<Fail> {
    match m["t"].as_str().unwrap_or("") {
        "ping" => s.send(json!({"t": "pong", "ts": m["ts"]})),
        "pong" => if let Some(ts) = m["ts"].as_u64() { app.live().rtt = Some(now_ms().saturating_sub(ts)); },
        "bye" => return Some(fail("bye", "")),
        "error" => return Some(words(&m)),
        "clip" => if let Some(t) = m["text"].as_str().filter(|t| !t.is_empty() && t.len() <= CLIP_MAX && app.cfg().clip) { app.input(In::SetClip(t.into())); },
        "clip.request" => app.input(In::AskClip),
        "kvm.layout" => if let Some(side) = m["pcSide"].as_str().and_then(Side::parse) {
            let side = side.opposite();
            if app.cfg().side != Some(side) { app.edit(|c| c.side = Some(side)); app.apply_input(); }
        },
        "file.offer" => recv.offer(&m),
        "file.chunk" => recv.chunk(&m),
        "file.end" => recv.end(&m),
        "file.accept" | "file.refuse" | "file.done" | "file.cancel" => {
            let w = m["id"].as_str().and_then(|id| s.waiters.lock().unwrap().get(id).cloned());
            match w { Some(w) => { let _ = w.send(m); } None => if m["t"] == "file.cancel" { recv.cancel(&m) } }
        }
        t if t.starts_with("k.") || t.starts_with("kvm.") => app.input(In::Net(m)),
        _ => {} // everything the full TwinDesk also does
    }
    None
}

/// The clipboard changed here.
pub fn send_clip(app: &App, t: String) {
    if t.len() <= CLIP_MAX { if let Some(s) = app.sess() { s.send(json!({"t": "clip", "text": t})); } }
}

// ---- discovery ----

pub async fn discover(app: Arc<App>) {
    let sock = loop {
        let make = || -> std::io::Result<UdpSocket> {
            let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
            s.set_reuse_address(true)?;
            // macOS needs this as well before two programs may listen for the same beacons.
            #[cfg(unix)]
            s.set_reuse_port(true)?;
            s.set_broadcast(true)?;
            s.set_nonblocking(true)?;
            s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, UDP_PORT)).into())?;
            UdpSocket::from_std(s.into())
        };
        match make() { Ok(s) => break s, Err(e) => { log!("discovery: {e}"); sleep(Duration::from_secs(5)).await; } }
    };
    let id = app.cfg().id.clone();
    let mut tick = interval(Duration::from_secs(2));
    let (mut n, mut buf) = (0u32, vec![0u8; 4096]);
    let mut nets = vec![];
    let show_self = env("SHOW_SELF").is_some();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if n % 5 == 0 { nets = interfaces(); }
                let mut say = vec![beacon(&app)];
                if n % 5 == 0 && app.sess().is_none() { say.push(json!({"t": "probe", "v": 1, "id": id})); }
                n = n.wrapping_add(1);
                for m in say {
                    let b = m.to_string();
                    for to in nets.iter().map(|i| i.1).chain([Ipv4Addr::BROADCAST]) { let _ = sock.send_to(b.as_bytes(), (to, UDP_PORT)).await; }
                }
                app.live().found.retain(|_, f| f.seen.elapsed() < Duration::from_secs(10));
            }
            // Windows reports an unreachable earlier target here as an error: nothing to do about it.
            r = sock.recv_from(&mut buf) => {
                let Ok((len, from)) = r else { sleep(Duration::from_millis(20)).await; continue };
                let Ok(m) = serde_json::from_slice::<Value>(&buf[..len]) else { continue };
                let from_id = str_of(&m["id"], 128);
                if m["v"] != 1 || from_id.is_empty() || from_id == id { continue; }
                let t = m["t"].as_str().unwrap_or("");
                if t == "probe" { let _ = sock.send_to(beacon(&app).to_string().as_bytes(), from).await; continue; }
                if t != "beacon" && t != "invite" { continue; }
                if !show_self && nets.iter().any(|i| from.ip() == i.0) { continue; } // the full TwinDesk on this very computer
                let os = str_of(&m["os"], 16);
                let port = m["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0);
                if let Some(port) = port.filter(|_| matches!(os.as_str(), "mac" | "win" | "linux")) {
                    let mut l = app.live();
                    if l.found.len() < 64 || l.found.contains_key(&from_id) {
                        let new = l.found.insert(from_id.clone(), Found { name: str_of(&m["name"], 64), os, address: from.ip(), port, seen: Instant::now() }).is_none();
                        drop(l);
                        if new && app.sess().is_none() && app.cfg().peer.as_ref().is_some_and(|p| p.guest && p.id == from_id) { app.poke.notify_one(); }
                    }
                }
                // Connect was pressed on the other computer. Only ever leads to the paired one, by its certificate.
                if (t == "invite" || m["want"] == id.as_str()) && app.sess().is_none() && app.cfg().peer.as_ref().is_some_and(|p| p.guest && p.id == from_id) {
                    { let mut l = app.live(); l.stopped = false; l.takeover = true; }
                    app.poke.notify_one();
                }
            }
        }
    }
}

fn card(app: &App, t: &str) -> Value {
    let c = app.cfg();
    json!({"t": t, "v": 1, "id": c.id, "name": c.name, "port": app.port.load(Ordering::Relaxed), "fp": app.fp(), "os": OS})
}
fn beacon(app: &App) -> Value {
    let mut b = card(app, "beacon");
    b["role"] = json!("host");
    if let Some((id, _)) = app.live().want.as_ref().filter(|w| w.1.elapsed() < Duration::from_secs(10)) { b["want"] = json!(id); }
    b
}

/// Asks the paired computer, which is the one that connects, to come. The invite is for the full TwinDesk; when that
/// runs on the same computer as a Lite it may get what was meant for the Lite, so our beacon says it too.
pub async fn invite(app: &App, id: &str) -> bool {
    let ip = { let mut l = app.live(); l.want = Some((id.into(), Instant::now())); l.found.get(id).map(|f| f.address) };
    let Some(ip) = ip else { return false };
    let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else { return false };
    s.send_to(card(app, "invite").to_string().as_bytes(), (ip, UDP_PORT)).await.is_ok()
}

/// (address, broadcast) of this computer's networks.
fn interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() && !a.ip.is_link_local() => Some((a.ip, Ipv4Addr::from(u32::from(a.ip) | !u32::from(a.netmask)))),
        _ => None,
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_certificates_are_no_panic() {
        let c = rcgen::generate_simple_self_signed(vec!["x".into()]).unwrap();
        let der = c.cert.der();
        assert_eq!(public_key(der).unwrap(), c.key_pair.public_key_der());
        for n in 0..der.len() { let _ = public_key(&der[..n]); let mut d = der.to_vec(); d[n] ^= 0xff; let _ = public_key(&d); }
    }

    /// TDLITE_DIAL=ip:port cargo test dials -- --ignored: only shakes hands, starts no pairing.
    #[tokio::test]
    #[ignore]
    async fn dials_a_real_one() {
        let at = env("DIAL").expect("TDLITE_DIAL").parse().unwrap();
        let (mut ws, fp) = dial(at).await.unwrap();
        assert_eq!(fp.len(), 64);
        let _ = ws.close(None).await;
    }

    /// Against shared/protocol.js of TwinDesk itself, when Node is here.
    #[test]
    fn the_code_is_twindesks() {
        let (fp, a, b) = ("ab".repeat(32), "01".repeat(16), "fe".repeat(16));
        let js = format!("process.stdout.write(require('../shared/protocol.js').sasCode('{fp}','{a}','{b}'))");
        let Ok(o) = std::process::Command::new("node").args(["-e", &js]).output() else { return };
        assert_eq!(sas(&fp, &a, &b).unwrap(), String::from_utf8_lossy(&o.stdout));
    }
}
