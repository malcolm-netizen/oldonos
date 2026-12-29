//! Small HTTP server for title, cover and position, and for what the speakers report.
//!
//! ```text
//! GET /nowplaying.json          all rooms
//! GET /nowplaying/<room>.json   one room
//! GET /cover/<room>             current cover (404 if there is none)
//! NOTIFY /speaker/<room>        only for the speaker of the room: its volume was changed, or somebody has paused it
//! /settings...                  the settings page, with name and password: service/settings_page.rs
//! ```
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::room::Control;
use crate::room::session::RoomParts;
use crate::service::settings_page::{Request, SettingsPage};
use crate::time::lock;

const MAX_REQUEST: u64 = 64 << 10;
const MAX_CLIENTS: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(10);

/// The rooms that run, by room key.
pub type Rooms = Arc<Mutex<BTreeMap<String, RoomView>>>;

#[derive(Clone)]
pub struct RoomView {
    pub parts: Arc<RoomParts>,
    pub control: Arc<Control>,
}

struct Answer {
    status: &'static str,
    content_type: &'static str,
    etag: Option<String>,
    body: Vec<u8>,
}

fn room_json(room: &RoomView, base_url: &str) -> Value {
    let player = &room.parts.player;
    let mut out = json!({"room": player.slug, "zone": player.zone_name, "airplay_name": player.airplay_name});
    let Value::Object(mut now) = room.parts.meta.json() else { return out };
    let cover = now.shift_remove("cover_hash");
    if let Some(out) = out.as_object_mut() {
        out.append(&mut now);
        let url = |hash: &str| format!("{base_url}/cover/{}?v={hash}", player.slug);
        out.insert("cover_url".into(), cover.as_ref().and_then(Value::as_str).map(url).into());
        out.insert("sonos_session".into(), room.control.has_session().into());
    }
    out
}

fn json_answer(value: &Value) -> Answer {
    let body = format!("{value:#}\n").into_bytes();
    Answer { status: "200 OK", content_type: "application/json", etag: None, body }
}

fn answer(rooms: &BTreeMap<String, RoomView>, path: &str, base_url: &str, known_etag: &str) -> Option<Answer> {
    if matches!(path, "/nowplaying.json" | "/nowplaying") {
        return Some(json_answer(&rooms.iter().map(|(slug, r)| (slug.clone(), room_json(r, base_url))).collect()));
    }
    let room = |name: &str| rooms.get(name.strip_suffix(".json").unwrap_or(name));
    if let Some(name) = path.strip_prefix("/nowplaying/") {
        return Some(json_answer(&room_json(room(name)?, base_url)));
    }
    let cover = room(path.strip_prefix("/cover/")?)?.parts.meta.cover()?;
    let etag = format!("\"{}\"", cover.hash);
    let (status, body) =
        if etag == known_etag { ("304 Not Modified", Vec::new()) } else { ("200 OK", cover.data.clone()) };
    Some(Answer { status, content_type: cover.content_type, etag: Some(etag), body })
}

/// Never kept by a browser, never inside the page of somebody else, and without the permission for others the rest has.
fn serve_settings(mut stream: &TcpStream, page: &SettingsPage, request: &Request) -> io::Result<()> {
    let (status, content_type, body) = page.answer(request);
    let ask = if status.starts_with("401") { "WWW-Authenticate: Basic realm=\"oldonos\", charset=\"UTF-8\"\r\n" } else { "" };
    let mut out = format!(
        "HTTP/1.0 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{ask}\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; \
         script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if request.method != "HEAD" {
        out.extend(body);
    }
    stream.write_all(&out)
}

fn serve(stream: &TcpStream, own: SocketAddr, rooms: &Rooms, page: &SettingsPage) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut reader = BufReader::new(stream.take(MAX_REQUEST));
    let mut lines = reader.by_ref().lines();
    let first = lines.next().unwrap_or_else(|| Ok(String::new()))?;
    let mut words = first.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let (mut host, mut etag, mut length) = (own.to_string(), String::new(), 0);
    let mut request = Request { method: method.into(), ..Request::default() };
    for line in lines {
        let line = line?;
        let Some((name, value)) = line.split_once(':') else { break };
        match name.to_ascii_lowercase().as_str() {
            "host" => host = value.trim().into(),
            "if-none-match" => etag = value.trim().into(),
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "authorization" => request.authorization = value.trim().into(),
            "origin" => request.origin = value.trim().into(),
            "content-type" => request.content_type = value.trim().into(),
            _ => {}
        }
    }
    let path = path.split('?').next().unwrap_or("");
    if path.starts_with("/settings") {
        (request.path, request.host) = (path.into(), host);
        reader.take(length).read_to_end(&mut request.body)?;
        return serve_settings(stream, page, &request);
    }
    let found = match method {
        "GET" | "HEAD" => {
            let rooms = lock(rooms).clone();
            answer(&rooms, path, &format!("http://{host}"), &etag)
        }
        "NOTIFY" => {
            let mut body = Vec::new();
            reader.take(length).read_to_end(&mut body)?;
            let room = path.strip_prefix("/speaker/").and_then(|slug| lock(rooms).get(slug).cloned());
            let taken = room.is_some_and(|r| r.parts.knob.report(stream.peer_addr().map_or(own.ip(), |a| a.ip()), &String::from_utf8_lossy(&body)));
            taken.then(|| Answer { status: "200 OK", content_type: "text/plain", etag: None, body: Vec::new() })
        }
        _ => None,
    };
    let answer = found.unwrap_or(Answer {
        status: "404 Not Found",
        content_type: "text/plain",
        etag: None,
        body: b"not found\n".to_vec(),
    });
    let etag = answer.etag.map_or(String::new(), |e| format!("ETag: {e}\r\n"));
    let mut out = format!(
        "HTTP/1.0 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\n\
         Access-Control-Allow-Origin: *\r\n{etag}\r\n",
        answer.status,
        answer.content_type,
        answer.body.len()
    )
    .into_bytes();
    if method != "HEAD" {
        out.extend(answer.body);
    }
    let mut stream = stream;
    stream.write_all(&out)
}

/// -> the port it listens on
pub fn start(ip: Ipv4Addr, port: u16, rooms: Rooms, page: Arc<SettingsPage>) -> io::Result<u16> {
    let listener = TcpListener::bind((ip, port))?;
    let own = listener.local_addr()?;
    let clients = Arc::new(AtomicUsize::new(0));
    thread::Builder::new().name("http".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_millis(100)); // e.g. too many open files
                continue;
            };
            if clients.fetch_add(1, Relaxed) >= MAX_CLIENTS {
                clients.fetch_sub(1, Relaxed);
                continue;
            }
            let (rooms, page, count) = (rooms.clone(), page.clone(), clients.clone());
            let serving = thread::Builder::new().name("http".into()).spawn(move || {
                let _ = serve(&stream, own, &rooms, &page); // the client went away
                count.fetch_sub(1, Relaxed);
            });
            if serving.is_err() {
                clients.fetch_sub(1, Relaxed);
            }
        }
    })?;
    Ok(own.port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::Room;
    use crate::room::tests::context;
    use crate::room::volume::tests::event;
    use crate::room::volume::Knob;
    use crate::service::login::{tests::basic, Login};
    use crate::speakers::plan::Player;
    use crate::track::metadata::tests::COVER;
    use crate::track::nowplaying::NowPlaying;
    use crate::track::nowplaying::tests::play_track;

    #[test]
    fn answers() {
        let (dir, ctx, _) = context();
        let rooms = Rooms::default();
        for slug in ["office", "kitchen"] {
            let player = Player {
                slug: slug.into(),
                uuid: slug.into(),
                zone_name: slug.into(),
                airplay_name: format!("{slug} Sonos"),
                ip: None,
                with_sub: false,
                model: String::new(),
            };
            let meta = Arc::new(NowPlaying::new(ctx.time.clone()));
            let parts = Arc::new(RoomParts { player, ring: Arc::default(), frames: Arc::default(), knob: Knob::default(), meta });
            let control = Room::start(ctx.clone(), parts.clone()).unwrap().control;
            lock(&rooms).insert(slug.into(), RoomView { parts, control });
        }
        play_track(&lock(&rooms)["office"].parts.meta);
        let port = start(Ipv4Addr::LOCALHOST, 0, rooms.clone(), Arc::new(SettingsPage::new(dir.0.clone(), Default::default()))).unwrap();
        let ask = |request: &str| {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream.write_all(format!("{request}\r\n\r\n").as_bytes()).unwrap();
            let mut out = Vec::new();
            stream.read_to_end(&mut out).unwrap();
            out
        };
        let json = |path: &str| -> Value {
            let answer = String::from_utf8(ask(&format!("GET {path} HTTP/1.1\r\nHost: bridge:7099"))).unwrap();
            assert!(answer.contains("Content-Type: application/json"));
            serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
        };
        let all = json("/nowplaying.json");
        assert_eq!((&all["kitchen"]["title"], &all["kitchen"]["cover_url"]), (&Value::Null, &Value::Null));
        let office = json("/nowplaying/office.json?x=1");
        assert_eq!(office, all["office"]);
        assert_eq!((&office["artist"], &office["sonos_session"]), (&json!("Some Artist"), &json!(false)));
        let url = office["cover_url"].as_str().unwrap();
        assert!(url.starts_with("http://bridge:7099/cover/office?v="));
        assert!(ask("GET /cover/office HTTP/1.0").ends_with(COVER));
        let etag = url.split_once("v=").unwrap().1;
        let known = ask(&format!("GET /cover/office HTTP/1.0\r\nIf-None-Match: \"{etag}\""));
        assert!(known.starts_with(b"HTTP/1.0 304") && known.ends_with(b"\r\n\r\n"));
        assert!(ask("HEAD /cover/office HTTP/1.0").ends_with(b"\r\n\r\n"));
        for path in ["/cover/kitchen", "/nowplaying/nope.json", "/etc/passwd", "/cover/../x", "/"] {
            assert!(ask(&format!("GET {path} HTTP/1.0")).starts_with(b"HTTP/1.0 404"), "{path}");
        }
        let event = event(Some(33), Some(false));
        let notify = |slug: &str| ask(&format!("NOTIFY /speaker/{slug} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{event}", event.len()));
        assert!(notify("office").starts_with(b"HTTP/1.0 404"), "nobody listens");
        lock(&rooms)["office"].parts.knob.listen_to(Some(Ipv4Addr::LOCALHOST));
        assert!(notify("office").starts_with(b"HTTP/1.0 200") && notify("nope").starts_with(b"HTTP/1.0 404"));
        assert_eq!(lock(&rooms)["office"].parts.knob.take().unwrap().or(None), Some(33));
        assert!(ask("").starts_with(b"HTTP/1.0 404"));
        let settings = |more: &str| String::from_utf8(ask(&format!("GET /settings HTTP/1.1\r\nHost: b{more}"))).unwrap();
        assert!(settings("").starts_with("HTTP/1.0 404"));
        Login::new("admin", "long enough").unwrap().save(&dir.0).unwrap();
        let refused = settings("");
        assert!(refused.starts_with("HTTP/1.0 401") && refused.contains("WWW-Authenticate: Basic") && !refused.contains("Allow-Origin"));
        assert!(settings(&format!("\r\nAuthorization: {}", basic("admin", "long enough"))).ends_with("</html>\n"));
    }
}
