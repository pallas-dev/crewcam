//! A stand-in for the Discord app and its token server, for tests.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PeekNamedPipe,
};
use windows::core::HSTRING;

/// What the stand-in does and remembers.
#[derive(Default)]
pub struct Fake {
    /// The voice channel the user is in, as `GET_SELECTED_VOICE_CHANNEL` answers.
    pub channel: Value,
    /// Events to send: name and data. Sent only if subscribed to.
    pub events: Vec<(String, Value)>,
    /// Access tokens that are still good.
    pub good: Vec<String>,
    /// Refuse approval with this message.
    pub refuse: Option<String>,
    /// Redeem codes only together with the redirect, and renew tokens at all.
    pub wants_redirect: bool,
    pub renews: bool,
    /// The app is not set to 「Public Client」.
    pub private: bool,
    /// Drop the connection once.
    pub hang_up: bool,
    /// Commands received, and forms posted to the token server.
    pub seen: Vec<Value>,
    pub forms: Vec<String>,
}

pub type Shared = Arc<Mutex<Fake>>;

pub fn person(id: &str, name: &str) -> Value {
    json!({"nick": name, "mute": false, "volume": 100,
           "voice_state": {"mute": false, "deaf": false, "self_mute": false, "self_deaf": false, "suppress": false},
           "user": {"id": id, "username": format!("user_{id}"), "global_name": name}})
}

/// Serves `{prefix}0` and a token server; returns the latter's address.
pub fn serve(prefix: &str, fake: Shared) -> String {
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/token", http.local_addr().unwrap());
    let f = fake.clone();
    thread::spawn(move || http.incoming().flatten().for_each(|s| answer_http(s, &f)));
    let name = HSTRING::from(format!("{prefix}0"));
    thread::spawn(move || {
        loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    &name,
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE,
                    1,
                    65536,
                    65536,
                    0,
                    None,
                )
            };
            assert!(!pipe.is_invalid(), "pipe");
            let joined = unsafe { ConnectNamedPipe(pipe, None) };
            if joined.is_ok()
                || joined.is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult())
            {
                let _ = converse(pipe, &fake);
            }
            unsafe { CloseHandle(pipe) }.unwrap();
        }
    });
    url
}

fn write(pipe: HANDLE, op: u32, v: &Value) -> Option<()> {
    let body = v.to_string();
    let mut out = [op.to_le_bytes(), (body.len() as u32).to_le_bytes()].concat();
    out.extend(body.as_bytes());
    unsafe { WriteFile(pipe, Some(&out), None, None) }.ok()
}

fn converse(pipe: HANDLE, fake: &Shared) -> Option<()> {
    let mut buf = Vec::new();
    let mut subscribed: Vec<(String, Value)> = Vec::new();
    loop {
        let mut waiting = 0;
        unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut waiting), None) }.ok()?;
        if waiting > 0 {
            let start = buf.len();
            buf.resize(start + waiting as usize, 0u8);
            unsafe { ReadFile(pipe, Some(&mut buf[start..]), None, None) }.ok()?;
        }
        while buf.len() >= 8 {
            let word = |i: usize| u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
            let (op, len) = (word(0), word(4) as usize);
            if buf.len() < 8 + len {
                break;
            }
            let v: Value = serde_json::from_slice(&buf[8..8 + len]).unwrap();
            buf.drain(..8 + len);
            answer(pipe, op, v, fake, &mut subscribed)?;
        }
        let mut f = fake.lock().unwrap();
        if std::mem::take(&mut f.hang_up) {
            return None;
        }
        let here = f.channel["id"].clone();
        for (evt, data) in std::mem::take(&mut f.events) {
            let wanted = subscribed
                .iter()
                .any(|(e, id)| *e == evt && (id.is_null() || *id == here));
            if wanted {
                let m = json!({"cmd": "DISPATCH", "evt": evt, "data": data, "nonce": null});
                write(pipe, 1, &m)?;
            }
        }
        drop(f);
        thread::sleep(Duration::from_millis(3));
    }
}

fn answer(
    pipe: HANDLE,
    op: u32,
    v: Value,
    fake: &Shared,
    subscribed: &mut Vec<(String, Value)>,
) -> Option<()> {
    let mut f = fake.lock().unwrap();
    f.seen.push(v.clone());
    if op == 0 {
        if v["client_id"] == "100000000000000000" {
            write(
                pipe,
                2,
                &json!({"code": 4000, "message": "Invalid Client ID"}),
            )?;
            return None;
        }
        // A ping in between has to be survived too.
        write(pipe, 3, &json!({"at": 1}))?;
        let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}, "nonce": null});
        return write(pipe, 1, &ready);
    }
    if op != 1 {
        return Some(());
    }
    let evt = v["evt"].as_str().unwrap_or_default().to_string();
    let channel_id = v["args"]["channel_id"].clone();
    let error = |code: i32, message: &str| Err(json!({"code": code, "message": message}));
    let data = match v["cmd"].as_str().unwrap() {
        "AUTHORIZE" => match &f.refuse {
            Some(why) => error(5000, why),
            None => Ok(json!({"code": "the-code"})),
        },
        "AUTHENTICATE" => {
            let token = v["args"]["access_token"].as_str().unwrap();
            match f.good.iter().any(|g| g == token) {
                true => Ok(json!({"user": {"id": "1"}})),
                false => error(4009, "Invalid token"),
            }
        }
        "GET_SELECTED_VOICE_CHANNEL" => Ok(f.channel.clone()),
        "SUBSCRIBE" => {
            subscribed.push((evt.clone(), channel_id));
            Ok(json!({"evt": evt}))
        }
        "UNSUBSCRIBE" => {
            subscribed.retain(|s| *s != (evt.clone(), channel_id.clone()));
            Ok(json!({"evt": evt}))
        }
        _ => error(4002, "Invalid command"),
    };
    let mut reply = json!({"cmd": v["cmd"], "nonce": v["nonce"], "evt": null});
    match data {
        Ok(d) => reply["data"] = d,
        Err(d) => (reply["data"], reply["evt"]) = (d, "ERROR".into()),
    }
    write(pipe, 1, &reply)
}

fn answer_http(mut s: std::net::TcpStream, fake: &Shared) {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
    let form = loop {
        let n = s.read(&mut chunk).unwrap_or(0);
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf).to_string();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse().ok())
                .unwrap_or(0);
            if body.len() >= length {
                break body.to_string();
            }
        }
        if n == 0 {
            return;
        }
    };
    let mut f = fake.lock().unwrap();
    let ok = !f.private
        && match form.contains("grant_type=refresh_token") {
            true => f.renews,
            false => {
                form.contains("code=the-code")
                    && form.contains("code_verifier=")
                    && (!f.wants_redirect || form.contains("redirect_uri="))
            }
        };
    f.forms.push(form);
    let (status, body) = if ok {
        let access = format!("access-{}", f.forms.len());
        f.good.push(access.clone());
        (
            "200 OK",
            json!({"access_token": access, "refresh_token": "refresh", "expires_in": 604800}),
        )
    } else {
        (
            "400 Bad Request",
            json!({"error": if f.private { "invalid_client" } else { "invalid_grant" }}),
        )
    };
    let body = body.to_string();
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}
