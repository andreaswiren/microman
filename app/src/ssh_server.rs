//! An SSH server that only answers on this PC, to test `ssh` with. It is in no
//! real build.

use std::sync::Arc;

use russh::keys::PrivateKey;
use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session, VerifiedPublicKey, run_stream};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};

pub const PASSWORD: &str = "Sommar-2026";

#[derive(Clone, Default)]
pub struct Server {
    /// Lets this key in, as a line of authorized_keys.
    pub key: String,
    user: String,
    line: Vec<u8>,
}

impl Server {
    #[cfg(test)]
    pub fn letting_in(key: &str) -> Self {
        Server { key: key.to_owned(), ..Server::default() }
    }
}

/// Anything may be tried again, as OpenSSH answers.
fn no() -> Auth {
    Auth::Reject { proceed_with_methods: Some(MethodSet::from(&[MethodKind::PublicKey, MethodKind::Password][..])), partial_success: false }
}

impl Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.user = user.to_owned();
        Ok(if password == PASSWORD { Auth::Accept } else { no() })
    }

    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        self.user = format!("{user} with a key");
        let good = russh::keys::ssh_key::PublicKey::from_openssh(&self.key).is_ok_and(|k| k.key_data() == key.public_key.key_data());
        Ok(if good { Auth::Accept } else { no() })
    }

    async fn channel_open_session(&mut self, _: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(&mut self, channel: ChannelId, term: &str, columns: u32, lines: u32, _: u32, _: u32, _: &[(Pty, u32)], session: &mut Session) -> Result<(), Self::Error> {
        session.data(channel, format!("Welcome {}, {term} {columns}x{lines}\r\n$ ", self.user).into_bytes())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn window_change_request(&mut self, channel: ChannelId, columns: u32, lines: u32, _: u32, _: u32, session: &mut Session) -> Result<(), Self::Error> {
        session.data(channel, format!("[{columns}x{lines}]").into_bytes())
    }

    async fn data(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        for &b in data {
            if b != b'\r' {
                self.line.push(b);
                continue;
            }
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
            if line == "exit" {
                session.exit_status_request(channel, 0)?;
                return session.close(channel);
            }
            session.data(channel, format!("\r\nyou said {line}\r\n$ ").into_bytes())?;
        }
        Ok(())
    }
}

/// With a new key of its own each time.
pub async fn serve(listener: tokio::net::TcpListener, server: Server) {
    let (key, _) = crate::ssh::new_pair("server").expect("a key");
    let config = Config { keys: vec![PrivateKey::from_openssh(key.as_bytes()).expect("just made")], auth_rejection_time: std::time::Duration::from_millis(10), ..Config::default() };
    let config = Arc::new(config);
    while let Ok((stream, _)) = listener.accept().await {
        let (config, server) = (config.clone(), server.clone());
        tokio::spawn(async move {
            if let Ok(running) = run_stream(config, stream, server).await {
                let _ = running.await;
            }
        });
    }
}

/// `--test-ssh-server PORT`
#[cfg(feature = "driver")]
pub fn run(port: u16) {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("threads");
    runtime.block_on(async {
        serve(tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("a free port"), Server::default()).await;
    });
}
