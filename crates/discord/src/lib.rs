//! Who is speaking in the voice channel the user is in, read from the Discord
//! app on this PC over its local RPC pipe. No audio is involved: Discord only
//! says who starts and stops speaking.
//!
//! Discord does not approve apps for this (`rpc.voice.read`) in general, and
//! forbids shipping an app id in open source code, but everyone may use it
//! with an app of their own. So each user registers one (a name and two
//! settings, no secret) and gives crewcam its id; Discord then asks them once
//! whether to allow it.
//!
//! <https://docs.discord.com/developers/topics/rpc>

mod pipe;
mod token;
mod voice;

pub use token::REDIRECT;
pub use voice::{Channel, Member, match_names};

use pipe::Pipe;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use token::{Token, TokenError};

/// Where users register their app.
pub const PORTAL_URL: &str = "https://discord.com/developers/applications";

/// Discord turns the app away for want of a secret.
const NOT_PUBLIC: &str = "Public Client 꺼져 있음\n「페이지 열기」 > Public Client 켜기 > 「Save Changes」 > 다시 「연동」";

const SCOPES: [&str; 2] = ["rpc", "rpc.voice.read"];
/// How often the pipe is checked while connected.
const POLL: Duration = Duration::from_millis(10);
/// Before trying again when Discord is not running or went away.
const RETRY: Duration = Duration::from_secs(5);
/// Discord answers from memory; only the user's approval takes longer.
const ANSWER: Duration = Duration::from_secs(20);

/// Events of the voice channel the user is in.
const CHANNEL_EVENTS: [&str; 5] = [
    "VOICE_STATE_CREATE",
    "VOICE_STATE_UPDATE",
    "VOICE_STATE_DELETE",
    "SPEAKING_START",
    "SPEAKING_STOP",
];

/// What to talk to; the defaults are the real Discord.
#[derive(Debug, Clone)]
pub struct Config {
    /// Pipe name up to its number.
    pub pipe: String,
    pub token_url: String,
    /// Where the token is kept (encrypted); `None` keeps it in memory only.
    pub token_file: Option<PathBuf>,
}

impl Config {
    pub fn new(token_file: Option<PathBuf>) -> Self {
        Self {
            pipe: r"\\.\pipe\discord-ipc-".into(),
            token_url: "https://discord.com/api/oauth2/token".into(),
            token_file,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    /// Not set up, or disconnected by the user.
    #[default]
    Off,
    /// The Discord app is not running; tried again on its own.
    NoDiscord,
    Connecting,
    /// Discord is asking the user whether to allow it.
    Approve,
    Ready,
    /// Needs the user: what went wrong.
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub status: Status,
    /// The voice channel the user is in, if any.
    pub channel: Option<Channel>,
}

/// The page with the OAuth2 settings of the user's app.
pub fn settings_url(app_id: &str) -> String {
    format!("{PORTAL_URL}/{app_id}/oauth2")
}

enum Command {
    /// Connects with this app id; `ask` lets Discord ask for approval.
    Connect { client_id: String, ask: bool },
    /// Ends the connection and forgets the token.
    Forget,
}

/// The connection, kept up by its own thread until this is dropped.
pub struct Discord {
    commands: Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
}

impl Discord {
    pub fn start(config: Config) -> Self {
        let (commands, inbox) = channel();
        let shared = Arc::<Mutex<Snapshot>>::default();
        let out = shared.clone();
        let worker = Worker { config, inbox, out };
        if let Err(e) = thread::Builder::new()
            .name("discord".into())
            .spawn(move || worker.run())
        {
            eprintln!("discord: {e}");
        }
        Self { commands, shared }
    }

    /// Connects with the user's app id. Discord asks them to allow it,
    /// unless they already did.
    pub fn connect(&self, client_id: &str) {
        self.command(client_id, true);
    }

    /// Connects only if the user allowed it before, so that nothing pops up
    /// unasked at start.
    pub fn resume(&self, client_id: &str) {
        self.command(client_id, false);
    }

    fn command(&self, client_id: &str, ask: bool) {
        let client_id = client_id.to_string();
        let _ = self.commands.send(Command::Connect { client_id, ask });
    }

    pub fn disconnect(&self) {
        let _ = self.commands.send(Command::Forget);
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// An app id as pasted: 17 to 20 digits.
pub fn parse_app_id(text: &str) -> Option<String> {
    let id = text.trim();
    let ok = (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| id.to_string())
}

/// Why a connection ended.
enum End {
    /// Something new to do came in.
    Command(Command),
    /// The owner is gone.
    Quit,
    NoDiscord,
    /// Discord went away or could not be reached: try again.
    Lost,
    /// Only the user can go on from here. An empty reason is not an error.
    Stuck(String),
}

impl From<std::io::Error> for End {
    fn from(_: std::io::Error) -> Self {
        End::Lost
    }
}

struct Worker {
    config: Config,
    inbox: Receiver<Command>,
    out: Arc<Mutex<Snapshot>>,
}

impl Worker {
    fn show(&self, status: Status, channel: Option<&Channel>) {
        if let Ok(mut s) = self.out.lock() {
            s.status = status;
            s.channel = channel.cloned();
        }
    }

    fn run(self) {
        // The app to stay connected with, and whether Discord may ask.
        let mut app: Option<(String, bool)> = None;
        // Without a token file the token lives here.
        let mut memory: Option<Token> = None;
        loop {
            let end = match &mut app {
                None => match self.inbox.recv() {
                    Ok(c) => End::Command(c),
                    Err(_) => End::Quit,
                },
                Some((id, ask)) => {
                    let session = Session {
                        worker: &self,
                        client_id: id,
                        memory: &mut memory,
                        nonce: 0,
                    };
                    session.run(ask)
                }
            };
            let wait = match end {
                End::Quit => return,
                End::Command(c) => {
                    self.apply(c, &mut app, &mut memory);
                    continue;
                }
                End::Stuck(why) => {
                    app = None;
                    self.show(
                        match why.is_empty() {
                            true => Status::Off,
                            false => Status::Failed(why),
                        },
                        None,
                    );
                    continue;
                }
                End::NoDiscord => Status::NoDiscord,
                End::Lost => Status::Connecting,
            };
            self.show(wait, None);
            match self.inbox.recv_timeout(RETRY) {
                Ok(c) => self.apply(c, &mut app, &mut memory),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn apply(&self, c: Command, app: &mut Option<(String, bool)>, memory: &mut Option<Token>) {
        match c {
            Command::Connect { client_id, ask } => {
                self.show(Status::Connecting, None);
                *app = Some((client_id, ask));
            }
            Command::Forget => {
                *app = None;
                *memory = None;
                if let Some(f) = &self.config.token_file {
                    let _ = std::fs::remove_file(f);
                }
                self.show(Status::Off, None);
            }
        }
    }
}

/// An error Discord answered a command with.
struct Refused {
    code: i64,
    message: String,
}

struct Session<'a> {
    worker: &'a Worker,
    client_id: &'a str,
    memory: &'a mut Option<Token>,
    nonce: u64,
}

impl Session<'_> {
    /// Runs one connection to its end. `ask` is cleared once approved.
    fn run(mut self, ask: &mut bool) -> End {
        match self.go(ask) {
            Ok(never) => match never {},
            Err(end) => end,
        }
    }

    fn go(&mut self, ask: &mut bool) -> Result<std::convert::Infallible, End> {
        let mut pipe = Pipe::open(&self.worker.config.pipe).ok_or(End::NoDiscord)?;
        self.worker.show(Status::Connecting, None);
        pipe.send(
            pipe::HANDSHAKE,
            &json!({"v": 1, "client_id": self.client_id}),
        )?;
        let hello = Instant::now() + ANSWER;
        while self.next(&mut pipe, Some(hello))?["evt"] != "READY" {}

        self.log_in(&mut pipe, ask)?;
        self.worker.show(Status::Ready, None);
        self.follow(&mut pipe)
    }

    /// The next message with something in it. Also where commands from the
    /// app come in.
    fn next(&mut self, pipe: &mut Pipe, until: Option<Instant>) -> Result<Value, End> {
        loop {
            while let Some((op, body)) = pipe.poll()? {
                match op {
                    pipe::FRAME => return Ok(body),
                    pipe::PING => pipe.send(pipe::PONG, &body)?,
                    pipe::CLOSE => return Err(closed(&body)),
                    _ => {}
                }
            }
            if until.is_some_and(|t| Instant::now() > t) {
                return Err(End::Lost);
            }
            match self.worker.inbox.recv_timeout(POLL) {
                Ok(c) => return Err(End::Command(c)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(End::Quit),
            }
        }
    }

    fn send(&mut self, pipe: &mut Pipe, cmd: &str, evt: &str, args: Value) -> Result<String, End> {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        let mut body = json!({"cmd": cmd, "args": args, "nonce": nonce});
        if !evt.is_empty() {
            body["evt"] = evt.into();
        }
        pipe.send(pipe::FRAME, &body)?;
        Ok(nonce)
    }

    /// Sends a command and waits for its answer.
    fn call(
        &mut self,
        pipe: &mut Pipe,
        cmd: &str,
        args: Value,
        until: Option<Instant>,
    ) -> Result<Result<Value, Refused>, End> {
        let nonce = self.send(pipe, cmd, "", args)?;
        loop {
            let mut m = self.next(pipe, until)?;
            if m["nonce"] == nonce.as_str() {
                return Ok(match m["evt"] == "ERROR" {
                    true => Err(refused(&m["data"])),
                    false => Ok(m["data"].take()),
                });
            }
        }
    }

    fn log_in(&mut self, pipe: &mut Pipe, ask: &mut bool) -> Result<(), End> {
        if let Some(mut token) = self.saved() {
            let mut fresh = false;
            if token.is_old() {
                match self.renew(&token) {
                    Ok(t) => (token, fresh) = (t, true),
                    Err(TokenError::Network(_)) if token.is_expired() => return Err(End::Lost),
                    Err(_) => {}
                }
            }
            if self.authenticate(pipe, &token)? {
                *ask = false;
                return Ok(());
            }
            // Withdrawn, or not as good as its date says.
            if !fresh {
                match self.renew(&token) {
                    Ok(t) if self.authenticate(pipe, &t)? => {
                        *ask = false;
                        return Ok(());
                    }
                    Err(TokenError::Network(_)) => return Err(End::Lost),
                    _ => {}
                }
            }
            if !*ask {
                return Err(End::Stuck("디스코드 승인 만료 · 다시 「연동」".into()));
            }
        }
        if !*ask {
            return Err(End::Stuck(String::new()));
        }
        let token = self.approve(pipe)?;
        if !self.authenticate(pipe, &token)? {
            return Err(End::Stuck(
                "디스코드 승인 확인 실패 · 잠시 뒤 다시 「연동」".into(),
            ));
        }
        *ask = false;
        Ok(())
    }

    fn saved(&self) -> Option<Token> {
        let memory = self.memory.clone();
        memory
            .filter(|t| t.client_id == self.client_id)
            .or_else(|| {
                let file = self.worker.config.token_file.as_ref()?;
                Token::load(file, self.client_id)
            })
    }

    fn keep(&mut self, token: &Token) {
        if let Some(f) = &self.worker.config.token_file
            && let Err(e) = token.save(f)
        {
            eprintln!("discord: token not saved: {e}");
        }
        *self.memory = Some(token.clone());
    }

    fn renew(&mut self, old: &Token) -> Result<Token, TokenError> {
        let token = token::renew(&self.worker.config.token_url, old)?;
        self.keep(&token);
        Ok(token)
    }

    /// Whether Discord takes the token.
    fn authenticate(&mut self, pipe: &mut Pipe, token: &Token) -> Result<bool, End> {
        let until = Some(Instant::now() + ANSWER);
        let args = json!({"access_token": token.access});
        Ok(self.call(pipe, "AUTHENTICATE", args, until)?.is_ok())
    }

    /// Has Discord ask the user, and gets a token for their yes.
    fn approve(&mut self, pipe: &mut Pipe) -> Result<Token, End> {
        // Better told before the user is asked to approve than after.
        if !token::is_public(&self.worker.config.token_url, self.client_id) {
            return Err(End::Stuck(NOT_PUBLIC.into()));
        }
        let (verifier, challenge) = token::pkce()
            .ok_or_else(|| End::Stuck("보안 코드 만들기 실패 · 다시 「연동」".into()))?;
        self.worker.show(Status::Approve, None);
        let args = json!({
            "client_id": self.client_id,
            "scopes": SCOPES,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        });
        // However long the user takes.
        let data = self
            .call(pipe, "AUTHORIZE", args, None)?
            .map_err(|e| End::Stuck(explain(&e)))?;
        self.worker.show(Status::Connecting, None);
        let code = data["code"].as_str().unwrap_or_default();
        let url = &self.worker.config.token_url;
        let token = token::redeem(url, self.client_id, code, &verifier).map_err(|e| {
            End::Stuck(match e {
                TokenError::Network(e) => {
                    format!("디스코드 서버 연결 실패 · 다시 「연동」\n({e})")
                }
                TokenError::Rejected(e) if e == "invalid_client" => NOT_PUBLIC.into(),
                TokenError::Rejected(e) => {
                    format!("승인 코드 거절됨 ({e})\nOAuth2 > Redirects에 {REDIRECT} 있는지 확인")
                }
            })
        })?;
        self.keep(&token);
        Ok(token)
    }

    /// Follows the user from voice channel to voice channel, and who speaks there.
    fn follow(&mut self, pipe: &mut Pipe) -> Result<std::convert::Infallible, End> {
        const WHERE: &str = "GET_SELECTED_VOICE_CHANNEL";
        self.send(pipe, "SUBSCRIBE", "VOICE_CHANNEL_SELECT", json!({}))?;
        self.send(pipe, WHERE, "", json!({}))?;
        // The channel subscribed to, and what is known about it.
        let mut at: Option<String> = None;
        let mut channel: Option<Channel> = None;
        loop {
            let m = self.next(pipe, None)?;
            let (cmd, evt) = (
                m["cmd"].as_str().unwrap_or_default(),
                m["evt"].as_str().unwrap_or_default(),
            );
            let data = &m["data"];
            if evt == "ERROR" {
                let e = refused(data);
                eprintln!("discord: {cmd}: {} {}", e.code, e.message);
                continue;
            }
            match (cmd, evt) {
                ("DISPATCH", "VOICE_CHANNEL_SELECT") => {
                    let id = data["channel_id"].as_str();
                    self.subscribe(pipe, &mut at, id)?;
                    channel = None;
                    // Asked after subscribing, so nobody slips in between.
                    if id.is_some() {
                        self.send(pipe, WHERE, "", json!({}))?;
                    }
                }
                (WHERE, _) => {
                    let found = Channel::read(data);
                    let id = found.as_ref().map(|c| c.id.as_str());
                    if id != at.as_deref() {
                        // Right after connecting: subscribe, then look again.
                        self.subscribe(pipe, &mut at, id)?;
                        if id.is_some() {
                            self.send(pipe, WHERE, "", json!({}))?;
                        }
                        channel = found;
                    } else {
                        // Someone may have started speaking meanwhile.
                        let speaking = channel.take().map(|c| c.speaking);
                        channel = found.map(|c| Channel {
                            speaking: speaking.unwrap_or_default(),
                            ..c
                        });
                    }
                }
                ("DISPATCH", event) => {
                    let elsewhere = data["channel_id"]
                        .as_str()
                        .is_some_and(|id| Some(id) != at.as_deref());
                    match channel.as_mut().filter(|_| !elsewhere) {
                        Some(c) => c.apply(event, data),
                        None => continue,
                    }
                }
                _ => continue,
            }
            self.worker.show(Status::Ready, channel.as_ref());
        }
    }

    /// Moves the channel events over from channel `at` to `to`.
    fn subscribe(
        &mut self,
        pipe: &mut Pipe,
        at: &mut Option<String>,
        to: Option<&str>,
    ) -> Result<(), End> {
        if at.as_deref() == to {
            return Ok(());
        }
        for (cmd, id) in [("UNSUBSCRIBE", at.as_deref()), ("SUBSCRIBE", to)] {
            if let Some(id) = id {
                for event in CHANNEL_EVENTS {
                    self.send(pipe, cmd, event, json!({"channel_id": id}))?;
                }
            }
        }
        *at = to.map(str::to_string);
        Ok(())
    }
}

fn refused(data: &Value) -> Refused {
    Refused {
        code: data["code"].as_i64().unwrap_or(0),
        message: data["message"].as_str().unwrap_or_default().to_string(),
    }
}

/// What a closing message means.
fn closed(body: &Value) -> End {
    match body["code"].as_i64() {
        Some(4000) => End::Stuck("없는 Client ID · OAuth2 페이지에서 다시 복사".into()),
        _ => End::Lost,
    }
}

/// Why Discord would not let the user approve, and what to do about it.
fn explain(e: &Refused) -> String {
    let m = e.message.to_lowercase();
    if m.contains("redirect") {
        format!("Redirects 주소 없음\nOAuth2 > Redirects에 {REDIRECT} 추가 > 저장")
    } else if m.contains("invalid_scope") || m.contains("scope") {
        "앱을 만든 계정으로만 연동 가능\n디스코드 로그인 계정과 앱 소유자(팀 말고 본인) 확인".into()
    } else if m.contains("denied") || m.contains("cancel") || m.contains("closed") {
        "디스코드에서 승인 취소됨 · 다시 하려면 「연동」".into()
    } else {
        format!("디스코드 승인 창 열기 실패 ({} {})", e.code, e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids() {
        assert_eq!(
            parse_app_id(" 1234567890123456789\n").as_deref(),
            Some("1234567890123456789")
        );
        for bad in ["", "12345", "12345678901234567x", "123456789012345678901"] {
            assert_eq!(parse_app_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn refusals_say_what_to_do() {
        let say = |m: &str| {
            explain(&Refused {
                code: 5000,
                message: m.into(),
            })
        };
        assert!(say("OAuth2 Error: invalid_scope: bad").contains("계정"));
        assert!(say("OAuth2 Error: invalid_request: Missing \"redirect_uri\"").contains(REDIRECT));
        assert!(say("OAuth2 Error: access_denied").contains("취소"));
        assert!(say("???").contains("5000"));
    }
}
