//! HTTP API on 127.0.0.1: a Sonar-compatible subset (for clients written for Sonar),
//! the native /api/v1 endpoints and the mixer page.

use crate::config::{self, ALL_CHANNELS, OUTPUT_CHANNELS};
use crate::engine::{Cmd, State};
use serde_json::{Value, json};
use std::io::Read;
use std::sync::mpsc::Sender;
use tiny_http::{Header, Method, Request, Response, Server};
use windows::Win32::Media::Audio::IMMDeviceEnumerator;

const PAGE: &str = include_str!("../ui/index.html");

/// Bind 127.0.0.1:port; fails if another open-sonar (or anything else) already has it.
pub fn bind(port: u16) -> Option<Server> {
    Server::http(format!("127.0.0.1:{port}")).map_err(|e| log!("bind 127.0.0.1:{port} failed: {e}")).ok()
}

pub fn run(server: Server, state: State, tx: Sender<Cmd>, url: &str) {
    let dir = config::dir("LOCALAPPDATA");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("server.json"), json!({ "url": url }).to_string());
    let server = std::sync::Arc::new(server);
    // A few threads, so a slow request (Check everything, a stalled client) does not hold up the rest.
    for _ in 1..4 {
        let (server, state, tx) = (server.clone(), state.clone(), tx.clone());
        let _ = std::thread::Builder::new().name("server".into()).spawn(move || serve(&server, &state, &tx));
    }
    serve(&server, &state, &tx);
}

const MAX_BODY: usize = 64 * 1024;

/// Requests that change something run one at a time.
static CHANGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Answer requests, one after the other.
fn serve(server: &Server, state: &State, tx: &Sender<Cmd>) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let e = crate::audio::enumerator().ok();
    let port = server.server_addr().to_ip().map_or(0, |a| a.port());
    for mut req in server.incoming_requests() {
        if !allowed(header(&req, "Host").as_deref(), header(&req, "Origin").as_deref(), port) {
            respond(req, 403, Reply::Json(json!({ "error": "only this PC's open-sonar page and local programs may use this" })));
            continue;
        }
        if *req.method() == Method::Get && req.url().split('?').next() == Some("/api/v1/events") {
            events(req, state.clone());
            continue;
        }
        let mut body = String::new();
        if req.body_length().is_none_or(|n| n <= MAX_BODY) {
            let _ = req.as_reader().take(MAX_BODY as u64 + 1).read_to_string(&mut body);
        }
        if req.body_length().is_some_and(|n| n > MAX_BODY) || body.len() > MAX_BODY {
            respond(req, 413, Reply::Json(json!({ "error": "body too large" })));
            continue;
        }
        let source = source(&req);
        let answer = {
            let _turn = (*req.method() != Method::Get).then(|| crate::lock(&CHANGING));
            // A panic (logged by the hook) fails this one request, not the server.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(state, tx, e.as_ref(), req.method(), req.url(), &body, &source)))
        };
        let (status, out) = match answer.unwrap_or_else(|_| Err((500, "internal error, see the log".into()))) {
            Ok(v) => (200, v),
            Err((code, msg)) => (code, Reply::Json(json!({ "error": msg }))),
        };
        respond(req, status, out);
    }
}

/// Browsers let any website send requests here. Its own name is then in Origin, or in Host if it
/// made that name point to 127.0.0.1; local programs send no Origin.
fn allowed(host: Option<&str>, origin: Option<&str>, port: u16) -> bool {
    let ours = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    host.is_none_or(|h| ours.iter().any(|o| h.eq_ignore_ascii_case(o))) && origin.is_none_or(|g| ours.iter().any(|o| g.eq_ignore_ascii_case(&format!("http://{o}"))))
}

fn header(req: &Request, name: &'static str) -> Option<String> {
    req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string())
}

/// Event streams open right now, and the most allowed at once.
static STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_STREAMS: usize = 8;

/// GET /api/v1/events: a Server-Sent Events stream on its own thread, so other requests never wait.
fn events(req: Request, state: State) {
    let with_levels = req.url().contains("levels=1");
    use std::sync::atomic::Ordering::SeqCst;
    if STREAMS.fetch_add(1, SeqCst) >= MAX_STREAMS {
        STREAMS.fetch_sub(1, SeqCst);
        return respond(req, 503, Reply::Json(json!({ "error": "too many event streams" })));
    }
    let spawned = std::thread::Builder::new().name("events".into()).spawn(move || {
        let mut w = req.into_writer();
        let _ = stream(&mut *w, &state, with_levels);
        STREAMS.fetch_sub(1, SeqCst);
    });
    if spawned.is_err() {
        STREAMS.fetch_sub(1, SeqCst);
    }
}

/// Write events until the client goes away (a write fails). With `with_levels` also the level meters.
fn stream(w: &mut dyn std::io::Write, state: &State, with_levels: bool) -> std::io::Result<()> {
    use std::time::{Duration, Instant};
    w.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let e = if with_levels { crate::audio::enumerator().ok() } else { None };
    let (mut last_state, mut last_headset, mut last_levels) = (String::new(), String::new(), String::new());
    let (mut seen, mut looked, mut wrote) = (None, Instant::now(), Instant::now());
    for n in 0u64.. {
        let mut out = String::new();
        // Something changed; every 2 s also without a word of it.
        let now = config::touched();
        if seen != Some(now) || looked.elapsed().as_secs() >= 2 {
            (seen, looked) = (Some(now), Instant::now());
            out = changes(state, &mut last_state, &mut last_headset);
        }
        if let Some(e) = e.as_ref().filter(|_| n % 4 == 0) {
            let levels = levels(state, e).to_string();
            if levels != last_levels {
                out += &format!("event: levels\ndata: {levels}\n\n");
                last_levels = levels;
            }
        }
        if out.is_empty() && wrote.elapsed().as_secs() >= 15 {
            out = ": ping\n\n".into(); // also tells us when the client has gone
        }
        if !out.is_empty() {
            w.write_all(out.as_bytes())?;
            w.flush()?;
            wrote = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

/// SSE text for what changed since the last call (empty if nothing did): the headset object
/// and the full state, each compared as serialized JSON so nothing is sent twice.
fn changes(state: &State, last_state: &mut String, last_headset: &mut String) -> String {
    let s = state_json(state).to_string();
    let h = json!(crate::lock(state).headset).to_string();
    let mut out = String::new();
    if h != *last_headset {
        out += &format!("event: headset\ndata: {h}\n\n");
        *last_headset = h;
    }
    if s != *last_state {
        out += &format!("event: state\ndata: {s}\n\n");
        *last_state = s;
    }
    out
}

enum Reply {
    Json(Value),
    Html(&'static str),
    Icon(Vec<u8>),
    Picture(Vec<u8>, &'static str),
}

type Res = Result<Reply, (u16, String)>;

fn respond(req: Request, status: u16, out: Reply) {
    let (body, ctype) = match out {
        Reply::Json(v) => (v.to_string().into_bytes(), "application/json"),
        Reply::Html(s) => (s.as_bytes().to_vec(), "text/html; charset=utf-8"),
        Reply::Icon(b) => (b, "image/x-icon"),
        Reply::Picture(b, ctype) => (b, ctype),
    };
    let r = Response::from_data(body)
        .with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", ctype).unwrap());
    let _ = req.respond(r);
}

/// A text field that may be null (= none). Anything else is a mistake, not "none".
fn text_or_null(v: &Value) -> Result<Option<&str>, (u16, String)> {
    if v.is_null() || v.is_string() { Ok(v.as_str()) } else { Err(bad("expected text or null")) }
}

fn bad(msg: &str) -> (u16, String) {
    (400, msg.to_string())
}

/// Who sent a request, for the log: the mixer page (browsers send a Referer) or another client.
fn source(req: &Request) -> String {
    match header(req, "Referer") {
        Some(_) => "page".into(),
        None => format!("API, {}", header(req, "User-Agent").unwrap_or_else(|| "no user agent".into())),
    }
}

fn handle(state: &State, tx: &Sender<Cmd>, e: Option<&IMMDeviceEnumerator>, method: &Method, url: &str, body: &str, source: &str) -> Res {
    let path = url.split('?').next().unwrap_or("");
    let parts: Vec<String> = path.trim_matches('/').split('/').map(decode).collect();
    let p: Vec<&str> = parts.iter().map(String::as_str).collect();
    match (method, p.as_slice()) {
        (Method::Get, [""]) => Ok(Reply::Html(PAGE)),
        (Method::Get, ["icon.ico"]) => Ok(Reply::Icon(crate::icon::OWN.to_vec())),

        // ---- Sonar-compatible ----
        (Method::Get, ["mode"]) => Ok(Reply::Json(json!("classic"))),
        (Method::Get, ["volumeSettings", "classic"]) => {
            let st = crate::lock(&state);
            let c = &st.config;
            let v = |ch: &config::Channel| json!({ "classic": { "volume": ch.volume, "muted": ch.muted } });
            Ok(Reply::Json(json!({
                "masters": v(&c.master),
                "devices": {
                    "game": v(&c.channels["game"]), "chatRender": v(&c.channels["chat"]),
                    "media": v(&c.channels["media"]), "aux": v(&c.channels["aux"]),
                    "chatCapture": v(&c.channels["mic"]),
                }
            })))
        }
        (Method::Get, ["classicRedirections"]) => {
            let st = crate::lock(&state);
            let list: Vec<Value> = ALL_CHANNELS
                .iter()
                .map(|ch| json!({ "id": ch, "deviceId": st.config.channels[*ch].device }))
                .collect();
            Ok(Reply::Json(json!(list)))
        }
        (Method::Get, ["audioDevices"]) => {
            let st = crate::lock(&state);
            let dev = |d: &crate::engine::DeviceInfo, flow: &str| {
                json!({ "id": d.id, "friendlyName": d.name, "dataFlow": flow, "role": "none" })
            };
            let mut list: Vec<Value> = st.snapshot.outputs.iter().map(|d| dev(d, "render")).collect();
            list.extend(st.snapshot.inputs.iter().map(|d| dev(d, "capture")));
            Ok(Reply::Json(json!(list)))
        }
        (Method::Put, ["volumeSettings", "classic", ch, what, val]) => {
            let ch = match *ch {
                "Master" | "master" => "master",
                "game" => "game",
                "chatRender" => "chat",
                "media" => "media",
                "aux" => "aux",
                "chatCapture" => "mic",
                _ => return Err(bad("unknown channel")),
            };
            let change = match *what {
                "Volume" => json!({ "volume": val.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(|| bad("bad volume"))? }),
                "Mute" => json!({ "muted": *val == "true" }),
                _ => return Err(bad("expected Volume or Mute")),
            };
            set_channel(state, tx, ch, &change)
        }
        (Method::Put, ["classicRedirections", route, "deviceId", id]) => {
            if !ALL_CHANNELS.contains(route) {
                return Err(bad("unknown redirection"));
            }
            set_channel(state, tx, route, &json!({ "device": id }))
        }

        // ---- native ----
        (Method::Get, ["api", "v1", "state"]) => Ok(Reply::Json(state_json(state))),
        (Method::Get, ["api", "v1", "levels"]) => {
            let e = e.ok_or_else(|| (500, "no audio".to_string()))?;
            if url.contains("micTest=1") && crate::engine::request_mic_test() {
                log!("mic test ({source})");
                let _ = tx.send(Cmd::Wake);
            }
            Ok(Reply::Json(levels(state, e)))
        }
        (Method::Get, ["api", "v1", "doctor"]) => Ok(Reply::Json(crate::doctor::run(state))),
        (Method::Get, ["api", "v1", "headset"]) => Ok(Reply::Json(json!(crate::lock(&state).headset))),
        (Method::Put, ["api", "v1", "channels", ch]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            set_channel(state, tx, ch, &change)?;
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "channels", ch, "device-profile"]) => {
            check_channel(ch)?;
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let device = change.get("device").map(|d| d.as_str().unwrap_or("default").to_string()).ok_or_else(|| bad("expected {\"device\": id|null, \"profile\": id|null}"))?;
            {
                let mut st = crate::lock(state);
                match change.get("profile").and_then(Value::as_str) {
                    Some(id) => {
                        if !st.profiles.iter().any(|p| p.channel == *ch && p.id == id) {
                            return Err((404, "no such profile on this channel".into()));
                        }
                        st.config.device_profiles.entry(ch.to_string()).or_default().insert(device, id.to_string());
                    }
                    None => {
                        if let Some(m) = st.config.device_profiles.get_mut(*ch) {
                            m.remove(&device);
                        }
                    }
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Get, ["api", "v1", "apps", exe, "icon"]) => {
            let path = crate::lock(state).config.app_paths.get(&exe.to_lowercase()).cloned();
            path.and_then(|p| crate::icon::ico(&p)).map(Reply::Icon).ok_or_else(|| (404, "no icon for this app".into()))
        }
        (Method::Put, ["api", "v1", "apps", exe]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let exe = exe.to_lowercase();
            {
                let mut st = crate::lock(&state);
                let own = change.get("profile").map(text_or_null).transpose()?;
                if let Some(Some(id)) = own {
                    let ch = change.get("channel").map_or_else(|| st.config.rules.get(&exe).map(String::as_str), Value::as_str);
                    if !st.profiles.iter().any(|p| Some(p.channel.as_str()) == ch && p.id == id) {
                        return Err((404, "no such profile on this app's channel".into()));
                    }
                }
                match change.get("channel").map(text_or_null).transpose()? {
                    Some(Some(ch)) if OUTPUT_CHANNELS.contains(&ch) => {
                        if st.config.rules.insert(exe.clone(), ch.to_string()).is_some_and(|old| old != ch) {
                            st.config.app_profile.remove(&exe); // profiles belong to a channel
                        }
                        st.config.plays_apart.remove(&exe);
                        st.config.auto_rules.get_or_insert_default().remove(&exe);
                        st.config.unrouted.remove(&exe);
                    }
                    Some(Some(_)) => return Err(bad("channel must be game, chat, media or aux")),
                    Some(None) => {
                        st.config.rules.remove(&exe);
                        st.config.app_profile.remove(&exe);
                        st.config.unrouted.insert(exe.clone());
                    }
                    None => {}
                }
                if let Some(v) = change.get("volume").and_then(Value::as_f64) {
                    let v = (v as f32).clamp(0.0, 1.0);
                    if v >= 1.0 {
                        st.config.app_volume.remove(&exe);
                    } else {
                        st.config.app_volume.insert(exe.clone(), v);
                    }
                }
                match own {
                    Some(Some(id)) => drop(st.config.app_profile.insert(exe, id.to_string())),
                    Some(None) => drop(st.config.app_profile.remove(&exe)),
                    None => {}
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Delete, ["api", "v1", "apps", exe]) => {
            let exe = exe.to_lowercase();
            {
                let mut st = crate::lock(&state);
                st.config.rules.remove(&exe);
                st.config.auto_rules.get_or_insert_default().remove(&exe);
                st.config.app_volume.remove(&exe);
                st.config.app_profile.remove(&exe);
                st.config.unrouted.remove(&exe);
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "default-channel"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let ch = match change.get("channel").map(text_or_null).transpose()? {
                Some(Some(ch)) if OUTPUT_CHANNELS.contains(&ch) => Some(ch.to_string()),
                Some(None) => None,
                _ => return Err(bad("expected {\"channel\": \"game\"|\"chat\"|\"media\"|\"aux\"|null}")),
            };
            {
                let mut st = crate::lock(&state);
                st.config.default_channel = ch;
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Get, ["api", "v1", "profiles", ch]) => {
            check_channel(ch)?;
            Ok(Reply::Json(profile_list(state, ch)))
        }
        (Method::Put, ["api", "v1", "profiles", ch, "selected"]) => {
            check_channel(ch)?;
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let id = change.get("id").and_then(Value::as_str).ok_or_else(|| bad("expected {\"id\": \"...\"}"))?;
            {
                let mut st = crate::lock(&state);
                if !st.profiles.iter().any(|p| p.channel == *ch && p.id == id) {
                    return Err((404, "no such profile on this channel".into()));
                }
                st.config.profile.insert(ch.to_string(), id.to_string());
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(profile_list(state, ch)))
        }
        (Method::Get, ["api", "v1", "profiles", ch, id]) => {
            check_channel(ch)?;
            let st = crate::lock(&state);
            let p = st.profiles.iter().find(|p| p.channel == *ch && p.id == *id).ok_or_else(|| (404, "no such profile".to_string()))?;
            Ok(Reply::Json(p.detail()))
        }
        (Method::Post, ["api", "v1", "profiles", ch]) if *ch != "import" => {
            check_channel(ch)?;
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let from = change.get("from").and_then(Value::as_str).ok_or_else(|| bad("expected {\"from\": id, \"name\": ...}"))?;
            let mut st = crate::lock(&state);
            let src = st.profiles.iter().find(|p| p.channel == *ch && p.id == from).ok_or_else(|| (404, "no such profile".to_string()))?;
            let name = change.get("name").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("{} (copy)", src.name));
            let p = src.copy(&name);
            let out = p.detail();
            st.profiles.push(p);
            crate::profiles::save(&st.profiles);
            Ok(Reply::Json(out))
        }
        (Method::Put, ["api", "v1", "profiles", ch, id]) if *id != "selected" => {
            check_channel(ch)?;
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let out = {
                let mut st = crate::lock(&state);
                let p = st.profiles.iter_mut().find(|p| p.channel == *ch && p.id == *id).ok_or_else(|| (404, "no such profile".to_string()))?;
                if p.source != "user" {
                    return Err((409, "presets and Sonar's profiles are read-only: copy it first".into()));
                }
                p.update(&change).map_err(|e| bad(&e))?;
                let out = p.detail();
                crate::profiles::save(&st.profiles);
                out
            };
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(out))
        }
        (Method::Delete, ["api", "v1", "profiles", ch, id]) => {
            check_channel(ch)?;
            let mut st = crate::lock(&state);
            let i = st.profiles.iter().position(|p| p.channel == *ch && p.id == *id && p.source == "user").ok_or_else(|| (404, "no such user profile".to_string()))?;
            st.profiles.remove(i);
            if st.config.profile.get(*ch).map(String::as_str) == Some(*id) {
                st.config.profile.remove(*ch);
            }
            // Also where it was chosen for one device: that device goes back to the channel's profile.
            if let Some(m) = st.config.device_profiles.get_mut(*ch) {
                m.retain(|_, p| p != id);
            }
            st.config.app_profile.retain(|_, p| p != id);
            st.config.save();
            crate::profiles::save(&st.profiles);
            drop(st);
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(profile_list(state, ch)))
        }
        (Method::Post, ["api", "v1", "profiles", "import"]) => {
            let mut st = crate::lock(&state);
            let list = std::mem::take(&mut st.profiles);
            st.profiles = crate::import_profiles(&mut st.config, list);
            Ok(Reply::Json(json!({ "count": st.profiles.len() })))
        }
        (Method::Get, ["api", "v1", "setups"]) => Ok(Reply::Json(setups_json(state))),
        (Method::Put, ["api", "v1", "setups", name]) => {
            if name.trim().is_empty() {
                return Err(bad("name required"));
            }
            let mut st = crate::lock(&state);
            let devices = ALL_CHANNELS.iter().map(|c| (c.to_string(), st.config.channels[*c].device.clone())).collect();
            st.config.setups.insert(name.trim().to_string(), devices);
            st.config.save();
            drop(st);
            Ok(Reply::Json(setups_json(state)))
        }
        (Method::Post, ["api", "v1", "setups", name, "apply"]) => {
            {
                let mut st = crate::lock(&state);
                let setup = st.config.setups.get(*name).cloned().ok_or_else(|| (404, "no such setup".to_string()))?;
                for (ch, dev) in setup {
                    if let Some(c) = st.config.channels.get_mut(&ch) {
                        c.device = dev;
                    }
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Delete, ["api", "v1", "setups", name]) => {
            let mut st = crate::lock(&state);
            st.config.setups.remove(*name).ok_or_else(|| (404, "no such setup".to_string()))?;
            st.config.save();
            drop(st);
            Ok(Reply::Json(setups_json(state)))
        }
        (Method::Put, ["api", "v1", "eq"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(&state);
                st.config.set_eq(on, source);
                if on {
                    st.config.plays_apart.clear();
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "headset", "settings"]) => {
            let change: crate::config::HeadsetConfig = serde_json::from_str(body).map_err(|e| bad(&format!("body: {e}")))?;
            change.validate().map_err(|e| bad(&e))?;
            let bluetooth = change.bluetooth_on_start.is_some() || change.bluetooth_call_sound.is_some();
            if bluetooth && !crate::lock(state).headset.as_ref().is_some_and(|h| h.settings.has_bluetooth) {
                return Err(bad("the Bluetooth settings need an Arctis Nova 7 dongle that is known to have them"));
            }
            if crate::headset::gg_running() {
                return Err((409, "SteelSeries GG is running: it owns the headset settings. Quit GG first.".into()));
            }
            {
                let mut st = crate::lock(state);
                st.config.headset.merge(&change);
                st.config.save();
                if let Some(h) = &mut st.headset {
                    h.settings.overlay(&change); // the headset confirms in about a second
                }
                crate::headset::queue_writes(change.change_payloads());
            }
            log!("headset settings ({source}): {change:?}");
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Get, ["api", "v1", "gear"]) => Ok(Reply::Json(gear_json(state))),
        (Method::Put, ["api", "v1", "themes", name]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let old = change.get("replaces").map(|o| o.as_str().ok_or_else(|| bad("replaces must be text"))).transpose()?;
            let mut theme: config::Theme = serde_json::from_value(change.clone()).map_err(|_| bad("expected {\"how\": ..., \"colors\": [...]}"))?;
            theme.name = name.trim().into();
            for c in theme.colors.iter_mut().chain(theme.keys.values_mut()) {
                *c = c.trim_start_matches('#').to_lowercase();
            }
            {
                let mut st = crate::lock(state);
                config::put_theme(&mut st.config.themes, old, theme).map_err(|e| bad(&e))?;
                st.config.save();
            }
            Ok(Reply::Json(gear_json(state)))
        }
        (Method::Delete, ["api", "v1", "themes", name]) => {
            {
                let mut st = crate::lock(state);
                let i = st.config.themes.iter().position(|t| t.name == *name).ok_or_else(|| (404, "no such theme".to_string()))?;
                st.config.themes.remove(i);
                st.config.save();
            }
            Ok(Reply::Json(gear_json(state)))
        }
        (Method::Get, ["api", "v1", "community-gifs", file]) => community_gif(file),
        (Method::Put, ["api", "v1", "gear", name, what @ ("light" | "actuation" | "rapid")]) => {
            let name = name.to_string();
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let Some(g) = crate::lock(&crate::gear::GEAR).iter().find(|g| g.name == name).cloned() else {
                return Err((404, format!("no such device: {name}")));
            };
            let known = if *what == "light" { &g.light_keys } else { &g.actuation_keys };
            if known.is_empty() || *what == "rapid" && !g.rapid_known {
                return Err(bad(&format!("open-sonar cannot set {what} on this device")));
            }
            // No "keys" = the whole keyboard.
            let keys: Vec<u8> = match change.get("keys") {
                None => known.clone(),
                Some(k) => serde_json::from_value(k.clone()).ok().filter(|k: &Vec<u8>| k.iter().all(|k| known.contains(k))).ok_or_else(|| bad("keys must be key codes this keyboard has"))?,
            };
            let mut all = crate::lock(state).config.gear.get(&name).cloned().unwrap_or_default();
            // One level for the whole keyboard: colors set for the first time in a profile get it too.
            let has_level = crate::gear::has_level(&g);
            let shared = all.profiles.iter().filter(|_| has_level).find_map(|p| p.light.as_ref()).map(|l| l.brightness);
            let new = all.active_mut();
            // Presets: a value of its own for each key.
            let each = |field: &str| -> Result<Option<Vec<(u8, Value)>>, (u16, String)> {
                let Some(map) = change.get(field) else { return Ok(None) };
                let map = map.as_object().ok_or_else(|| bad(&format!("{field} must be an object")))?;
                let key = |k: &String| k.parse::<u8>().ok().filter(|k| known.contains(k)).ok_or_else(|| bad("keys must be key codes this keyboard has"));
                map.iter().map(|(k, v)| Ok((key(k)?, v.clone()))).collect::<Result<_, _>>().map(Some)
            };
            let tenths = |v: &Value| v.as_f64().filter(|m| (0.1..=4.0).contains(m)).map(|m| (m * 10.0).round() as u8).ok_or_else(|| bad("mm must be 0.1-4.0"));
            let rgb = |v: &Value| v.as_str().map(|c| c.trim_start_matches('#').to_lowercase()).filter(|c| crate::config::parse_rgb(c).is_some()).ok_or_else(|| bad("color must be #rrggbb"));
            if *what == "actuation" {
                let mut set = new.actuation.take().unwrap_or(g.stored_actuation);
                match each("points")? {
                    Some(points) => for (k, mm) in points {
                        set.insert(k, tenths(&mm)?);
                    },
                    None => {
                        let mm = tenths(&change["mm"])?;
                        set.extend(keys.into_iter().map(|k| (k, mm)));
                    }
                }
                new.actuation = Some(set);
            } else if *what == "rapid" {
                // Off for some keys keeps the others; off for all is not the same as never set: the keyboard is told.
                let mut set = new.rapid.take().unwrap_or_default();
                if change.get("off") == Some(&json!(true)) {
                    set.retain(|k, _| !keys.contains(k));
                } else {
                    let mm = tenths(&change["mm"])?;
                    set.extend(keys.into_iter().map(|k| (k, mm)));
                }
                new.rapid = Some(set);
            } else if change.get("off") == Some(&json!(true)) {
                new.light = None;
            } else {
                let mut light = new.light.take().unwrap_or(config::Light { brightness: shared.unwrap_or(100), ..Default::default() });
                if let Some(b) = change.get("brightness") {
                    light.brightness = b.as_u64().filter(|b| *b <= 100).ok_or_else(|| bad("brightness must be 0-100"))? as u8;
                }
                if let Some(c) = change.get("color") {
                    let c = rgb(c)?;
                    light.keys.extend(keys.into_iter().map(|k| (k, c.clone())));
                }
                for (k, c) in each("colors")?.unwrap_or_default() {
                    light.keys.insert(k, rgb(&c)?);
                }
                let brightness = light.brightness;
                new.light = Some(light);
                if has_level {
                    all.set_brightness(brightness);
                }
            }
            if crate::headset::gg_running() {
                return Err((409, "SteelSeries GG is running: it owns the keyboard. Quit GG first.".into()));
            }
            {
                let mut st = crate::lock(state);
                st.config.gear.insert(name, all);
                st.config.save();
            }
            crate::gear::wake();
            Ok(Reply::Json(gear_json(state)))
        }
        (Method::Put, ["api", "v1", "gear", name, "remap"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let keys: Vec<u8> = serde_json::from_value(change["keys"].clone()).ok().filter(|k: &Vec<u8>| !k.is_empty()).ok_or_else(|| bad("keys must be a list of key codes"))?;
            let what = key_action(&change)?;
            let reply = change_gear(state, name, |c, g| {
                for k in keys {
                    crate::remap::check_key(k).map_err(|e| bad(&e))?;
                    if !g.light_keys.contains(&k) {
                        return Err(bad("keys must be key codes this keyboard has"));
                    }
                    match &what {
                        Some(crate::remap::Do::Keys(to)) if *to == [k] => return Err(bad("this key does that already")),
                        Some(d) => drop(c.active_mut().remap.insert(k, d.clone())),
                        None => drop(c.active_mut().remap.remove(&k)),
                    }
                }
                Ok(())
            });
            crate::remap::update(state);
            reply
        }
        (Method::Put, ["api", "v1", "remaps"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": true|false}"))?;
            {
                let mut st = crate::lock(state);
                log!("remaps -> {on} ({source})");
                st.config.remaps_on = on;
                st.config.save();
            }
            crate::remap::update(state);
            Ok(Reply::Json(gear_json(state)))
        }
        (Method::Put, ["api", "v1", "key-actions"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let combo = change["keys"].as_str().ok_or_else(|| bad("expected {\"keys\": \"Ctrl+Alt+P\", \"do\": {...} or null}"))?;
            let what = key_action(&change)?;
            {
                let mut st = crate::lock(state);
                crate::hotkeys::put_own(&mut st.config, combo, what, change["replaces"].as_str()).map_err(|e| bad(&e))?;
                st.config.save();
            }
            crate::tray::reload_hotkeys();
            crate::remap::update(state);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Get, ["api", "v1", "gear", name, "screen"]) => {
            let c = crate::lock(state).config.gear.get(*name).cloned().unwrap_or_default();
            Ok(Reply::Json(json!(c.profiles[c.find(&c.active).unwrap_or(0)].screen)))
        }
        (Method::Put, ["api", "v1", "gear", name, "screen"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            change_gear(state, name, |c, g| {
                if !crate::gear::has_screen(g) {
                    return Err(bad("open-sonar knows no screen on this device"));
                }
                let p = c.active_mut();
                p.screen = p.screen.with(&change).map_err(|e| bad(&e))?;
                Ok(())
            })
        }
        (Method::Post, ["api", "v1", "gear", name, "profiles"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let new = change["name"].as_str().ok_or_else(|| bad("expected {\"name\": text, \"from\": profile (optional)}"))?;
            change_gear(state, name, |c, _| {
                let from = match &change["from"] {
                    Value::Null => None,
                    f => Some(f.as_str().and_then(|f| c.find(f)).ok_or_else(|| (404, "no such profile to copy".to_string()))?),
                };
                c.create(new, from).map_err(|e| bad(&e))
            })
        }
        (Method::Put, ["api", "v1", "gear", name, "profiles", profile]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            change_gear(state, name, |c, _| {
                let i = c.find(profile).ok_or_else(no_profile)?;
                if let Some(n) = change.get("name") {
                    c.rename(i, n.as_str().ok_or_else(|| bad("name must be text"))?).map_err(|e| bad(&e))?;
                }
                if let Some(a) = change.get("apps") {
                    let apps: Vec<String> = serde_json::from_value(a.clone()).map_err(|_| bad("apps must be a list of exe names"))?;
                    c.link(i, &apps).map_err(|e| bad(&e))?;
                }
                match change.get("active") {
                    None => {}
                    Some(Value::Bool(true)) => c.active = c.profiles[i].name.clone(),
                    Some(_) => return Err(bad("active can only be set to true: make another profile active instead")),
                }
                Ok(())
            })
        }
        (Method::Delete, ["api", "v1", "gear", name, "profiles", profile]) => change_gear(state, name, |c, _| {
            let i = c.find(profile).ok_or_else(no_profile)?;
            c.delete(i).map_err(|e| bad(&e))
        }),
        (Method::Post, ["api", "v1", "gear", name, "import-gg"]) => {
            let mut imported = 0;
            let mut reply = change_gear(state, name, |c, g| {
                let list = crate::gear::gg_profiles(&g.ids).ok_or_else(|| (404, "SteelSeries GG has nothing stored for this keyboard".to_string()))?;
                imported = c.import(list);
                Ok(())
            })?;
            if let Reply::Json(v) = &mut reply {
                v["imported"] = json!(imported);
            }
            Ok(reply)
        }
        (Method::Put, ["api", "v1", "manage-defaults"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(state);
                log!("manage Windows defaults {} -> {on} ({source})", st.config.manage_defaults);
                st.config.manage_defaults = on;
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "hotkeys"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let mut st = crate::lock(state);
            let mut keys = st.config.hotkeys.clone();
            if let Some(map) = change.get("keys").and_then(Value::as_object) {
                for (action, combo) in map {
                    if !crate::hotkeys::ACTIONS.contains(&action.as_str()) {
                        return Err(bad(&format!("unknown action {action}; one of {:?}", crate::hotkeys::ACTIONS)));
                    }
                    match text_or_null(combo)?.filter(|c| !c.is_empty()) {
                        Some(c) if crate::hotkeys::parse(c).is_none() => return Err(bad(&format!("bad key combination {c:?} (e.g. \"Ctrl+Alt+M\")"))),
                        Some(c) => drop(keys.insert(action.clone(), c.to_string())),
                        None => drop(keys.remove(action)),
                    }
                }
            }
            let taken = |k: &String| st.config.key_actions.keys().any(|o| crate::hotkeys::parse(o) == crate::hotkeys::parse(k));
            if let Some(k) = keys.values().find(|k| taken(k)) {
                return Err(bad(&format!("{k} already does something else: see your own combinations")));
            }
            if let Some(on) = change.get("enabled").and_then(Value::as_bool) {
                st.config.hotkeys_enabled = on;
            }
            st.config.hotkeys = keys;
            st.config.save();
            log!("hotkeys ({source}): enabled {} {:?}", st.config.hotkeys_enabled, st.config.hotkeys);
            drop(st);
            crate::tray::reload_hotkeys();
            crate::remap::update(state);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "ducking"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            {
                let mut st = crate::lock(state);
                let d = &mut st.config.duck;
                if let Some(v) = change.get("enabled").and_then(Value::as_bool) {
                    d.enabled = v;
                }
                if let Some(v) = change.get("amountDb").and_then(Value::as_f64) {
                    d.amount_db = (v as f32).abs().clamp(1.0, 40.0);
                }
                if let Some(v) = change.get("threshold").and_then(Value::as_f64) {
                    d.threshold = (v as f32).clamp(0.001, 1.0);
                }
                if let Some(v) = change.get("game").and_then(Value::as_bool) {
                    d.game = v;
                }
                log!("ducking ({source}): {:?}", st.config.duck);
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "night"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            {
                let mut st = crate::lock(state);
                if let Some(v) = change.get("enabled").and_then(Value::as_bool) {
                    st.config.night.enabled = v;
                }
                if let Some(v) = change.get("strength").and_then(Value::as_u64) {
                    st.config.night.strength = v.min(100) as u8;
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "monitor"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            {
                let mut st = crate::lock(state);
                if let Some(v) = change.get("enabled").and_then(Value::as_bool) {
                    st.config.monitor.enabled = v;
                }
                if let Some(v) = change.get("level").and_then(Value::as_f64) {
                    st.config.monitor.level = (v as f32).clamp(0.0, 1.0);
                }
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "surround"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(state);
                log!("surround {} -> {on} ({source})", st.config.surround);
                st.config.surround = on;
                st.config.channels.get_mut("game").unwrap().spatial = on;
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Post, ["api", "v1", "walk"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let ch = text_or_null(change.get("channel").ok_or_else(|| bad("expected {\"channel\": \"game\"|\"chat\"|\"media\"|\"aux\"|null}"))?)?;
            if ch.is_some_and(|ch| !OUTPUT_CHANNELS.contains(&ch)) {
                return Err(bad("channel must be game, chat, media or aux"));
            }
            if crate::walk::request(ch) {
                let _ = tx.send(Cmd::Wake);
            }
            Ok(Reply::Json(json!({ "at": crate::walk::at(), "seconds": crate::walk::LAP, "around": crate::lock(state).snapshot.walk_around })))
        }
        (Method::Put, ["api", "v1", "trials", id]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let result = change.get("result").and_then(Value::as_str).unwrap_or("");
            if !["works", "problem", ""].contains(&result) {
                return Err(bad("result must be \"works\", \"problem\" or \"\""));
            }
            if id.is_empty() || id.len() > 40 {
                return Err(bad("bad id"));
            }
            {
                let mut st = crate::lock(state);
                let t = st.config.trials.entry(id.to_string()).or_default();
                t.result = result.to_string();
                if let Some(n) = change.get("note").and_then(Value::as_str) {
                    t.note = n.chars().take(500).collect();
                }
                t.at = crate::log::now();
                log!("try-it {id}: {result} {:?} ({source})", t.note);
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "notifications"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(state);
                st.config.notifications = on;
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "headset", "eq"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let slot = match change.get("for").map(|f| f.as_str().unwrap_or_default()) {
                None | Some("2.4ghz") => 0,
                Some("bluetooth") => 1,
                _ => return Err(bad("for must be \"2.4ghz\" or \"bluetooth\"")),
            };
            let flat = change.get("flat").and_then(Value::as_bool) == Some(true);
            let mut preset = None; // with its own frequencies, which only a Gen 2 takes
            let (bands, name) = if flat {
                (vec![0.0; 10], "Flat".to_string())
            } else if let Some(b) = change.get("bands").and_then(Value::as_array) {
                let bands: Vec<f32> = b.iter().filter_map(|x| x.as_f64().map(|v| v as f32)).collect();
                if bands.len() != 10 {
                    return Err(bad("bands must have 10 gains (dB)"));
                }
                (bands, change.get("name").and_then(Value::as_str).unwrap_or("Custom").to_string())
            } else {
                let (ch, id) = (change.get("channel").and_then(Value::as_str), change.get("profile").and_then(Value::as_str));
                let (Some(ch), Some(id)) = (ch, id) else { return Err(bad("expected {\"flat\": true}, {\"bands\": [10 dB values]} or {\"channel\", \"profile\"}")) };
                let st = crate::lock(state);
                let p = st.profiles.iter().find(|p| p.channel == ch && p.id == id).ok_or_else(|| (404, "no such profile".to_string()))?;
                let on = p.eq_enabled();
                preset = Some(p.bands().into_iter().map(|b| dsp::Band { enabled: b.enabled && on, ..b }).collect::<Vec<_>>());
                let d = p.detail();
                let bands = d["eq"].as_array().map(|a| a.iter().map(|b| if b["enabled"].as_bool() == Some(false) { 0.0 } else { b["gain"].as_f64().unwrap_or(0.0) as f32 }).collect()).unwrap_or_default();
                (bands, p.name.clone())
            };
            if crate::headset::gg_running() {
                return Err((409, "SteelSeries GG is running: it owns the headset settings. Quit GG first.".into()));
            }
            if crate::lock(state).headset.as_ref().is_some_and(|h| h.settings.eq_slots.is_some()) {
                use crate::headset_eq::Curve;
                let curve = if flat {
                    Curve::flat()
                } else {
                    let plain = || Curve::flat().bands.iter().zip(&bands).map(|(b, g)| dsp::Band { enabled: true, filter: dsp::Filter::Peaking, frequency: b.hz as f32, gain: *g, q: b.q as f32 / 1000.0 }).collect();
                    Curve::from_bands(&name, &preset.unwrap_or_else(plain)).map_err(|e| bad(&e))?
                };
                crate::headset::store_eq(slot, curve).map_err(|e| (409, e))?;
                return Ok(Reply::Json(state_json(state)));
            }
            if slot != 0 {
                return Err((409, "only an Arctis Nova 7 Gen 2 has an EQ of its own for Bluetooth".into()));
            }
            let cmd = crate::config::eq_command(&bands);
            {
                let mut st = crate::lock(state);
                st.config.headset.eq_bands = Some(bands.iter().map(|b| b.clamp(-10.0, 10.0)).collect());
                st.config.headset.eq_name = Some(name.clone());
                st.config.save();
            }
            log!("headset onboard EQ ({source}): {name} {cmd:02x?}");
            crate::headset::queue_writes(vec![cmd]);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "show-profile-name"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": true|false}"))?;
            {
                let mut st = crate::lock(state);
                st.config.show_profile_name = on;
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "shortcut-lights"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": true|false}"))?;
            {
                let mut st = crate::lock(state);
                st.config.shortcut_lights = on;
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "device-looks"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let device = change.get("device").and_then(Value::as_str).filter(|d| !d.is_empty() && d.len() < 300).ok_or_else(|| bad("device must be its name"))?;
            let look: config::DeviceLook = serde_json::from_value(change.get("look").cloned().unwrap_or_default()).map_err(|_| bad("look must be {\"icon\", \"name\"}"))?;
            if look.icon.as_ref().is_some_and(|i| !config::DEVICE_ICONS.contains(&i.as_str())) {
                return Err(bad(&format!("icon must be one of {:?}", config::DEVICE_ICONS)));
            }
            if look.name.as_ref().is_some_and(|n| n.trim().is_empty() || n.chars().count() > 40 || n.chars().any(char::is_control)) {
                return Err(bad("a name needs 1-40 characters"));
            }
            {
                let mut st = crate::lock(state);
                let key = crate::engine::unnumbered(device);
                if look == Default::default() {
                    st.config.device_looks.remove(&key);
                } else {
                    st.config.device_looks.insert(key, look);
                }
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Get, ["api", "v1", "pets"]) => Ok(Reply::Json(json!(crate::lock(state).config.pets))),
        (Method::Put, ["api", "v1", "pets", name]) => {
            let mut pet: config::Pet = serde_json::from_str(body).map_err(|e| bad(&format!("body: {e}")))?;
            pet.name = name.to_string();
            let mut st = crate::lock(state);
            config::put_pet(&mut st.config.pets, pet).map_err(|e| bad(&e))?;
            st.config.save();
            Ok(Reply::Json(json!(st.config.pets)))
        }
        (Method::Delete, ["api", "v1", "pets", name]) => {
            let mut st = crate::lock(state);
            let i = st.config.pets.iter().position(|p| p.name == *name).ok_or_else(|| (404, "no such pet".to_string()))?;
            st.config.pets.remove(i);
            st.config.save();
            Ok(Reply::Json(json!(st.config.pets)))
        }
        (Method::Put, ["api", "v1", "autostart"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": true|false}"))?;
            log!("start with Windows -> {on} ({source})");
            crate::tray::set_autostart(on);
            if on && !crate::tray::autostart() {
                return Err((409, "Task Manager has open-sonar turned off under Startup apps. Turn it on there.".into()));
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "mirror-headset-mute"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(state);
                st.config.mirror_headset_mute = on;
                st.config.save();
            }
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Put, ["api", "v1", "enabled"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let on = change.get("enabled").and_then(Value::as_bool).ok_or_else(|| bad("expected {\"enabled\": bool}"))?;
            {
                let mut st = crate::lock(&state);
                st.config.set_enabled(on, source);
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Post, ["api", "v1", "leave-sonar"]) => {
            let change: Value = serde_json::from_str(body).map_err(|_| bad("body must be JSON"))?;
            let (output, input) = (change.get("output").and_then(Value::as_str), change.get("input").and_then(Value::as_str));
            {
                let mut st = crate::lock(state);
                let sonar = crate::engine::sonar_ids(&st.snapshot);
                let usable = |list: &[crate::engine::DeviceInfo], id: &str| list.iter().any(|d| d.id == id) && !sonar.contains(id);
                if output.is_some_and(|id| !usable(&st.snapshot.outputs, id)) {
                    return Err(bad("output must be the id of an output device that is not Sonar's"));
                }
                if input.is_some_and(|id| !usable(&st.snapshot.inputs, id)) {
                    return Err(bad("input must be the id of an input device that is not Sonar's"));
                }
                let moved = crate::engine::leave_sonar(&mut st.config, &sonar, output, input).map_err(|e| bad(&e))?;
                log!("leave Sonar ({source}): moved {moved:?} to output {output:?} / input {input:?}");
                st.config.save();
            }
            let _ = tx.send(Cmd::Wake);
            Ok(Reply::Json(state_json(state)))
        }
        (Method::Post, ["api", "v1", "quit"]) => {
            log!("quit requested ({source})");
            if !crate::tray::request_quit() {
                return Err((503, "no tray window to quit".into()));
            }
            Ok(Reply::Json(json!({ "ok": true })))
        }
        (Method::Post, ["api", "v1", "report"]) => {
            // The script next to the exe makes the report and shows it in a window of its own.
            use std::os::windows::process::CommandExt;
            let script = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("report.ps1"))).filter(|s| s.exists()).ok_or_else(|| (404, "report.ps1 is not next to open-sonar.exe".to_string()))?;
            std::process::Command::new("powershell")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
                .arg(script)
                .creation_flags(0x0800_0000) // no console window
                .spawn()
                .map_err(|e| (500, format!("could not start the report: {e}")))?;
            Ok(Reply::Json(json!({ "ok": true })))
        }
        (Method::Post, ["api", "v1", "reset-routing"]) => {
            log!("reset routing requested ({source})");
            let _ = tx.send(Cmd::Reset);
            Ok(Reply::Json(json!({ "ok": true })))
        }
        _ => Err((404, format!("no route for {method} {path}"))),
    }
}

/// Apply `{volume?, muted?, device?}` to a channel ("master" included).
fn set_channel(state: &State, tx: &Sender<Cmd>, ch: &str, change: &Value) -> Res {
    {
        let mut st = crate::lock(&state);
        let known: Vec<String> = st.snapshot.outputs.iter().chain(&st.snapshot.inputs).map(|d| d.id.clone()).collect();
        // On a copy: a refused change changes nothing.
        let mut c = st.config.channel_mut(ch).ok_or_else(|| (404, format!("unknown channel {ch}")))?.clone();
        if let Some(v) = change.get("volume").and_then(Value::as_f64) {
            c.volume = (v as f32).clamp(0.0, 1.0);
        }
        if let Some(m) = change.get("muted").and_then(Value::as_bool) {
            c.muted = m;
        }
        if ["boost", "spatial", "width", "distance", "balance", "mono"].iter().any(|k| change.get(k).is_some()) && !OUTPUT_CHANNELS.contains(&ch) {
            return Err(bad("boost, spatial, balance and mono are for game, chat, media and aux"));
        }
        if let Some(v) = change.get("boost").and_then(Value::as_f64) {
            c.boost = (v as f32).clamp(0.0, 12.0);
        }
        if let Some(v) = change.get("spatial").and_then(Value::as_bool) {
            c.spatial = v;
        }
        if let Some(v) = change.get("width").and_then(Value::as_u64) {
            c.width = v.min(100) as u8;
        }
        if let Some(v) = change.get("distance").and_then(Value::as_u64) {
            c.distance = v.min(100) as u8;
        }
        if let Some(v) = change.get("balance").and_then(Value::as_f64) {
            c.balance = v.clamp(-100.0, 100.0) as i8;
        }
        if let Some(v) = change.get("mono").and_then(Value::as_bool) {
            c.mono = v;
        }
        for (key, slot) in [("device", &mut c.device), ("fallback", &mut c.fallback)] {
            let Some(d) = change.get(key) else { continue };
            if ch == "master" {
                return Err(bad("master has no device"));
            }
            *slot = match text_or_null(d)? {
                None | Some("") | Some("default") => None,
                Some(id) if known.iter().any(|k| k == id) => Some(id.to_string()),
                Some(_) => return Err(bad("unknown device id")),
            };
        }
        if (change.get("second").is_some() || change.get("outs").is_some()) && !OUTPUT_CHANNELS.contains(&ch) {
            return Err(bad("second and outs are for game, chat, media and aux"));
        }
        if let Some(d) = change.get("second") {
            c.second = match text_or_null(d)?.filter(|d| !d.is_empty()) {
                Some(id) if !st.snapshot.outputs.iter().any(|o| o.id == id) => return Err(bad("unknown output device id")),
                d => d.map(str::to_string),
            };
        }
        if let Some(list) = change.get("outs") {
            let list = list.as_array().filter(|l| l.len() <= 2).ok_or_else(|| bad("outs must be a list of up to two"))?;
            for (o, new) in c.outs.iter_mut().zip(list) {
                if let Some(v) = new.get("volume").and_then(Value::as_f64) {
                    o.volume = (v as f32).clamp(0.0, 1.0);
                }
                if let Some(m) = new.get("muted").and_then(Value::as_bool) {
                    o.muted = m;
                }
                if let Some(d) = new.get("delay").and_then(Value::as_u64) {
                    o.delay = d.min(500) as u16;
                }
            }
        }
        if ch == "game" {
            st.config.surround = c.spatial; // with 7.1 where the silent device has it
        }
        *st.config.channel_mut(ch).unwrap() = c;
        st.config.save();
    }
    let _ = tx.send(Cmd::Wake);
    Ok(Reply::Json(json!(null)))
}

/// Live peak levels (0..1): per app, per channel (loudest app in it), master and mic.
fn levels(state: &State, e: &IMMDeviceEnumerator) -> Value {
    let peaks = crate::audio::session_peaks(e).unwrap_or_default();
    let (rules, mic_dev) = {
        let st = crate::lock(&state);
        (st.config.rules.clone(), st.config.channels["mic"].device.clone())
    };
    crate::pipe::keep_mic_metered(mic_dev.clone());
    let mut apps = serde_json::Map::new();
    let mut channels: std::collections::BTreeMap<&str, f32> = OUTPUT_CHANNELS.iter().map(|c| (*c, 0.0)).collect();
    for (_, exe, peak) in peaks {
        let lower = exe.to_lowercase();
        let prev = apps.get(&exe).and_then(Value::as_f64).unwrap_or(0.0) as f32;
        apps.insert(exe, json!((prev.max(peak) as f64 * 1000.0).round() / 1000.0));
        if let Some(c) = rules.get(&lower).and_then(|ch| channels.get_mut(ch.as_str())) {
            *c = c.max(peak);
        }
    }
    // Three decimals: more than a meter can show.
    let short = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let master = short(channels.values().fold(0f32, |a, b| a.max(*b)));
    let mut ch = json!(channels.iter().map(|(c, v)| (*c, short(*v))).collect::<std::collections::BTreeMap<_, _>>());
    ch["mic"] = json!(short(crate::audio::mic_peak(e, mic_dev.as_deref()).unwrap_or(0.0)));
    json!({ "master": master, "channels": ch, "apps": apps, "micProcessed": crate::pipe::take_mic_out_peak() })
}

/// Saved setups, and which one matches the channel devices right now (if any).
fn setups_json(state: &State) -> Value {
    let st = crate::lock(&state);
    let c = &st.config;
    let current = |s: &std::collections::BTreeMap<String, Option<String>>| s.iter().all(|(ch, d)| c.channels.get(ch).is_none_or(|x| &x.device == d));
    let list: Vec<Value> = c.setups.iter().map(|(name, devices)| json!({ "name": name, "devices": devices })).collect();
    json!({ "setups": list, "active": c.setups.iter().find(|(_, s)| current(s)).map(|(n, _)| n) })
}

fn check_channel(ch: &str) -> Result<(), (u16, String)> {
    if ALL_CHANNELS.contains(&ch) { Ok(()) } else { Err((404, format!("unknown channel {ch}"))) }
}

fn profile_list(state: &State, ch: &str) -> Value {
    let st = crate::lock(&state);
    let list: Vec<Value> = st.profiles.iter().filter(|p| p.channel == ch).map(|p| p.summary()).collect();
    json!({ "selected": st.config.profile.get(ch), "profiles": list })
}

/// The "do" of a request, checked; null = none.
fn key_action(change: &Value) -> Result<Option<crate::remap::Do>, (u16, String)> {
    let Some(d) = change.get("do") else { return Err(bad("\"do\" is missing; null removes it")) };
    let d: Option<crate::remap::Do> = serde_json::from_value(d.clone()).map_err(|_| bad("do must be null or one of keys, media, open, profile, action"))?;
    d.iter().try_for_each(|d| d.check()).map_err(|e| bad(&e))?;
    Ok(d)
}

fn no_profile() -> (u16, String) {
    (404, "no such profile".into())
}

/// Change a keyboard's profiles, save and reply with the gear. Refused while GG runs if the
/// keyboard would get other colors or actuation now.
fn change_gear(state: &State, name: &str, change: impl FnOnce(&mut config::GearConfig, &crate::gear::Gear) -> Result<(), (u16, String)>) -> Res {
    let Some(g) = crate::lock(&crate::gear::GEAR).iter().find(|g| g.name == name).cloned() else {
        return Err((404, format!("no such device: {name}")));
    };
    if g.light_keys.is_empty() {
        return Err(bad("open-sonar has no profiles for this device"));
    }
    let old = crate::lock(state).config.gear.get(name).cloned().unwrap_or_default();
    let mut new = old.clone();
    change(&mut new, &g)?;
    if old.looks_other(&new, &crate::gear::front()) && crate::headset::gg_running() {
        return Err((409, "SteelSeries GG is running: it owns the keyboard. Quit GG first.".into()));
    }
    {
        let mut st = crate::lock(state);
        st.config.gear.insert(name.into(), new);
        st.config.save();
    }
    crate::gear::wake();
    Ok(Reply::Json(gear_json(state)))
}

/// Plugged-in SteelSeries devices, each with the settings open-sonar stores for it.
fn gear_json(state: &State) -> Value {
    let devices = crate::lock(&crate::gear::GEAR).clone();
    let config = crate::lock(state).config.gear.clone();
    let front = crate::gear::front();
    let devices: Vec<Value> = devices
        .iter()
        .map(|g| {
            let mut v = json!(g);
            let mut c = config.get(&g.name).cloned().unwrap_or_default();
            let p = c.active_mut();
            v["light"] = json!(p.light);
            v["actuation"] = json!(p.actuation);
            v["rapid"] = json!(p.rapid);
            v["remap"] = json!(p.remap);
            v["screen"] = Value::Null;
            if crate::gear::has_screen(g) {
                let mut s = json!(p.screen);
                s["frames"] = json!(p.screen.frames.len()); // the pictures themselves: GET .../screen
                s["now"] = json!(crate::screen::now(&g.name));
                v["screen"] = s;
            }
            let has = !g.light_keys.is_empty();
            v["profiles"] = json!(c.profiles.iter().filter(|_| has).map(|p| json!({ "name": p.name, "apps": p.apps, "light": p.light })).collect::<Vec<_>>());
            v["ownLevel"] = json!(crate::gear::has_level(g));
            v["activeProfile"] = json!(Some(&c.active).filter(|_| has));
            v["linkedProfile"] = json!(c.linked(&front).map(|p| &p.name));
            v
        })
        .collect();
    let themes = crate::lock(state).config.themes.clone();
    let remaps = json!({ "enabled": crate::lock(state).config.remaps_on, "blockedBy": crate::remap::blocked_by() });
    json!({ "ggRunning": crate::headset::gg_running(), "devices": devices, "themes": themes, "lightsMs": crate::keys::lights_took(), "remaps": remaps })
}

/// A picture from the collection at nlog.us, fetched only when the page asks for it. Its makers are
/// not known and it has no license, so open-sonar has no copies. The page itself may not load them:
/// the site allows that only for its own pages.
fn community_gif(file: &str) -> Res {
    use std::os::windows::process::CommandExt;
    let (hash, kind) = file.split_once('.').unwrap_or_default();
    let ctype = match kind {
        "gif" => "image/gif",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        _ => return Err(bad("expected a picture's file name")),
    };
    if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("expected a picture's file name"));
    }
    // curl is part of Windows 10 and 11.
    let curl = format!(r"{}\System32\curl.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
    let out = std::process::Command::new(curl)
        .args(["-sf", "--proto", "=https", "-m", "15", "--max-filesize", "3000000", &format!("https://www.nlog.us/media/{file}")])
        .creation_flags(0x0800_0000) // no console window
        .output();
    match out {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => Ok(Reply::Picture(o.stdout, ctype)),
        _ => Err((502, "could not load this picture from nlog.us".into())),
    }
}

/// Battery and profile of every keyboard, for the top of the page.
fn keyboards(gear: &[crate::gear::Gear], c: &config::Config, front: &str) -> Vec<Value> {
    gear.iter()
        .filter(|g| !g.light_keys.is_empty())
        .map(|g| json!({ "name": g.name, "link": g.link, "battery": g.battery, "charging": g.charging, "profile": c.gear.get(&g.name).map(|c| &c.in_use(front).name) }))
        .collect()
}

fn state_json(state: &State) -> Value {
    // Tests share one device list and change it while others compare states.
    let gear = if cfg!(test) { Vec::new() } else { crate::lock(&crate::gear::GEAR).clone() };
    let front = crate::gear::front();
    let st = crate::lock(&state);
    let c = &st.config;
    let mut channels = vec![json!({ "id": "master", "label": "Master", "volume": c.master.volume, "muted": c.master.muted })];
    channels.extend(ALL_CHANNELS.iter().map(|ch| {
        let x = &c.channels[*ch];
        // Until the engine's first pass has listed the devices, nothing counts as missing.
        let list = if *ch == "mic" { &st.snapshot.inputs } else { &st.snapshot.outputs };
        let (active, missing) = crate::engine::active_device(x, |d| list.is_empty() || list.iter().any(|o| o.id == d));
        let profile = c.effective_profile(ch, active.as_ref()).and_then(|id| st.profiles.iter().find(|p| p.channel == *ch && &p.id == id));
        json!({
            "id": ch, "label": config::label(ch), "volume": x.volume, "muted": x.muted, "device": x.device,
            "boost": x.boost, "spatial": x.spatial, "width": x.width, "distance": x.distance, "balance": x.balance, "mono": x.mono,
            "second": x.second, "outs": x.outs,
            "fallback": x.fallback, "deviceMissing": missing, "activeDevice": active,
            "deviceProfiles": c.device_profiles.get(*ch).cloned().unwrap_or_default(),
            "profile": profile.map(|p| json!({ "id": p.id, "name": p.name })),
        })
    }));
    // The snapshot is refreshed by the engine a moment later; show the user's last change now.
    let sonar = crate::engine::sonar_ids(&st.snapshot);
    let defaults_on_sonar = [&st.snapshot.default_output, &st.snapshot.default_input].iter().any(|d| d.as_ref().is_some_and(|d| sonar.contains(d)));
    let mut apps = st.snapshot.apps.clone();
    for a in &mut apps {
        let exe = a.exe.to_lowercase();
        a.channel = c.rules.get(&exe).cloned();
        a.app_volume = c.app_volume.get(&exe).copied().unwrap_or(1.0);
        a.remembered = c.remembers(&exe);
    }
    apps.retain(|a| a.channel.is_some() || !a.device.is_empty()); // closed and just forgotten
    let apps: Vec<Value> = apps.iter().map(|a| {
        let mut v = json!(a);
        let own = c.app_profile.get(&a.exe.to_lowercase()).and_then(|id| st.profiles.iter().find(|p| Some(&p.channel) == a.channel.as_ref() && &p.id == id));
        v["profile"] = json!(own.map(|p| json!({ "id": p.id, "name": p.name })));
        v
    }).collect();
    json!({
        "enabled": c.enabled,
        "channels": channels,
        "outputs": st.snapshot.outputs,
        "inputs": st.snapshot.inputs,
        "apps": apps,
        "pendingRestore": c.original_pins.len(),
        "defaultChannel": c.default_channel,
        "eq": {
            "enabled": c.eq, "available": st.snapshot.eq_available, "apps": st.snapshot.eq_apps,
            "mic": st.snapshot.mic_fx, "micAvailable": st.snapshot.mic_fx_available, "micStatus": st.snapshot.mic_status, "gaps": crate::pipe::gaps(),
        },
        "headset": st.headset,
        "keyboards": keyboards(&gear, c, &front),
        "showProfileName": c.show_profile_name,
        "shortcutLights": c.shortcut_lights,
        "deviceLooks": c.device_looks,
        "autostart": crate::tray::autostart(),
        "version": env!("CARGO_PKG_VERSION"),
        "mirrorHeadsetMute": c.mirror_headset_mute,
        "manageDefaults": c.manage_defaults,
        "hotkeys": { "enabled": c.hotkeys_enabled, "keys": c.hotkeys, "failed": *crate::lock(&crate::hotkeys::FAILED) },
        "keyActions": c.key_actions,
        "notifications": c.notifications,
        "monitor": { "enabled": c.monitor.enabled, "level": c.monitor.level },
        "night": c.night,
        "trials": c.trials,
        "surround": { "enabled": c.surround, "sinkChannels": st.snapshot.sink_channels, "apps": st.snapshot.surround_apps },
        "ducking": {
            "enabled": c.duck.enabled, "amountDb": c.duck.amount_db, "threshold": c.duck.threshold, "game": c.duck.game,
            "active": crate::duck::gain() < 0.99,
        },
        "windowsDefaults": { "output": st.snapshot.default_output, "communications": st.snapshot.default_comms, "input": st.snapshot.default_input },
        "sonar": { "channelsOnSonar": crate::engine::channels_on_sonar(c, &sonar), "defaultsOnSonar": defaults_on_sonar },
        "error": st.snapshot.error,
    })
}

/// Percent-decoding for path segments (device ids arrive URL-encoded).
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{DeviceInfo, tests::state as empty_state};
    use std::collections::BTreeSet;

    const FLAT: &str = r#"{"parametricEQ":{"enabled":true},"globalEnableState":true,"generalGain":0}"#;

    fn profile(id: &str, source: &str) -> crate::profiles::Profile {
        crate::profiles::Profile {
            id: id.into(),
            name: id.into(),
            channel: "media".into(),
            preset: source == "sonar",
            source: source.into(),
            data: serde_json::value::RawValue::from_string(FLAT.into()).unwrap(),
        }
    }

    /// Defaults, one output and one input, and two media profiles (Sonar's and the user's).
    fn state() -> State {
        let s = empty_state();
        {
            let mut st = crate::lock(&s);
            st.snapshot.outputs = vec![DeviceInfo::new("{0.0.0.00000000}.{out}".into(), "Speakers".into())];
            st.snapshot.inputs = vec![DeviceInfo::new("{0.0.1.00000000}.{in}".into(), "Mic".into())];
            st.profiles = vec![profile("sonar-1", "sonar"), profile("user-1", "user")];
        }
        s
    }

    /// Call a route like the server does. The config file and log go to a temp folder.
    fn call(state: &State, method: Method, url: &str, body: &str) -> (u16, Value) {
        crate::config::tests::sandbox();
        let (tx, _rx) = std::sync::mpsc::channel();
        match handle(state, &tx, None, &method, url, body, "test") {
            Ok(Reply::Json(v)) => (200, v),
            Ok(Reply::Html(_)) => (200, json!("<html>")),
            Ok(Reply::Icon(b) | Reply::Picture(b, _)) => (200, json!({ "icon": b.len() })),
            Err((code, msg)) => (code, json!({ "error": msg })),
        }
    }

    fn keys(v: &Value) -> BTreeSet<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    fn set(k: &[&'static str]) -> BTreeSet<&'static str> {
        k.iter().copied().collect()
    }

    #[test]
    fn page_and_unknown_route() {
        let s = state();
        assert_eq!(call(&s, Method::Get, "/", ""), (200, json!("<html>")));
        let (code, v) = call(&s, Method::Get, "/nope", "");
        assert_eq!(code, 404);
        assert_eq!(keys(&v), set(&["error"]));
    }

    #[test]
    fn sonar_compatible_shapes() {
        let s = state();
        assert_eq!(call(&s, Method::Get, "/mode", ""), (200, json!("classic")));

        let (_, v) = call(&s, Method::Get, "/volumeSettings/classic", "");
        assert_eq!(keys(&v), set(&["masters", "devices"]));
        assert_eq!(keys(&v["devices"]), set(&["game", "chatRender", "media", "aux", "chatCapture"]));
        assert_eq!(v["masters"], json!({ "classic": { "volume": 1.0, "muted": false } }));

        let (_, v) = call(&s, Method::Get, "/classicRedirections", "");
        let ids: Vec<&str> = v.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["game", "chat", "media", "aux", "mic"]);
        assert_eq!(keys(&v[0]), set(&["id", "deviceId"]));

        let (_, v) = call(&s, Method::Get, "/audioDevices", "");
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(keys(&v[0]), set(&["id", "friendlyName", "dataFlow", "role"]));
        assert_eq!((v[0]["dataFlow"].as_str(), v[1]["dataFlow"].as_str()), (Some("render"), Some("capture")));
    }

    #[test]
    fn sonar_compatible_puts() {
        let s = state();
        assert_eq!(call(&s, Method::Put, "/volumeSettings/classic/chatRender/Volume/0.25", "").0, 200);
        assert_eq!(call(&s, Method::Put, "/volumeSettings/classic/Master/Mute/true", "").0, 200);
        assert_eq!(call(&s, Method::Put, "/volumeSettings/classic/nope/Volume/1", "").0, 400);
        assert_eq!(call(&s, Method::Put, "/volumeSettings/classic/game/Loud/1", "").0, 400);
        assert_eq!(call(&s, Method::Put, "/volumeSettings/classic/game/Volume/abc", "").0, 400);
        // Device ids arrive URL-encoded.
        assert_eq!(call(&s, Method::Put, "/classicRedirections/media/deviceId/%7B0.0.0.00000000%7D.%7Bout%7D", "").0, 200);
        assert_eq!(call(&s, Method::Put, "/classicRedirections/media/deviceId/unknown", "").0, 400);
        assert_eq!(call(&s, Method::Put, "/classicRedirections/chatRender/deviceId/x", "").0, 400);
        let st = crate::lock(&s);
        assert_eq!(st.config.channels["chat"].volume, 0.25);
        assert!(st.config.master.muted);
        assert_eq!(st.config.channels["media"].device.as_deref(), Some("{0.0.0.00000000}.{out}"));
    }

    #[test]
    fn state_shape() {
        let s = state();
        let (code, v) = call(&s, Method::Get, "/api/v1/state", "");
        assert_eq!(code, 200);
        assert_eq!(keys(&v), set(&["enabled", "channels", "outputs", "inputs", "apps", "pendingRestore", "defaultChannel", "eq", "headset", "mirrorHeadsetMute", "manageDefaults", "hotkeys", "keyActions", "notifications", "ducking", "monitor", "surround", "trials", "windowsDefaults", "sonar", "error", "keyboards", "showProfileName", "shortcutLights", "deviceLooks", "autostart", "version", "night"]));
        assert_eq!(keys(&v["windowsDefaults"]), set(&["output", "communications", "input"]));
        assert_eq!(v["sonar"], json!({ "channelsOnSonar": [], "defaultsOnSonar": false }));
        assert_eq!(keys(&v["eq"]), set(&["enabled", "available", "apps", "mic", "micAvailable", "micStatus", "gaps"]));
        let ids: Vec<&str> = v["channels"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["master", "game", "chat", "media", "aux", "mic"]);
        assert_eq!(keys(&v["channels"][0]), set(&["id", "label", "volume", "muted"]));
        assert_eq!(keys(&v["channels"][1]), set(&["id", "label", "volume", "muted", "boost", "spatial", "width", "distance", "device", "fallback", "deviceMissing", "activeDevice", "deviceProfiles", "profile", "second", "outs", "balance", "mono"]));
        assert_eq!(keys(&v["outputs"][0]), set(&["id", "name", "internal", "about"]));
        assert_eq!(call(&s, Method::Get, "/api/v1/headset", ""), (200, Value::Null));
        assert_eq!(call(&s, Method::Get, "/api/v1/levels", "").0, 500, "no audio in tests");
    }

    #[test]
    fn channels() {
        let s = state();
        let (code, v) = call(&s, Method::Put, "/api/v1/channels/game", r#"{"volume": 1.5, "muted": true, "device": "{0.0.0.00000000}.{out}"}"#);
        assert_eq!(code, 200);
        assert_eq!((v["channels"][1]["volume"].as_f64(), v["channels"][1]["muted"].as_bool()), (Some(1.0), Some(true)));
        assert_eq!(v["channels"][1]["device"], json!("{0.0.0.00000000}.{out}"));
        let (_, v) = call(&s, Method::Put, "/api/v1/channels/game", r#"{"device": null}"#);
        assert_eq!(v["channels"][1]["device"], Value::Null);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/master", r#"{"device": null}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/master", r#"{"fallback": null}"#).0, 400);
        let before = crate::lock(&s).config.channels["game"].clone();
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/game", r#"{"volume": 0.2, "muted": false, "fallback": "nope"}"#).0, 400);
        assert_eq!(crate::lock(&s).config.channels["game"], before, "a refused change changes nothing");
        // TV off: the channel's device is not listed, so it plays on its fallback.
        let (_, v) = call(&s, Method::Put, "/api/v1/channels/media", r#"{"fallback": "{0.0.0.00000000}.{out}"}"#);
        assert_eq!((v["channels"][3]["deviceMissing"].as_bool(), &v["channels"][3]["activeDevice"]), (Some(false), &Value::Null));
        crate::lock(&s).config.channels.get_mut("media").unwrap().device = Some("tv".into());
        let (_, v) = call(&s, Method::Get, "/api/v1/state", "");
        assert_eq!(v["channels"][3]["fallback"], json!("{0.0.0.00000000}.{out}"));
        assert_eq!((v["channels"][3]["deviceMissing"].as_bool(), &v["channels"][3]["activeDevice"]), (Some(true), &json!("{0.0.0.00000000}.{out}")));
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/nope", r#"{"volume": 1}"#).0, 404);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/game", "not json").0, 400);
    }

    #[test]
    fn keyboards_show_battery_and_the_profile_in_use() {
        let g = crate::gear::Gear {
            name: "State Board".into(), kind: crate::gear::Kind::Keyboard, ids: vec!["fffe".into()], link: Some("cable"), battery: Some(61), charging: true,
            light_keys: vec![4], actuation_keys: vec![], rapid_known: false, stored_actuation: Default::default(), supported: true, tested: true, error: None,
        };
        let mut c = config::Config::default();
        let of = |name: &str, apps: &[&str]| crate::config::GearProfile { name: name.into(), apps: apps.iter().map(|a| a.to_string()).collect(), ..Default::default() };
        c.gear.insert("State Board".into(), crate::config::GearConfig { active: "Work".into(), profiles: vec![of("Work", &[]), of("FPS", &["game.exe"])] });
        let mouse = crate::gear::Gear { light_keys: vec![], ..g.clone() };
        assert_eq!(keyboards(&[g.clone(), mouse], &c, ""), [json!({ "name": "State Board", "link": "cable", "battery": 61, "charging": true, "profile": "Work" })]);
        assert_eq!(keyboards(&[g], &c, "game.exe")[0]["profile"], "FPS", "the linked app is in front");
        let s = state();
        assert_eq!(call(&s, Method::Put, "/api/v1/show-profile-name", r#"{"enabled": false}"#).1["showProfileName"], false);
        assert_eq!(call(&s, Method::Put, "/api/v1/show-profile-name", "{}").0, 400);
    }

    #[test]
    fn channels_have_boost_and_spatial_and_devices_a_look() {
        let s = state();
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/game", r#"{"boost": 40, "spatial": true, "width": 80, "distance": 300}"#).0, 200);
        let game = || call(&s, Method::Get, "/api/v1/state", "").1["channels"][1].clone();
        assert_eq!((&game()["boost"], &game()["spatial"], &game()["width"], &game()["distance"]), (&json!(12.0), &json!(true), &json!(80), &json!(100)));
        assert!(crate::lock(&s).config.surround, "Game takes 7.1 where it can");
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/mic", r#"{"boost": 3}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/mic", r#"{"mono": true}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/game", r#"{"balance": -250, "mono": true}"#).0, 200);
        assert_eq!((&game()["balance"], &game()["mono"], &game()["spatial"]), (&json!(-100), &json!(true), &json!(true)), "spatial comes back with stereo");
        let c = crate::lock(&s).config.channels["game"].clone();
        assert!(c.has_effects() && !c.in_space());
        let look = |body: &str| call(&s, Method::Put, "/api/v1/device-looks", body);
        let (code, v) = look(r#"{"device": "Headphones (7- Arctis Nova 7)", "look": {"icon": "headset", "name": "My cans"}}"#);
        assert_eq!((code, &v["deviceLooks"]), (200, &json!({ "Headphones (Arctis Nova 7)": { "icon": "headset", "name": "My cans" } })));
        assert_eq!(look(r#"{"device": "x", "look": {"icon": "rocket"}}"#).0, 400);
        assert_eq!(look(r#"{"device": "Headphones (8- Arctis Nova 7)", "look": {}}"#).1["deviceLooks"], json!({}));
    }

    #[test]
    fn a_channel_can_have_a_second_device() {
        let s = state();
        let put = |ch: &str, body: &str| call(&s, Method::Put, &format!("/api/v1/channels/{ch}"), body);
        let (code, v) = put("media", r#"{"second": "{0.0.0.00000000}.{out}", "outs": [{"delay": 900}, {"volume": 0.25, "muted": true}]}"#);
        assert_eq!((code, &v["channels"][3]["second"]), (200, &json!("{0.0.0.00000000}.{out}")));
        assert_eq!(v["channels"][3]["outs"], json!([{ "volume": 1.0, "muted": false, "delay": 500 }, { "volume": 0.25, "muted": true, "delay": 0 }]));
        let (_, v) = put("media", r#"{"outs": [{}, {"delay": 80}]}"#);
        assert_eq!(v["channels"][3]["outs"][1], json!({ "volume": 0.25, "muted": true, "delay": 80 }), "the rest stays");
        assert_eq!(put("media", r#"{"second": null}"#).1["channels"][3]["second"], Value::Null);
        for (ch, body) in [("media", r#"{"second": "nope"}"#), ("media", r#"{"second": "{0.0.1.00000000}.{in}"}"#), ("media", r#"{"outs": 3}"#), ("mic", r#"{"second": null}"#), ("master", r#"{"outs": []}"#)] {
            assert_eq!(put(ch, body).0, 400, "{ch} {body}");
        }
    }

    #[test]
    fn night_mode_has_a_switch_and_a_strength() {
        let s = state();
        assert_eq!(call(&s, Method::Get, "/api/v1/state", "").1["night"], json!({ "enabled": false, "strength": 100 }), "off until turned on");
        assert_eq!(call(&s, Method::Put, "/api/v1/night", r#"{"enabled": true}"#).1["night"], json!({ "enabled": true, "strength": 100 }));
        assert_eq!(call(&s, Method::Put, "/api/v1/night", r#"{"strength": 400}"#).1["night"], json!({ "enabled": true, "strength": 100 }));
        assert_eq!(call(&s, Method::Put, "/api/v1/night", r#"{"strength": 40}"#).1["night"], json!({ "enabled": true, "strength": 40 }));
    }

    #[test]
    fn the_walking_sound_is_checked() {
        let _one = crate::walk::tests::alone();
        let s = state();
        let post = |body: &str| call(&s, Method::Post, "/api/v1/walk", body);
        for body in ["{}", r#"{"channel": "mic"}"#, r#"{"channel": 3}"#, "x"] {
            assert_eq!(post(body).0, 400, "{body}");
        }
        let (code, v) = post(r#"{"channel": null}"#);
        assert_eq!((code, keys(&v)), (200, set(&["at", "seconds", "around"])));
    }

    #[test]
    fn placed_apps_are_remembered_until_forgotten() {
        let s = state();
        {
            let mut st = crate::lock(&s);
            st.config.rules = [("setup.tmp", "game"), ("bf6.exe", "game")].map(|(a, b)| (a.to_string(), b.to_string())).into();
            st.config.auto_rules = Some(["setup.tmp", "bf6.exe"].map(String::from).into());
            st.snapshot.apps = ["setup.tmp", "bf6.exe"].map(|exe| crate::engine::AppInfo {
                exe: exe.into(), name: exe.into(), channel: None, device: String::new(), playing: false, volume: 0.0, muted: false, app_volume: 1.0, remembered: false,
            }).into();
        }
        let seen = |v: &Value| v["apps"].as_array().unwrap().iter().map(|a| (a["exe"].as_str().unwrap().to_string(), a["remembered"] == true)).collect::<Vec<_>>();
        let (_, v) = call(&s, Method::Get, "/api/v1/state", "");
        assert_eq!(seen(&v), [("setup.tmp".into(), false), ("bf6.exe".into(), false)], "placed by the default channel");
        let (_, v) = call(&s, Method::Put, "/api/v1/apps/bf6.exe", r#"{"channel": "game"}"#);
        assert_eq!(seen(&v)[1], ("bf6.exe".into(), true), "placed by the user, even in the same channel");
        let (code, v) = call(&s, Method::Delete, "/api/v1/apps/BF6.exe", "");
        assert_eq!((code, seen(&v)), (200, vec![("setup.tmp".into(), false)]));
        assert!(!crate::lock(&s).config.unrouted.contains("bf6.exe"), "forgotten, not kept out");
    }

    #[test]
    fn apps_and_default_channel() {
        let s = state();
        assert_eq!(call(&s, Method::Put, "/api/v1/apps/Discord.exe", r#"{"channel": "chat", "volume": 0.3}"#).0, 200);
        assert_eq!(call(&s, Method::Put, "/api/v1/apps/x.exe", r#"{"channel": "mic"}"#).0, 400);
        {
            let st = crate::lock(&s);
            assert_eq!(st.config.rules.get("discord.exe").map(String::as_str), Some("chat"));
            assert_eq!(st.config.app_volume.get("discord.exe"), Some(&0.3));
        }
        call(&s, Method::Put, "/api/v1/apps/discord.exe", r#"{"channel": null, "volume": 1}"#);
        {
            let st = crate::lock(&s);
            assert!(st.config.rules.is_empty() && st.config.app_volume.is_empty());
            assert!(st.config.unrouted.contains("discord.exe"), "stays out of the channel for new apps");
        }
        let (code, v) = call(&s, Method::Put, "/api/v1/default-channel", r#"{"channel": "media"}"#);
        assert_eq!((code, v["defaultChannel"].as_str()), (200, Some("media")));
        let (_, v) = call(&s, Method::Put, "/api/v1/default-channel", r#"{"channel": null}"#);
        assert_eq!(v["defaultChannel"], Value::Null);
        assert_eq!(call(&s, Method::Put, "/api/v1/default-channel", r#"{"channel": "mic"}"#).0, 400);
    }

    #[test]
    fn an_app_gets_a_profile_of_its_channel() {
        let s = state();
        let put = |body: &str| call(&s, Method::Put, "/api/v1/apps/Game.exe", body);
        assert_eq!(put(r#"{"profile": "user-1"}"#).0, 404, "it is in no channel");
        assert_eq!(put(r#"{"channel": "game", "profile": "user-1"}"#).0, 404, "a profile of Media");
        assert!(crate::lock(&s).config.rules.is_empty(), "a refused change changes nothing");
        let of = |v: &Value| v["apps"].as_array().unwrap().iter().find(|a| a["exe"] == "Game.exe").map(|a| a["profile"].clone());
        crate::lock(&s).snapshot.apps = vec![crate::engine::AppInfo {
            exe: "Game.exe".into(), name: "Game".into(), channel: None, device: "Speakers".into(), playing: true, volume: 1.0, muted: false, app_volume: 1.0, remembered: false,
        }];
        let (code, v) = put(r#"{"channel": "media", "profile": "user-1"}"#);
        assert_eq!((code, of(&v)), (200, Some(json!({ "id": "user-1", "name": "user-1" }))));
        assert_eq!(of(&put(r#"{"channel": "media", "volume": 0.5}"#).1), Some(json!({ "id": "user-1", "name": "user-1" })), "still there");
        assert_eq!(of(&put(r#"{"profile": null}"#).1), Some(Value::Null));
        put(r#"{"profile": "user-1"}"#);
        assert_eq!(of(&put(r#"{"channel": "aux"}"#).1), Some(Value::Null), "another channel: like that channel");
        assert!(crate::lock(&s).config.app_profile.is_empty());
        put(r#"{"channel": "media", "profile": "user-1"}"#);
        call(&s, Method::Delete, "/api/v1/profiles/media/user-1", "");
        assert!(crate::lock(&s).config.app_profile.is_empty(), "deleted: like the channel");
        assert_eq!(put(r#"{"profile": 3}"#).0, 400);
    }

    #[test]
    fn app_icon_only_for_known_apps() {
        let s = state();
        crate::lock(&s).config.app_paths.insert("explorer.exe".into(), format!(r"{}\explorer.exe", std::env::var("SystemRoot").unwrap()));
        let (code, v) = call(&s, Method::Get, "/api/v1/apps/Explorer.exe/icon", "");
        assert_eq!(code, 200);
        assert!(v["icon"].as_u64().unwrap() > 1000);
        assert_eq!(call(&s, Method::Get, "/api/v1/apps/C%3A%5CWindows%5Cnotepad.exe/icon", "").0, 404, "never a path from the request");
    }

    /// Plug in "Test Board" (once: the list is shared by all tests).
    fn test_board() {
        let g: crate::gear::Gear = crate::gear::Gear {
            name: "Test Board".into(), kind: crate::gear::Kind::Keyboard, ids: vec!["ffff".into()], link: Some("cable"), battery: None, charging: false,
            light_keys: vec![4, 5], actuation_keys: vec![4], rapid_known: false, stored_actuation: Default::default(), supported: true, tested: true, error: None,
        };
        let mut list = crate::lock(&crate::gear::GEAR);
        if !list.iter().any(|x| x.name == g.name) {
            list.insert(0, g);
        }
    }

    #[test]
    fn themes_over_the_api() {
        let s = state();
        let put = |name: &str, body: &str| call(&s, Method::Put, &format!("/api/v1/themes/{name}"), body);
        let (code, v) = put("My%20one", r##"{"how": "right", "colors": ["#FF0000", "0000ff"]}"##);
        assert_eq!((code, &v["themes"]), (200, &json!([{ "name": "My one", "how": "right", "colors": ["ff0000", "0000ff"], "keys": {} }])));
        assert_eq!(put("my%20ONE", r#"{"how": "right", "colors": ["ff0000", "0000ff"]}"#).0, 400, "name taken");
        let (code, v) = put("Other", r##"{"replaces": "My one", "how": "keys", "keys": {"4": "#00ff00"}}"##);
        assert_eq!((code, &v["themes"]), (200, &json!([{ "name": "Other", "how": "keys", "colors": [], "keys": { "4": "00ff00" } }])));
        for body in ["nope", "{}", "[]", r#"{"how": "right", "colors": "red"}"#, r#"{"replaces": 1, "how": "right", "colors": ["ff0000", "0000ff"]}"#] {
            assert_eq!(put("X", body).0, 400, "{body}");
        }
        assert_eq!(call(&s, Method::Delete, "/api/v1/themes/Gone", "").0, 404);
        let (code, v) = call(&s, Method::Delete, "/api/v1/themes/Other", "");
        assert_eq!((code, &v["themes"]), (200, &json!([])));
        for wrong in ["x.gif", "68027a299b57f90fdffb7861cf9e48ea", "68027a299b57f90fdffb7861cf9e48ea.svg", "68027a299b57f90fdffb7861cf9e48e%2F.gif"] {
            assert_eq!(call(&s, Method::Get, &format!("/api/v1/community-gifs/{wrong}"), "").0, 400, "{wrong}");
        }
    }

    #[test]
    fn gear_profiles_over_the_api() {
        let s = state();
        test_board();
        let at = |m: Method, path: &str, body: &str| call(&s, m, &format!("/api/v1/gear/Test%20Board/{path}"), body);
        let (code, v) = call(&s, Method::Get, "/api/v1/gear", "");
        let d = &v["devices"][0];
        assert_eq!((code, &d["profiles"], &d["activeProfile"], &d["linkedProfile"]), (200, &json!([{ "name": "Default", "apps": [], "light": null }]), &json!("Default"), &Value::Null));

        // None of these change what the keyboard shows, so they work whether GG runs or not.
        assert_eq!(at(Method::Post, "profiles", r#"{"name": "FPS / one"}"#).0, 200);
        assert_eq!(at(Method::Post, "profiles", r#"{"name": "Copy", "from": "fps / one"}"#).0, 200);
        assert_eq!(at(Method::Put, "profiles/FPS%20%2F%20one", r#"{"name": "FPS", "apps": ["Game.exe"]}"#).0, 200);
        let (code, v) = at(Method::Put, "profiles/FPS", r#"{"active": true}"#);
        assert_eq!((code, &v["devices"][0]["activeProfile"]), (200, &json!("FPS")));
        assert_eq!(v["devices"][0]["profiles"], json!([{ "name": "Default", "apps": [], "light": null }, { "name": "FPS", "apps": ["game.exe"], "light": null }, { "name": "Copy", "apps": [], "light": null }]));
        let (code, v) = at(Method::Delete, "profiles/FPS", "");
        assert_eq!((code, &v["devices"][0]["activeProfile"]), (200, &json!("Default")));
        assert_eq!(at(Method::Delete, "profiles/Copy", "").0, 200);

        for (m, path, body, want) in [
            (Method::Post, "profiles", "nope", 400),
            (Method::Post, "profiles", r#"{"name": 5}"#, 400),
            (Method::Post, "profiles", r#"{"name": "default"}"#, 400),
            (Method::Post, "profiles", r#"{"name": "X", "from": "Gone"}"#, 404),
            (Method::Put, "profiles/Gone", r#"{"active": true}"#, 404),
            (Method::Put, "profiles/Default", r#"{"active": false}"#, 400),
            (Method::Put, "profiles/Default", r#"{"name": ""}"#, 400),
            (Method::Put, "profiles/Default", r#"{"apps": "game.exe"}"#, 400),
            (Method::Put, "profiles/Default", r#"{"name": "Changed", "apps": ["game"]}"#, 400),
            (Method::Delete, "profiles/Gone", "", 404),
            (Method::Delete, "profiles/Default", "", 400),
            (Method::Post, "import-gg", "", 404), // no such model
        ] {
            assert_eq!(at(m, path, body).0, want, "{path} {body}");
        }
        assert_eq!(call(&s, Method::Post, "/api/v1/gear/Nothing/profiles", r#"{"name": "X"}"#).0, 404);
        assert_eq!(crate::lock(&s).config.gear["Test Board"], crate::config::GearConfig::default(), "a refused change changes nothing");

        // Another look on the keyboard is refused exactly while GG runs.
        crate::lock(&s).config.gear.get_mut("Test Board").unwrap().active_mut().light = Some(Default::default());
        assert_eq!(at(Method::Post, "profiles", r#"{"name": "Dark"}"#).0, 200);
        let gg = crate::headset::gg_running();
        assert_eq!(at(Method::Put, "profiles/Dark", r#"{"active": true}"#).0, if gg { 409 } else { 200 });
    }

    #[test]
    fn gear_settings_are_checked() {
        let s = state();
        test_board();
        let put = |what: &str, body: &str| call(&s, Method::Put, &format!("/api/v1/gear/Test%20Board/{what}"), body).0;
        assert_eq!(call(&s, Method::Put, "/api/v1/gear/Nothing/light", r##"{"color": "#ff0000"}"##).0, 404);
        assert_eq!(put("light", r#"{"color": "red"}"#), 400);
        assert_eq!(put("light", r#"{"brightness": 101}"#), 400);
        assert_eq!(put("light", r##"{"color": "#ff0000", "keys": [9]}"##), 400, "not a key of this board");
        assert_eq!(put("actuation", r#"{"mm": 4.1}"#), 400);
        assert_eq!(put("actuation", r#"{"mm": 1.0, "keys": [5]}"#), 400, "not an adjustable key");
        assert_eq!(put("actuation", "nope"), 400);
        for body in [r##"{"colors": {"9": "#ff0000"}}"##, r#"{"colors": {"4": "red"}}"#, r#"{"colors": {"A": "ff0000"}}"#, r#"{"colors": []}"#] {
            assert_eq!(put("light", body), 400, "{body}");
        }
        for body in [r#"{"points": {"5": 1.0}}"#, r#"{"points": {"4": 0}}"#, r#"{"points": 1}"#] {
            assert_eq!(put("actuation", body), 400, "{body}");
        }
        let (code, v) = call(&s, Method::Get, "/api/v1/gear", "");
        assert_eq!((code, &v["devices"][0]["name"], &v["devices"][0]["light"]), (200, &json!("Test Board"), &Value::Null));
    }

    #[test]
    fn keys_over_the_api() {
        let s = state();
        test_board();
        let put = |body: &str| call(&s, Method::Put, "/api/v1/gear/Test%20Board/remap", body);
        let (code, v) = put(r#"{"keys": [4], "do": {"keys": [224, 6]}}"#);
        let board = |v: &Value| v["devices"].as_array().unwrap().iter().find(|d| d["name"] == "Test Board").unwrap()["remap"].clone();
        assert_eq!((code, board(&v)), (200, json!({ "4": { "keys": [224, 6] } })), "also while GG runs: nothing is sent to the keyboard");
        for body in ["nope", "{}", r#"{"keys": [4]}"#, r#"{"keys": [], "do": null}"#, r#"{"keys": [9], "do": null}"#, r#"{"keys": [230], "do": {"keys": [5]}}"#, r#"{"keys": [4], "do": {"keys": [4]}}"#, r#"{"keys": [4], "do": {"keys": [227, 15]}}"#, r#"{"keys": [4], "do": {"macro": []}}"#] {
            assert_eq!(put(body).0, 400, "{body}");
        }
        assert_eq!(crate::lock(&s).config.gear["Test Board"].profiles[0].remap.len(), 1, "a refused change changes nothing");
        assert_eq!(board(&put(r#"{"keys": [4], "do": null}"#).1), json!({}));
        let (code, v) = call(&s, Method::Put, "/api/v1/remaps", r#"{"enabled": false}"#);
        assert_eq!((code, &v["remaps"]["enabled"]), (200, &json!(false)));

        let combo = |body: &str| call(&s, Method::Put, "/api/v1/key-actions", body);
        let (code, v) = combo(r#"{"keys": "Ctrl+Alt+P", "do": {"action": "masterMute"}}"#);
        assert_eq!((code, &v["keyActions"]), (200, &json!({ "Ctrl+Alt+P": { "action": "masterMute" } })));
        let (code, v) = combo(r#"{"keys": "Ctrl+Alt+M", "do": {"action": "masterMute"}}"#);
        assert!(code == 400 && v["error"].as_str().unwrap().contains("already the hotkey"), "{v}");
        let (code, v) = call(&s, Method::Put, "/api/v1/hotkeys", r#"{"keys": {"gameUp": "Ctrl+Alt+P"}}"#);
        assert!(code == 400 && v["error"].as_str().unwrap().contains("already does something else"), "{v}");
        assert_eq!(combo(r#"{"keys": "Ctrl+Alt+P", "do": null}"#).1["keyActions"], json!({}));
    }

    #[test]
    fn headset_settings_are_checked() {
        let s = state();
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{"bands": [1, 2]}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{"flat": true, "for": "mic"}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{"flat": true, "for": "bluetooth"}"#).0, 409, "GG, or no Gen 2");
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/settings", r#"{"sidetone": 4}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/settings", r#"{"micVolume": "high"}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/settings", "nope").0, 400);
        let error = |body| {
            let (code, v) = call(&s, Method::Put, "/api/v1/headset/settings", body);
            (code, v["error"].as_str().unwrap_or_default().to_string())
        };
        assert_eq!(error(r#"{"bluetoothCallSound": 3}"#), (400, "bluetoothCallSound must be 0-2".into()));
        assert_eq!(error(r#"{"bluetoothOnStart": 1}"#).0, 400);
        // No headset plugged in: not known to have Bluetooth settings.
        for body in [r#"{"bluetoothOnStart": true}"#, r#"{"bluetoothCallSound": 2}"#] {
            let (code, text) = error(body);
            assert!(code == 400 && text.contains("Bluetooth"), "{code} {text}");
        }
        assert_eq!(crate::lock(&s).config.headset, Default::default());
    }

    #[test]
    fn enabled_eq_and_reset() {
        let s = state();
        let (code, v) = call(&s, Method::Put, "/api/v1/enabled", r#"{"enabled": true}"#);
        assert_eq!((code, v["enabled"].as_bool()), (200, Some(true)));
        let (code, v) = call(&s, Method::Put, "/api/v1/eq", r#"{"enabled": true}"#);
        assert_eq!((code, v["eq"]["enabled"].as_bool()), (200, Some(true)));
        assert_eq!(call(&s, Method::Put, "/api/v1/enabled", r#"{"on": true}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/eq", "{}").0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/manage-defaults", "{}").0, 400);
        let (code, v) = call(&s, Method::Put, "/api/v1/manage-defaults", r#"{"enabled": true}"#);
        assert_eq!((code, v["manageDefaults"].as_bool()), (200, Some(true)));
        let (code, v) = call(&s, Method::Put, "/api/v1/mirror-headset-mute", r#"{"enabled": true}"#);
        assert_eq!((code, v["mirrorHeadsetMute"].as_bool()), (200, Some(true)));
        assert_eq!(call(&s, Method::Post, "/api/v1/reset-routing", ""), (200, json!({ "ok": true })));
    }

    #[test]
    fn leave_sonar() {
        let s = state();
        {
            let mut st = crate::lock(&s);
            st.snapshot.outputs.push(DeviceInfo::new("sonar-game".into(), "SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)".into()));
            st.snapshot.default_output = Some("sonar-game".into());
            st.config.channels.get_mut("game").unwrap().device = Some("sonar-game".into());
            st.config.original_pins.insert("spotify.exe|out".into(), Some("sonar-game".into()));
        }
        let (_, v) = call(&s, Method::Get, "/api/v1/state", "");
        assert_eq!(v["sonar"], json!({ "channelsOnSonar": ["game"], "defaultsOnSonar": true }));
        assert_eq!(call(&s, Method::Post, "/api/v1/leave-sonar", "{}").0, 400, "output needed");
        assert_eq!(call(&s, Method::Post, "/api/v1/leave-sonar", r#"{"output": "sonar-game"}"#).0, 400, "not to Sonar");
        assert_eq!(call(&s, Method::Post, "/api/v1/leave-sonar", r#"{"output": "nope"}"#).0, 400);
        assert_eq!(call(&s, Method::Post, "/api/v1/leave-sonar", r#"{"output": "{0.0.1.00000000}.{in}"}"#).0, 400, "an input is not an output");
        let (code, v) = call(&s, Method::Post, "/api/v1/leave-sonar", r#"{"output": "{0.0.0.00000000}.{out}"}"#);
        assert_eq!(code, 200);
        assert_eq!(v["sonar"], json!({ "channelsOnSonar": [], "defaultsOnSonar": true }), "Windows defaults are left alone");
        assert_eq!(v["channels"][1]["device"], json!("{0.0.0.00000000}.{out}"));
        assert_eq!(crate::lock(&s).config.original_pins["spotify.exe|out"], None);
    }

    #[test]
    fn device_profiles() {
        let s = state();
        let out = "{0.0.0.00000000}.{out}";
        call(&s, Method::Put, "/api/v1/channels/media", &format!(r#"{{"device": "{out}"}}"#));
        call(&s, Method::Put, "/api/v1/profiles/media/selected", r#"{"id": "sonar-1"}"#);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/media/device-profile", r#"{"device": "x", "profile": "nope"}"#).0, 404);
        let (code, v) = call(&s, Method::Put, "/api/v1/channels/media/device-profile", &format!(r#"{{"device": "{out}", "profile": "user-1"}}"#));
        assert_eq!(code, 200);
        assert_eq!(v["channels"][3]["profile"]["id"], json!("user-1"), "the device's profile wins");
        assert_eq!(v["channels"][3]["deviceProfiles"][out], json!("user-1"));
        let (_, v) = call(&s, Method::Put, "/api/v1/channels/media/device-profile", &format!(r#"{{"device": "{out}", "profile": null}}"#));
        assert_eq!(v["channels"][3]["profile"]["id"], json!("sonar-1"));
    }

    #[test]
    fn hotkeys_and_notifications() {
        let s = state();
        let (code, v) = call(&s, Method::Put, "/api/v1/hotkeys", r#"{"keys": {"micMute": "Ctrl+Shift+F9", "gameUp": null}, "enabled": false}"#);
        assert_eq!(code, 200);
        assert_eq!(v["hotkeys"]["enabled"], json!(false));
        assert_eq!(v["hotkeys"]["keys"]["micMute"], json!("Ctrl+Shift+F9"));
        assert!(v["hotkeys"]["keys"].get("gameUp").is_none());
        assert_eq!(call(&s, Method::Put, "/api/v1/hotkeys", r#"{"keys": {"nope": "Ctrl+M"}}"#).0, 400);
        assert_eq!(call(&s, Method::Put, "/api/v1/hotkeys", r#"{"keys": {"micMute": "M"}}"#).0, 400);
        let (code, v) = call(&s, Method::Put, "/api/v1/ducking", r#"{"enabled": true, "amountDb": -18, "threshold": 5}"#);
        assert_eq!(code, 200);
        assert_eq!(v["ducking"], json!({ "enabled": true, "amountDb": 18.0, "threshold": 1.0, "game": false, "active": false }));
        let (code, v) = call(&s, Method::Put, "/api/v1/monitor", r#"{"enabled": true, "level": 2}"#);
        assert_eq!((code, v["monitor"].clone()), (200, json!({ "enabled": true, "level": 1.0 })));
        let (code, v) = call(&s, Method::Put, "/api/v1/surround", r#"{"enabled": true}"#);
        assert_eq!((code, v["surround"]["enabled"].as_bool()), (200, Some(true)));
        assert_eq!(call(&s, Method::Put, "/api/v1/surround", "{}").0, 400);
        let (code, v) = call(&s, Method::Put, "/api/v1/trials/ducking", r#"{"result": "problem", "note": "ducks on keyboard noise"}"#);
        assert_eq!(code, 200);
        assert_eq!((v["trials"]["ducking"]["result"].as_str(), v["trials"]["ducking"]["note"].as_str()), (Some("problem"), Some("ducks on keyboard noise")));
        assert_eq!(call(&s, Method::Put, "/api/v1/trials/ducking", r#"{"result": "meh"}"#).0, 400);
        let (code, v) = call(&s, Method::Put, "/api/v1/notifications", r#"{"enabled": false}"#);
        assert_eq!((code, v["notifications"].as_bool()), (200, Some(false)));
    }

    #[test]
    fn setups() {
        let s = state();
        call(&s, Method::Put, "/api/v1/channels/media", r#"{"device": "{0.0.0.00000000}.{out}"}"#);
        let (code, v) = call(&s, Method::Put, "/api/v1/setups/TV", "");
        assert_eq!(code, 200);
        assert_eq!(keys(&v), set(&["setups", "active"]));
        assert_eq!(v["active"], json!("TV"));
        assert_eq!(keys(&v["setups"][0]), set(&["name", "devices"]));
        call(&s, Method::Put, "/api/v1/channels/media", r#"{"device": null}"#);
        assert_eq!(call(&s, Method::Get, "/api/v1/setups", "").1["active"], Value::Null);
        let (code, v) = call(&s, Method::Post, "/api/v1/setups/TV/apply", "");
        assert_eq!((code, v["channels"][3]["device"].as_str()), (200, Some("{0.0.0.00000000}.{out}")));
        assert_eq!(call(&s, Method::Post, "/api/v1/setups/Desk/apply", "").0, 404);
        assert_eq!(call(&s, Method::Put, "/api/v1/setups/%20", "").0, 400);
        assert_eq!(call(&s, Method::Delete, "/api/v1/setups/TV", "").1["setups"], json!([]));
        assert_eq!(call(&s, Method::Delete, "/api/v1/setups/TV", "").0, 404);
    }

    #[test]
    fn profiles() {
        let s = state();
        let (code, v) = call(&s, Method::Get, "/api/v1/profiles/media", "");
        assert_eq!(code, 200);
        assert_eq!(keys(&v), set(&["selected", "profiles"]));
        assert_eq!(keys(&v["profiles"][0]), set(&["id", "name", "preset", "source"]));
        assert_eq!(call(&s, Method::Get, "/api/v1/profiles/master", "").0, 404);

        let (_, v) = call(&s, Method::Put, "/api/v1/profiles/media/selected", r#"{"id": "user-1"}"#);
        assert_eq!(v["selected"], json!("user-1"));
        assert_eq!(call(&s, Method::Put, "/api/v1/profiles/media/selected", r#"{"id": "nope"}"#).0, 404);
        assert_eq!(call(&s, Method::Put, "/api/v1/profiles/game/selected", r#"{"id": "user-1"}"#).0, 404, "other channel");

        assert_eq!(call(&s, Method::Get, "/api/v1/profiles/media/sonar-1", "").0, 200);
        assert_eq!(call(&s, Method::Get, "/api/v1/profiles/media/nope", "").0, 404);

        assert_eq!(call(&s, Method::Put, "/api/v1/profiles/media/sonar-1", r#"{"gain": 2}"#).0, 409, "Sonar's profiles are read-only");
        assert_eq!(call(&s, Method::Put, "/api/v1/profiles/media/user-1", r#"{"name": "Mine"}"#).1["name"], json!("Mine"));

        let (code, copy) = call(&s, Method::Post, "/api/v1/profiles/media", r#"{"from": "sonar-1", "name": "Copy"}"#);
        assert_eq!((code, copy["name"].as_str()), (200, Some("Copy")));
        assert_eq!(call(&s, Method::Post, "/api/v1/profiles/media", r#"{"from": "nope"}"#).0, 404);

        assert_eq!(call(&s, Method::Delete, "/api/v1/profiles/media/sonar-1", "").0, 404, "only user profiles");
        let (_, v) = call(&s, Method::Delete, "/api/v1/profiles/media/user-1", "");
        assert_eq!(v["selected"], Value::Null, "deleting the selected profile clears the choice");
        assert_eq!(v["profiles"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn events_only_when_something_changed() {
        let s = state();
        let (mut st, mut hs) = (String::new(), String::new());
        let first = changes(&s, &mut st, &mut hs);
        assert!(first.starts_with("event: headset\ndata: null\n\nevent: state\ndata: {"), "{first}");
        assert!(first.ends_with("}\n\n"));
        assert_eq!(changes(&s, &mut st, &mut hs), "", "nothing new");
        call(&s, Method::Put, "/api/v1/channels/game", r#"{"volume": 0.5}"#);
        let next = changes(&s, &mut st, &mut hs);
        assert!(next.starts_with("event: state\ndata: ") && next.contains(r#""volume":0.5"#), "{next}");
        crate::lock(&s).headset = Some(crate::headset::Status { connected: true, battery: 80, charging: false, game: 100, chat: 100, mic_muted: false, settings: Default::default() });
        let next = changes(&s, &mut st, &mut hs);
        assert!(next.starts_with("event: headset\ndata: {") && next.contains("event: state"), "headset is in the state too");
    }

    #[test]
    fn decode_path_segments() {
        assert_eq!(decode("%7B0.0.0%7D.%7Bab%7D"), "{0.0.0}.{ab}");
        assert_eq!(decode("Discord.exe"), "Discord.exe");
        assert_eq!(decode("a%2"), "a%2");
        assert_eq!(decode("%zz"), "%zz");
        assert_eq!(decode("%a\u{e9}"), "%a\u{e9}", "a character of two bytes right after %a");
    }


    #[test]
    fn state_json_survives_a_poisoned_lock() {
        let state = crate::engine::tests::state();
        crate::engine::tests::poison(&state);
        let v = state_json(&state);
        assert_eq!(v["enabled"], json!(false));
    }

    #[test]
    fn only_our_page_and_local_programs() {
        for (host, origin, ok) in [
            (Some("127.0.0.1:47800"), None, true),
            (Some("LOCALHOST:47800"), Some("http://localhost:47800"), true),
            (None, None, true),
            (Some("127.0.0.1:47800"), Some("https://evil.example"), false),
            (Some("127.0.0.1:47800"), Some("null"), false),
            (Some("127.0.0.1:47800"), Some("http://127.0.0.1:3000"), false),
            (Some("evil.example:47800"), None, false),
            (Some("127.0.0.1:47800.evil.example"), None, false),
        ] {
            assert_eq!(allowed(host, origin, 47800), ok, "{host:?} {origin:?}");
        }
    }

    /// The real server over TCP: strangers, large bodies, odd paths and a client that stalls.
    #[test]
    fn server_stays_up() {
        use std::io::Write;
        crate::config::tests::sandbox();
        let server = std::sync::Arc::new(Server::http("127.0.0.1:0").unwrap());
        let addr = server.server_addr().to_ip().unwrap();
        for _ in 0..2 {
            let (server, s, (tx, _)) = (server.clone(), state(), std::sync::mpsc::channel());
            std::thread::spawn(move || serve(&server, &s, &tx));
        }
        let open = |request: String| {
            let mut c = std::net::TcpStream::connect(addr).unwrap();
            c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            c.write_all(request.as_bytes()).unwrap();
            c
        };
        let status = |first: &str, headers: &str, body: &str| -> String {
            let mut buf = [0u8; 12];
            open(format!("{first} HTTP/1.1\r\nHost: {addr}\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len())).read_exact(&mut buf).unwrap();
            String::from_utf8_lossy(&buf[9..]).into_owned()
        };
        assert_eq!(status("PUT /api/v1/channels/game", "", r#"{"volume": 0.5}"#), "200");
        assert_eq!(status("PUT /api/v1/channels/game", "Origin: https://evil.example\r\n", r#"{"volume": 0.5}"#), "403");
        assert_eq!(status("PUT /api/v1/channels/game", "", &" ".repeat(MAX_BODY + 1)), "413");
        assert_eq!(status("PUT /api/v1/gear/%25a%C3%A9/light", "", "{}"), "404");
        let _stalled = open(format!("PUT /api/v1/channels/game HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 20\r\n\r\n{{"));
        for _ in 0..3 {
            assert_eq!(status("GET /api/v1/state", "", ""), "200", "while another client stalls");
        }
    }

    /// Status of a request, and what it told the engine to do.
    fn sent(state: &State, method: Method, url: &str, body: &str) -> (u16, Vec<Cmd>) {
        crate::config::tests::sandbox();
        let (tx, rx) = std::sync::mpsc::channel();
        let code = handle(state, &tx, None, &method, url, body, "test").map_or_else(|e| e.0, |_| 200);
        (code, rx.try_iter().collect())
    }

    #[test]
    fn body_must_be_json_on_every_route_that_takes_one() {
        let s = state();
        let before = serde_json::to_string(&crate::lock(&s).config).unwrap();
        for (method, route) in [
            (Method::Put, "channels/game"),
            (Method::Put, "channels/media/device-profile"),
            (Method::Put, "apps/x.exe"),
            (Method::Put, "default-channel"),
            (Method::Put, "profiles/media/selected"),
            (Method::Post, "profiles/media"),
            (Method::Put, "profiles/media/user-1"),
            (Method::Put, "eq"),
            (Method::Put, "enabled"),
            (Method::Put, "headset/settings"),
            (Method::Put, "headset/eq"),
            (Method::Put, "manage-defaults"),
            (Method::Put, "hotkeys"),
            (Method::Put, "key-actions"),
            (Method::Put, "remaps"),
            (Method::Put, "ducking"),
            (Method::Put, "monitor"),
            (Method::Put, "night"),
            (Method::Post, "walk"),
            (Method::Put, "surround"),
            (Method::Put, "trials/ducking"),
            (Method::Put, "notifications"),
            (Method::Put, "mirror-headset-mute"),
            (Method::Post, "leave-sonar"),
        ] {
            for body in ["", "{\"enabled\": tru"] {
                let (code, cmds) = sent(&s, method.clone(), &format!("/api/v1/{route}"), body);
                assert_eq!((code, cmds.len()), (400, 0), "{method} {route} {body:?}");
            }
        }
        assert_eq!(serde_json::to_string(&crate::lock(&s).config).unwrap(), before, "nothing changed");
    }

    #[test]
    fn changes_reach_the_engine_at_once() {
        let s = state();
        for (method, url, body) in [
            (Method::Put, "/volumeSettings/classic/game/Volume/0.5", ""),
            (Method::Put, "/api/v1/channels/game", r#"{"muted": true}"#),
            (Method::Put, "/api/v1/apps/x.exe", r#"{"channel": "game"}"#),
            (Method::Put, "/api/v1/default-channel", r#"{"channel": "aux"}"#),
            (Method::Put, "/api/v1/enabled", r#"{"enabled": true}"#),
            (Method::Put, "/api/v1/eq", r#"{"enabled": true}"#),
            (Method::Put, "/api/v1/profiles/media/selected", r#"{"id": "user-1"}"#),
            (Method::Put, "/api/v1/profiles/media/user-1", r#"{"gain": 3}"#),
        ] {
            let (code, cmds) = sent(&s, method, url, body);
            assert!(code == 200 && matches!(cmds[..], [Cmd::Wake]), "{url}: {code}");
        }
        assert!(matches!(sent(&s, Method::Post, "/api/v1/reset-routing", "").1[..], [Cmd::Reset]), "a wake would not put apps back");
    }

    #[test]
    fn only_the_named_fields_change() {
        let s = state();
        let out = "{0.0.0.00000000}.{out}";
        call(&s, Method::Put, "/api/v1/channels/game", &format!(r#"{{"volume": 0.4, "muted": true, "device": "{out}", "fallback": "{out}"}}"#));
        call(&s, Method::Put, "/api/v1/channels/game", r#"{"volume": 0.6}"#);
        call(&s, Method::Put, "/api/v1/apps/a.exe", r#"{"channel": "game", "volume": 0.5}"#);
        call(&s, Method::Put, "/api/v1/apps/a.exe", r#"{"volume": 0.7}"#);
        call(&s, Method::Put, "/api/v1/apps/b.exe", r#"{"channel": "game", "volume": 0.5}"#);
        call(&s, Method::Put, "/api/v1/apps/b.exe", r#"{"channel": "chat"}"#);
        call(&s, Method::Put, "/api/v1/ducking", r#"{"amountDb": 20, "game": true}"#);
        call(&s, Method::Put, "/api/v1/ducking", r#"{"threshold": 0.5}"#);
        let c = crate::lock(&s).config.clone();
        assert_eq!(c.channels["game"], config::Channel { volume: 0.6, muted: true, device: Some(out.into()), fallback: Some(out.into()), ..Default::default() });
        assert_eq!((c.rules["a.exe"].as_str(), c.app_volume["a.exe"]), ("game", 0.7));
        assert_eq!((c.rules["b.exe"].as_str(), c.app_volume["b.exe"]), ("chat", 0.5));
        assert_eq!(c.duck, config::DuckConfig { enabled: false, amount_db: 20.0, threshold: 0.5, game: true });
    }

    #[test]
    fn out_of_range_numbers_are_clamped() {
        let s = state();
        call(&s, Method::Put, "/api/v1/channels/game", r#"{"volume": -1}"#);
        call(&s, Method::Put, "/volumeSettings/classic/media/Volume/7", "");
        call(&s, Method::Put, "/volumeSettings/classic/media/Volume/-7", "");
        call(&s, Method::Put, "/volumeSettings/classic/aux/Volume/7", "");
        call(&s, Method::Put, "/api/v1/apps/x.exe", r#"{"volume": -0.5}"#);
        call(&s, Method::Put, "/api/v1/monitor", r#"{"level": -1}"#);
        call(&s, Method::Put, "/api/v1/ducking", r#"{"amountDb": 100, "threshold": 0}"#);
        {
            let c = &crate::lock(&s).config;
            assert_eq!((c.channels["game"].volume, c.channels["media"].volume, c.channels["aux"].volume), (0.0, 0.0, 1.0));
            assert_eq!((c.app_volume["x.exe"], c.monitor.level), (0.0, 0.0));
            assert_eq!((c.duck.amount_db, c.duck.threshold), (40.0, 0.001), "threshold 0 would duck on silence");
        }
        call(&s, Method::Put, "/api/v1/ducking", r#"{"amountDb": 0}"#);
        assert_eq!(crate::lock(&s).config.duck.amount_db, 1.0);
    }

    #[test]
    fn one_bad_hotkey_changes_none() {
        let s = state();
        let before = crate::lock(&s).config.hotkeys.clone();
        for body in [r#"{"enabled": false, "keys": {"gameUp": "Ctrl+F1", "micMute": "M"}}"#, r#"{"enabled": false, "keys": {"gameUp": "Ctrl+F1", "nope": "Ctrl+M"}}"#] {
            assert_eq!(call(&s, Method::Put, "/api/v1/hotkeys", body).0, 400);
        }
        let st = crate::lock(&s);
        assert!(st.config.hotkeys_enabled);
        assert_eq!(st.config.hotkeys, before);
    }

    #[test]
    fn channel_ids_and_devices_are_checked() {
        let s = state();
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/nope/device-profile", r#"{"device": null, "profile": null}"#).0, 404);
        assert_eq!(call(&s, Method::Put, "/api/v1/channels/media/device-profile", r#"{"profile": "user-1"}"#).0, 400, "device is required");
        let (_, v) = call(&s, Method::Put, "/api/v1/channels/media/device-profile", r#"{"device": null, "profile": "user-1"}"#);
        assert_eq!(v["channels"][3]["deviceProfiles"], json!({ "default": "user-1" }), "null = Windows default");
        for (method, url) in [(Method::Put, "nope/selected"), (Method::Get, "nope/user-1"), (Method::Post, "nope"), (Method::Put, "nope/user-1"), (Method::Delete, "nope/user-1")] {
            assert_eq!(call(&s, method, &format!("/api/v1/profiles/{url}"), "{}").0, 404, "{url}");
        }
        // The mic cannot leave Sonar for Sonar's own device, nor for an output.
        {
            let mut st = crate::lock(&s);
            st.snapshot.inputs.push(DeviceInfo::new("sonar-mic".into(), "SteelSeries Sonar - Microphone (SteelSeries Sonar Virtual Audio Device)".into()));
            st.config.channels.get_mut("mic").unwrap().device = Some("sonar-mic".into());
        }
        for body in ["{}", r#"{"input": "sonar-mic"}"#, r#"{"input": "{0.0.0.00000000}.{out}"}"#] {
            assert_eq!(call(&s, Method::Post, "/api/v1/leave-sonar", body).0, 400, "{body}");
        }
        let (code, v) = call(&s, Method::Post, "/api/v1/leave-sonar", r#"{"input": "{0.0.1.00000000}.{in}"}"#);
        assert_eq!((code, &v["channels"][5]["device"]), (200, &json!("{0.0.1.00000000}.{in}")));
    }

    #[test]
    fn profile_copies_and_edits() {
        let s = state();
        let (_, copy) = call(&s, Method::Post, "/api/v1/profiles/media", r#"{"from": "sonar-1"}"#);
        assert_eq!((&copy["name"], &copy["source"], &copy["preset"]), (&json!("sonar-1 (copy)"), &json!("user"), &json!(false)));
        assert_eq!(call(&s, Method::Post, "/api/v1/profiles/media", "{}").0, 400);
        assert_eq!(call(&s, Method::Post, "/api/v1/profiles/game", r#"{"from": "sonar-1"}"#).0, 404, "other channel");
        assert_eq!(call(&s, Method::Get, "/api/v1/profiles/media", "").1["selected"], Value::Null, "a copy is not selected");

        let url = format!("/api/v1/profiles/media/{}", copy["id"].as_str().unwrap());
        assert_eq!(call(&s, Method::Put, &url, r#"{"eq": [{},{},{},{},{},{},{},{},{},{},{}]}"#).0, 400, "11 bands");
        assert_eq!(call(&s, Method::Put, &url, r#"{"eq": {"gain": 3}}"#).0, 400);
        let (code, v) = call(&s, Method::Put, &url, r#"{"gain": 99, "eq": [{}, {"enabled": true, "type": "lowPass", "frequency": 1, "gain": -99, "q": 99}]}"#);
        assert_eq!((code, &v["gain"], v["eq"].as_array().unwrap().len()), (200, &json!(24.0), 10));
        assert_eq!(v["eq"][0], copy["eq"][0], "{{}} leaves a band alone");
        assert_eq!(v["eq"][1], json!({ "enabled": true, "type": "lowPass", "frequency": 20.0, "gain": -24.0, "q": 10.0 }));
        let (_, v) = call(&s, Method::Get, "/api/v1/profiles/media/sonar-1", "");
        assert_eq!((&v["gain"], &v["eq"][1]), (&json!(0.0), &copy["eq"][1]), "the original is untouched");
    }

    #[test]
    fn try_it_ids_and_notes_are_limited() {
        let s = state();
        let put = |id: &str, body: &str| call(&s, Method::Put, &format!("/api/v1/trials/{id}"), body);
        assert_eq!(put(&"a".repeat(41), r#"{"result": "works"}"#).0, 400);
        let long = json!({ "result": "works", "note": "\u{e9}".repeat(600) }).to_string();
        let (code, v) = put(&"a".repeat(40), &long);
        assert_eq!((code, v["trials"]["a".repeat(40)]["note"].as_str().unwrap().chars().count()), (200, 500));
        let (_, v) = put(&"a".repeat(40), r#"{"result": ""}"#);
        assert_eq!(v["trials"]["a".repeat(40)]["note"].as_str().unwrap().chars().count(), 500, "no note given: kept");
    }

    #[test]
    fn quit_without_a_tray_says_so() {
        assert_eq!(call(&state(), Method::Post, "/api/v1/quit", "").0, 503);
    }

    #[test]
    fn a_keyboard_with_brightness_keys_has_one_level() {
        let s = state();
        crate::lock(&crate::gear::GEAR).push(crate::gear::Gear {
            name: "Level Board".into(), kind: crate::gear::Kind::Keyboard, ids: vec!["1644".into()], link: None, battery: None, charging: false,
            light_keys: vec![4], actuation_keys: vec![], rapid_known: false, stored_actuation: Default::default(), supported: true, tested: true, error: None,
        });
        if crate::headset::gg_running() {
            return;
        }
        let at = |path: &str| format!("/api/v1/gear/Level%20Board/{path}");
        let put = |path: &str, body: &str| {
            let v = call(&s, Method::Put, &at(path), body).1;
            v["devices"].as_array().unwrap().iter().find(|d| d["name"] == "Level Board").unwrap().clone()
        };
        put("light", r##"{"color": "#ff0000"}"##);
        call(&s, Method::Post, &at("profiles"), r#"{"name": "Two", "from": "Default"}"#);
        call(&s, Method::Post, &at("profiles"), r#"{"name": "Three"}"#);
        let d = put("light", r#"{"brightness": 40}"#);
        let levels = |d: &Value| d["profiles"].as_array().unwrap().iter().map(|p| p["light"]["brightness"].as_u64()).collect::<Vec<_>>();
        assert_eq!((&d["ownLevel"], levels(&d)), (&json!(true), vec![Some(40), Some(40), None]));
        put("profiles/Three", r#"{"active": true}"#);
        assert_eq!(levels(&put("light", r##"{"color": "#00ff00"}"##)), [Some(40); 3], "first colors take the level it is on");
    }

    #[test]
    fn keyboard_screen_over_the_api() {
        let s = state();
        crate::lock(&crate::gear::GEAR).push(crate::gear::Gear {
            name: "Screen Board".into(), kind: crate::gear::Kind::Keyboard, ids: vec!["1644".into()], link: None, battery: None, charging: false,
            light_keys: vec![4], actuation_keys: vec![], rapid_known: false, stored_actuation: Default::default(), supported: true, tested: true, error: None,
        });
        test_board();
        let (put, at) = (|name: &str, body: &str| call(&s, Method::Put, &format!("/api/v1/gear/{name}%20Board/screen"), body), "/api/v1/gear/Screen%20Board/screen");
        assert_eq!(put("Test", r#"{"volume": false}"#).0, 400, "no screen");
        assert_eq!(put("Screen", r#"{"mode": "picture"}"#).0, 400, "no picture yet");
        if crate::headset::gg_running() {
            return assert_eq!(put("Screen", r#"{"mode": "live"}"#).0, 409);
        }
        let pic = "ff".repeat(config::SCREEN_BYTES);
        let (code, v) = put("Screen", &json!({ "mode": "picture", "frames": vec![pic; 40] }).to_string());
        let d = v["devices"].as_array().unwrap().iter().find(|d| d["name"] == "Screen Board").unwrap().clone();
        assert_eq!((code, &d["screen"]["mode"], &d["screen"]["frames"], &d["screen"]["now"]), (200, &json!("picture"), &json!(40), &Value::Null));
        assert_eq!(call(&s, Method::Get, at, "").1["frames"].as_array().unwrap().len(), 40);
        let of_test = v["devices"].as_array().unwrap().iter().find(|d| d["name"] == "Test Board").unwrap()["screen"].clone();
        assert_eq!(of_test, Value::Null);
    }

    /// With GG running (it owns the gear) every change is refused and nothing is stored; without it
    /// they are stored. Which half runs depends on this PC.
    #[test]
    fn gear_changes_build_on_what_is_set() {
        let s = state();
        // Another name than `test_board`: the tests share the list.
        crate::lock(&crate::gear::GEAR).push(crate::gear::Gear {
            name: "Stored Board".into(), kind: crate::gear::Kind::Keyboard, ids: vec!["1646".into()], link: Some("cable"), battery: None, charging: false,
            light_keys: vec![4, 5], actuation_keys: vec![4], rapid_known: true, stored_actuation: [(4, 18), (5, 20)].into(), supported: true, tested: true, error: None,
        });
        let put = |what: &str, body: &str| {
            let (code, v) = call(&s, Method::Put, &format!("/api/v1/gear/Stored%20Board/{what}"), body);
            let d = v["devices"].as_array().and_then(|l| l.iter().find(|d| d["name"] == "Stored Board"));
            (code, d.map(|d| d[what].clone()).unwrap_or_default())
        };
        if crate::headset::gg_running() {
            for (what, body) in [("light", r##"{"color": "#ff0000"}"##), ("light", r#"{"off": true}"#), ("actuation", r#"{"mm": 1.5}"#)] {
                assert_eq!(put(what, body).0, 409, "{what} {body}");
            }
            assert!(crate::lock(&s).config.gear.is_empty());
            return;
        }
        assert_eq!(put("actuation", r#"{"mm": 0.1}"#), (200, json!({ "4": 1, "5": 20 })), "starts from what GG stored");
        assert_eq!(put("actuation", r#"{"mm": 4.0, "keys": [4]}"#), (200, json!({ "4": 40, "5": 20 })));
        assert_eq!(put("light", r##"{"color": "#FF8000", "keys": [4]}"##), (200, json!({ "brightness": 100, "keys": { "4": "ff8000" } })));
        assert_eq!(put("light", r#"{"brightness": 40}"#), (200, json!({ "brightness": 40, "keys": { "4": "ff8000" } })), "colors are kept");
        assert_eq!(put("light", r##"{"color": "#0000ff"}"##), (200, json!({ "brightness": 40, "keys": { "4": "0000ff", "5": "0000ff" } })), "no keys = all");
        assert_eq!(put("light", r##"{"colors": {"4": "#FF0000", "5": "00ff00"}}"##), (200, json!({ "brightness": 40, "keys": { "4": "ff0000", "5": "00ff00" } })), "a theme");
        assert_eq!(put("actuation", r#"{"points": {"4": 0.5}}"#), (200, json!({ "4": 5, "5": 20 })), "a preset");
        assert_eq!(put("actuation", r#"{"points": {"4": 4.0}}"#), (200, json!({ "4": 40, "5": 20 })));
        assert_eq!(put("rapid", r#"{"mm": 0.3}"#), (200, json!({ "4": 3 })), "every adjustable key");
        assert_eq!(put("rapid", r#"{"mm": 5}"#).0, 400);
        assert_eq!(put("rapid", r#"{"off": true, "keys": [4]}"#), (200, json!({})));
        assert_eq!(put("light", r#"{"off": true}"#), (200, Value::Null));
        assert_eq!(crate::lock(&s).config.gear["Stored Board"].profiles[0].actuation, Some([(4, 40), (5, 20)].into()), "lighting off leaves actuation");
    }

    #[test]
    fn headset_changes_wait_for_gg_to_quit() {
        let s = state();
        let settings = call(&s, Method::Put, "/api/v1/headset/settings", r#"{"sidetone": 3}"#).0;
        let eq = call(&s, Method::Put, "/api/v1/headset/eq", r#"{"bands": [99, 1, 0, 0, 0, 0, 0, 0, 0, -99], "name": "Mine"}"#).0;
        let stored = crate::lock(&s).config.headset.clone();
        if crate::headset::gg_running() {
            assert_eq!((settings, eq, stored), (409, 409, Default::default()));
        } else {
            let bands = vec![10.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -10.0];
            let want = config::HeadsetConfig { sidetone: Some(3), eq_bands: Some(bands), eq_name: Some("Mine".into()), ..Default::default() };
            assert_eq!((settings, eq, stored), (200, 200, want));
        }
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{"channel": "media", "profile": "nope"}"#).0, 404);
        assert_eq!(call(&s, Method::Put, "/api/v1/headset/eq", r#"{"channel": "game", "profile": "user-1"}"#).0, 404, "other channel");
    }

    /// The real server on a free port: what clients get on the wire.
    #[test]
    fn over_http() {
        use std::io::Write;
        use std::net::TcpStream;
        crate::config::tests::sandbox();
        let server = bind(0).unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        assert!(addr.ip().is_loopback(), "this PC only");
        let (s, url) = (state(), format!("http://{addr}"));
        let (tx, _rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run(server, s, tx, &url));
        let open = |request: &str, body: &str| {
            let mut c = TcpStream::connect(addr).unwrap();
            c.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            write!(c, "{request} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            c
        };
        let text = |mut c: TcpStream| {
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };
        let page = text(open("GET /", ""));
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("Content-Type: text/html; charset=utf-8"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(config::dir("LOCALAPPDATA").join("server.json")).unwrap()).unwrap();
        assert_eq!(v, json!({ "url": format!("http://{addr}") }), "how clients find the port");

        let missing = text(open("GET /api/v1/nope", ""));
        assert!(missing.starts_with("HTTP/1.1 404") && missing.contains("Content-Type: application/json") && missing.contains(r#"{"error":"#), "{missing}");
        let ok = text(open("PUT /api/v1/channels/game?x=1", r#"{"volume": 0.5}"#));
        assert!(ok.starts_with("HTTP/1.1 200") && ok.contains(r#""volume":0.5"#), "{ok}");

        // Event streams: 8 at once, and other requests are still answered meanwhile.
        let streams: Vec<TcpStream> = (0..MAX_STREAMS)
            .map(|i| {
                let mut c = open("GET /api/v1/events", "");
                let (mut got, mut buf) = (Vec::new(), [0; 4096]);
                while !String::from_utf8_lossy(&got).contains("event: state\ndata: {") {
                    let n = c.read(&mut buf).unwrap();
                    assert!(n > 0, "stream {i} closed: {}", String::from_utf8_lossy(&got));
                    got.extend(&buf[..n]);
                }
                assert!(String::from_utf8_lossy(&got).contains("Content-Type: text/event-stream"));
                c
            })
            .collect();
        assert!(text(open("GET /api/v1/events", "")).starts_with("HTTP/1.1 503"));
        assert!(text(open("GET /mode", "")).starts_with("HTTP/1.1 200"));
        drop(streams);
    }

    #[test]
    fn a_wrong_type_is_refused() {
        let s = state();
        let before = serde_json::to_string(&crate::lock(&s).config).unwrap();
        for (url, body) in [
            ("/api/v1/apps/x.exe", r#"{"channel": 5}"#),
            ("/api/v1/default-channel", r#"{"channel": 5}"#),
            ("/api/v1/channels/game", r#"{"volume": 0.1, "device": 5}"#),
            ("/api/v1/hotkeys", r#"{"keys": {"micMute": 5}}"#),
            ("/api/v1/headset/eq", r#"{"bands": ["a","a","a","a","a","a","a","a","a","a"]}"#),
            ("/volumeSettings/classic/game/Volume/NaN", ""),
        ] {
            assert_eq!(call(&s, Method::Put, url, body).0, 400, "{url} {body}");
        }
        assert_eq!(serde_json::to_string(&crate::lock(&s).config).unwrap(), before, "nothing changed");
    }

    #[test]
    fn deleting_a_profile_leaves_no_dead_pin() {
        let s = state();
        call(&s, Method::Put, "/api/v1/profiles/media/selected", r#"{"id": "sonar-1"}"#);
        call(&s, Method::Put, "/api/v1/channels/media/device-profile", r#"{"device": null, "profile": "user-1"}"#);
        call(&s, Method::Delete, "/api/v1/profiles/media/user-1", "");
        let (_, v) = call(&s, Method::Get, "/api/v1/state", "");
        assert_eq!(v["channels"][3]["profile"]["id"], json!("sonar-1"));
    }
}
