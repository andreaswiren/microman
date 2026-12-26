//! SSH connections to other computers, in the terminal panel.
//!
//! They start from this PC, not from a VM. The first time, the key of the
//! server is shown and must be accepted; after that another key is refused.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse as Asked};
use russh::keys::ssh_key::{HashAlg, LineEnding, PrivateKey, PublicKey};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key};
use russh::{ChannelMsg, MethodKind};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::term::{FromShell, Out, Shell, ToShell};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Ssh,
    Rdp,
}

/// Kept in the settings. What is secret is in the credential store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The id of a credential, or empty to be asked.
    pub credential: String,
    /// The server's key, once accepted. For RDP the fingerprint of its certificate.
    pub host_key: String,
    // Only for RDP:
    /// Copied text goes both ways.
    pub clipboard: bool,
    /// Programs there may ask for this PC's passkeys.
    pub passkeys: bool,
    /// The password may go to the server itself.
    pub without_nla: bool,
    pub new_graphics: bool,
    /// Its files come from Windows file sharing, not over SSH.
    pub shares: bool,
    /// For files over SSH: the port, and the key once accepted.
    pub files_port: u16,
    pub files_key: String,
}

impl Default for Connection {
    fn default() -> Self {
        Self { kind: Kind::Ssh, id: String::new(), name: String::new(), host: String::new(), port: 22, user: String::new(), credential: String::new(), host_key: String::new(), clipboard: true, passkeys: false, without_nla: false, new_graphics: false, shares: false, files_port: 22, files_key: String::new() }
    }
}

/// What logs in. Empty fields are not there.
#[derive(Clone, Default)]
pub struct Login {
    pub user: String,
    pub password: Zeroizing<String>,
    pub private_key: Zeroizing<String>,
    pub passphrase: Zeroizing<String>,
}

// ---- keys

/// A new Ed25519 pair: the private and the public one, as OpenSSH writes them.
pub fn new_pair(comment: &str) -> Result<(Zeroizing<String>, String)> {
    let seed = Zeroizing::new(crate::passkey::random::<32>());
    let pair = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed);
    let mut key = PrivateKey::from(pair);
    key.set_comment(comment);
    Ok((key.to_openssh(LineEnding::LF)?, key.public_key().to_openssh()?))
}

/// Reads a private key file, also PuTTY's, and gives its public key.
pub fn public_key(private: &str, passphrase: &str) -> Result<String> {
    let password = (!passphrase.is_empty()).then_some(passphrase);
    let key = decode_secret_key(private, password).map_err(|e| match (e, password) {
        (russh::keys::Error::KeyIsEncrypted, _) => anyhow::anyhow!("The key has a passphrase. Type it first."),
        (_, Some(_)) => anyhow::anyhow!("This passphrase does not open the key, or it is not a private key."),
        _ => anyhow::anyhow!("This is not a private key that can be used, or it needs its passphrase."),
    })?;
    Ok(key.public_key().to_openssh()?)
}

pub fn fingerprint(key: &str) -> String {
    PublicKey::from_openssh(key).map(|k| k.fingerprint(HashAlg::Sha256).to_string()).unwrap_or_default()
}

// ---- the terminal

/// Reads what is typed while nothing runs yet.
struct Typing {
    from_window: Arc<Mutex<Receiver<ToShell>>>,
    out: Out,
    size: Arc<Mutex<(u16, u16)>>,
}

impl Typing {
    /// The next thing from the window. None: the tab was closed.
    async fn next(&self) -> Option<ToShell> {
        loop {
            let m = self.from_window.lock().unwrap().try_recv();
            match m {
                Ok(ToShell::Size(c, l)) => {
                    *self.size.lock().unwrap() = (c, l);
                    return Some(ToShell::Size(c, l));
                }
                Ok(m) => return Some(m),
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => tokio::time::sleep(Duration::from_millis(8)).await,
            }
        }
    }

    fn say(&mut self, text: &str) {
        self.out.data(shown(text).as_bytes());
    }

    async fn ask(&mut self, question: &str, show: bool) -> Result<Zeroizing<String>> {
        self.say(question);
        let mut line = Zeroizing::new(Vec::<u8>::new());
        loop {
            let data = match self.next().await {
                None => bail!(Closed),
                Some(ToShell::Size(..)) => continue,
                Some(ToShell::Data(d)) => Zeroizing::new(d),
            };
            for &b in data.iter() {
                match b {
                    b'\r' | b'\n' => {
                        self.out.data(b"\r\n");
                        return Ok(Zeroizing::new(String::from_utf8_lossy(&line).into_owned()));
                    }
                    3 | 4 => bail!("cancelled"),
                    0x7f | 8 => {
                        // One whole character.
                        while line.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
                        if show {
                            self.out.data(b"\x08 \x08");
                        }
                    }
                    b if b >= 32 && line.len() < 1024 => {
                        line.push(b);
                        if show {
                            self.out.data(&[b]);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Text from the server before login: it may not move the cursor or fake a question.
fn shown(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').collect::<String>().replace('\n', "\r\n")
}

pub struct Client {
    typing: Arc<tokio::sync::Mutex<Typing>>,
    host: String,
    known: String,
    refused: Arc<Mutex<Option<String>>>,
    /// The key of a server that is not known yet.
    new_key: Arc<Mutex<String>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let refuse = |why: String| {
            *self.refused.lock().unwrap() = Some(why);
            Ok(false)
        };
        // A certificate is judged by the key in it, like any other server's.
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(c) => PublicKey::from(c.public_key().clone()),
        };
        let Ok(text) = PublicKey::from(key.key_data().clone()).to_openssh() else { return refuse("the server's key cannot be read".into()) };
        let print = fingerprint(&text);
        if text == self.known {
            return Ok(true);
        }
        if !self.known.is_empty() {
            return refuse(format!(
                "{} has another key than before. Somebody may be pretending to be it. The new key is {print}, the known one {}. If the server was set up again, choose Forget its key on the connection's page",
                self.host, fingerprint(&self.known)
            ));
        }
        *self.new_key.lock().unwrap() = text.clone();
        let mut typing = self.typing.lock().await;
        let question = format!("{} is new. Its key is\n  {} {print}\nCompare it with what the server's owner gave you.\nType yes to trust it: ", self.host, key.algorithm());
        match typing.ask(&question, true).await {
            Ok(answer) if answer.trim().eq_ignore_ascii_case("yes") => {
                typing.out.send(FromShell::HostKey(text));
                Ok(true)
            }
            _ => refuse("its key was not accepted".into()),
        }
    }

    async fn auth_banner(&mut self, banner: &str, _: &mut client::Session) -> Result<(), Self::Error> {
        // More is not a greeting.
        let banner: String = banner.chars().take(4000).collect();
        self.typing.lock().await.say(&format!("{}\n", banner.trim_end()));
        Ok(())
    }
}

pub fn shell(connection: Connection, login: Login) -> Shell {
    Box::new(move |columns, lines, from_window, out| {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
        let result = runtime.block_on(run(connection, login, (columns, lines), from_window, out));
        runtime.shutdown_background();
        result
    })
}

async fn run(c: Connection, login: Login, size: (u16, u16), from_window: Receiver<ToShell>, mut out: Out) -> Result<()> {
    let from_window = Arc::new(Mutex::new(from_window));
    let size = Arc::new(Mutex::new(size));
    let typing = Arc::new(tokio::sync::Mutex::new(Typing { from_window: from_window.clone(), out: out.clone(), size: size.clone() }));
    out.data(format!("Connecting to {}...\r\n", shown(&format!("{}:{}", c.host, c.port))).as_bytes());
    let session = open(&c, &login, &typing, &Default::default()).await?;
    let typing = typing.lock().await;

    let mut channel = session.channel_open_session().await?;
    let session = Arc::new(session);
    out.send(FromShell::Files(crate::sftp::Remote::new(session.clone(), None)));
    let (columns, lines) = *size.lock().unwrap();
    channel.request_pty(false, "xterm-256color", columns.into(), lines.into(), 0, 0, &[]).await?;
    channel.request_shell(true).await?;
    let mut code = None;
    loop {
        tokio::select! {
            m = typing.next() => match m {
                None => break,
                Some(ToShell::Data(d)) => channel.data_bytes(d).await?,
                Some(ToShell::Size(c, l)) => channel.window_change(c.into(), l.into(), 0, 0).await?,
            },
            m = channel.wait() => match m {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    let mut out = out.clone();
                    // The window may be slow, and this thread also answers the server.
                    if !tokio::task::spawn_blocking(move || out.data(&data)).await? {
                        break;
                    }
                }
                Some(ChannelMsg::Failure) => bail!("the server gives no terminal"),
                Some(ChannelMsg::ExitStatus { exit_status }) => code = Some(exit_status),
                Some(ChannelMsg::Close) => break,
                None if code.is_none() => bail!("the connection was lost"),
                None => break,
                _ => {}
            },
        }
    }
    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    Ok(())
}

/// Connects and logs in.
async fn open(c: &Connection, login: &Login, typing: &Arc<tokio::sync::Mutex<Typing>>, new_key: &Arc<Mutex<String>>) -> Result<client::Handle<Client>> {
    let config = Arc::new(client::Config { keepalive_interval: Some(Duration::from_secs(30)), keepalive_max: 4, nodelay: true, ..Default::default() });
    let stream = tokio::time::timeout(Duration::from_secs(20), tokio::net::TcpStream::connect((c.host.as_str(), c.port)));
    let stream = stream.await.ok().context("the server does not answer")?.with_context(|| format!("{} cannot be reached", c.host))?;
    let _ = stream.set_nodelay(true);
    let refused = Arc::new(Mutex::new(None));
    let handler = Client { typing: typing.clone(), host: c.host.clone(), known: c.host_key.clone(), refused: refused.clone(), new_key: new_key.clone() };
    let mut session = match client::connect_stream(config, stream, handler).await {
        Ok(s) => s,
        Err(e) => match refused.lock().unwrap().take() {
            Some(why) => bail!("{why}"),
            None => bail!("no secure connection: {e}"),
        },
    };

    let mut typing = typing.lock().await;
    let user = match (login.user.trim(), c.user.trim()) {
        ("", "") => typing.ask("User name: ", true).await?.trim().to_owned(),
        (_, user) if !user.is_empty() => user.to_owned(),
        (user, _) => user.to_owned(),
    };
    log_in(&mut session, &user, login, &mut typing).await?;
    Ok(session)
}
/// How it went to log in without a terminal.
pub enum Quiet {
    In(crate::sftp::Remote),
    /// The server is new, and this is its key.
    New(String),
    /// It needs a user name or password that works. False: none was tried.
    Login(bool),
}

/// Logs in for the files only, without asking anything. Waits for the server.
pub fn quietly(c: &Connection, login: &Login) -> Result<Quiet> {
    if login.password.is_empty() && login.private_key.is_empty() {
        return Ok(Quiet::Login(false));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    // Nobody is there, so every question ends it.
    let typing = Typing { from_window: Arc::new(Mutex::new(std::sync::mpsc::channel().1)), out: Out::nobody(), size: Default::default() };
    let new_key = Arc::new(Mutex::new(String::new()));
    let result = runtime.block_on(async {
        let session = open(c, login, &Arc::new(tokio::sync::Mutex::new(typing)), &new_key).await?;
        anyhow::Ok(Arc::new(session))
    });
    let result = match result {
        Ok(session) => {
            let handle = runtime.handle().clone();
            let _inside = handle.enter();
            return Ok(Quiet::In(crate::sftp::Remote::new(session, Some(runtime))));
        }
        Err(e) => e,
    };
    runtime.shutdown_background();
    let key = std::mem::take(&mut *new_key.lock().unwrap());
    if !key.is_empty() {
        return Ok(Quiet::New(key));
    }
    if result.is::<Closed>() || result.is::<NobodyIn>() { Ok(Quiet::Login(true)) } else { Err(result) }
}

/// Nobody answers the question.
#[derive(Debug)]
struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("closed")
    }
}

impl std::error::Error for Closed {}

#[derive(Debug)]
struct NobodyIn;

impl std::fmt::Display for NobodyIn {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the server let nobody in with this login")
    }
}

impl std::error::Error for NobodyIn {}

async fn log_in(session: &mut client::Handle<Client>, user: &str, login: &Login, typing: &mut Typing) -> Result<()> {
    let mut left = match session.authenticate_none(user).await? {
        AuthResult::Success => return Ok(()),
        AuthResult::Failure { remaining_methods, .. } => remaining_methods,
    };
    if !login.private_key.is_empty() && left.contains(&MethodKind::PublicKey) {
        let mut passphrase = login.passphrase.clone();
        let key = loop {
            match decode_secret_key(&login.private_key, (!passphrase.is_empty()).then(|| passphrase.as_str())) {
                Ok(k) => break k,
                Err(russh::keys::Error::KeyIsEncrypted) if passphrase.is_empty() => passphrase = typing.ask("Passphrase of the key: ", false).await?,
                Err(e) => bail!("the private key cannot be used: {e}"),
            }
        };
        // Newer servers refuse RSA keys with SHA-1.
        let hash = session.best_supported_rsa_hash().await?.flatten().or(Some(HashAlg::Sha512));
        match session.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await? {
            AuthResult::Success => return Ok(()),
            AuthResult::Failure { remaining_methods, partial_success } => {
                left = remaining_methods;
                if !partial_success {
                    typing.say("The server did not accept the key.\n");
                }
            }
        }
    }
    let mut saved = Some(login.password.clone()).filter(|p| !p.is_empty());
    for _ in 0..4 {
        if left.contains(&MethodKind::Password) {
            let password = match saved.take() {
                Some(p) => p,
                None => typing.ask(&format!("Password for {user}: "), false).await?,
            };
            match session.authenticate_password(user, password.as_str()).await? {
                AuthResult::Success => return Ok(()),
                AuthResult::Failure { remaining_methods, partial_success } => {
                    left = remaining_methods;
                    if !partial_success {
                        typing.say("The server did not accept the password.\n");
                    }
                }
            }
        } else if left.contains(&MethodKind::KeyboardInteractive) {
            // Also codes from a phone or a token.
            let mut asked = session.authenticate_keyboard_interactive_start(user, None).await?;
            let mut any = false;
            loop {
                let prompts = match asked {
                    Asked::Success => return Ok(()),
                    Asked::Failure { remaining_methods, .. } => {
                        left = remaining_methods;
                        if any {
                            typing.say("The server did not accept that.\n");
                        } else {
                            // It would do the same again.
                            left.remove(MethodKind::KeyboardInteractive);
                        }
                        break;
                    }
                    Asked::InfoRequest { name, instructions, prompts } => {
                        for text in [name, instructions].iter().filter(|t| !t.trim().is_empty()) {
                            typing.say(&format!("{text}\n"));
                        }
                        prompts
                    }
                };
                ensure!(prompts.len() <= 20, "the server asks for too much");
                let mut answers = vec![];
                any |= !prompts.is_empty();
                for p in &prompts {
                    // Only the usual question gets the saved password.
                    let usual = !p.echo && prompts.len() == 1 && p.prompt.to_lowercase().contains("password");
                    answers.push(match saved.take_if(|_| usual) {
                        Some(p) => p.to_string(),
                        None => typing.ask(&p.prompt, p.echo).await?.to_string(),
                    });
                }
                asked = session.authenticate_keyboard_interactive_respond(answers).await?;
            }
        } else {
            break;
        }
    }
    bail!(NobodyIn)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::{Connection, Login, fingerprint, new_pair, public_key, shell, shown};
    use crate::ssh_server::{PASSWORD, Server, serve};
    use crate::term::{FromShell, Out, ToShell};

    /// Runs a connection, answers `replies` when their questions come, and
    /// gives all that was shown, the accepted key and how it ended.
    fn talk(c: &Connection, login: Login, replies: &[(&str, &str)]) -> (String, String, String) {
        let (to, from_window) = channel();
        let (out, mut shown) = Out::pair();
        let run = shell(c.clone(), login);
        let ended = std::thread::spawn(move || run(80, 24, from_window, out).err().map(|e| format!("{e:#}")).unwrap_or_default());
        let (mut text, mut key, mut at, mut replies) = (String::new(), String::new(), 0, replies.iter());
        let mut next = replies.next();
        while let Some(m) = futures::executor::block_on(futures::StreamExt::next(&mut shown)) {
            match m {
                FromShell::Data(d) => text += &String::from_utf8_lossy(&d),
                FromShell::HostKey(k) => key = k,
                FromShell::Ended(_) | FromShell::Files(_) => {}
            }
            while let Some((question, reply)) = next
                && let Some(found) = text[at..].find(question)
            {
                at += found + question.len();
                std::thread::sleep(Duration::from_millis(30));
                let _ = to.send(ToShell::Data(format!("{reply}\r").into_bytes()));
                next = replies.next();
            }
        }
        (text, key, ended.join().unwrap())
    }

    #[test]
    fn logs_in_and_refuses_a_changed_server() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (private, public) = new_pair("me").unwrap();
        let start = |key: &str| {
            let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let port = listener.local_addr().unwrap().port();
            runtime.spawn(serve(listener, Server::letting_in(key)));
            port
        };
        let mut c = Connection { host: "127.0.0.1".into(), port: start(&public), user: "anna".into(), ..Connection::default() };

        let (text, _, why) = talk(&c, Login::default(), &[("trust it: ", "no")]);
        assert!(text.contains("SHA256:") && why.contains("not accepted"), "{text} {why}");

        let (text, key, why) = talk(&c, Login::default(), &[("trust it: ", "yes"), ("Password for anna: ", "wrong"), ("Password for anna: ", PASSWORD), ("Welcome anna", "hej"), ("said hej", "exit")]);
        assert!(text.contains("xterm-256color 80x24") && !text.contains(PASSWORD) && !text.contains("wrong") && why.is_empty(), "{text} {why}");
        assert!(key.starts_with("ssh-ed25519 "));
        c.host_key = key;

        // The stored key, without any question. Then a stored password.
        let (text, _, why) = talk(&c, Login { private_key: private, ..Login::default() }, &[("Welcome anna with a key", "exit")]);
        assert!(!text.contains("trust") && !text.contains("Password") && why.is_empty(), "{text} {why}");
        let (text, _, why) = talk(&c, Login { password: PASSWORD.to_owned().into(), ..Login::default() }, &[("Welcome anna", "exit")]);
        assert!(!text.contains("Password") && why.is_empty(), "{text} {why}");

        c.port = start("");
        let (text, _, why) = talk(&c, Login { password: PASSWORD.to_owned().into(), ..Login::default() }, &[]);
        assert!(why.contains("another key than before") && !text.contains("Welcome"), "{text} {why}");
    }

    #[test]
    fn a_new_pair_belongs_together() {
        let (private, public) = new_pair("me@here").unwrap();
        assert!(private.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") && public.starts_with("ssh-ed25519 ") && public.ends_with(" me@here"));
        assert_eq!(public_key(&private, "").unwrap(), public);
        assert!(fingerprint(&public).starts_with("SHA256:"));
        assert_ne!(new_pair("me@here").unwrap().1, public);
        assert!(public_key("nothing", "").is_err());
    }

    #[test]
    fn a_server_cannot_draw_over_a_question() {
        assert_eq!(shown("a\x1b[2J\x07b\nc\r"), "a[2Jb\r\nc");
    }
}
