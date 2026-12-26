//! The shared folders of a Windows computer (SMB), for the files panel of a
//! remote desktop. Windows itself does the work; files.rs then sees them as
//! folders of this PC.

use std::ptr::null_mut;

use anyhow::{Result, bail, ensure};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_LOGON_FAILURE, ERROR_SESSION_CREDENTIAL_CONFLICT};
use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
use windows_sys::Win32::NetworkManagement::WNet::{CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_ANY, WNetAddConnection2W, WNetCancelConnection2W};
use windows_sys::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE};
use zeroize::Zeroizing;

/// A login at a server. It ends when this is dropped.
pub struct Shares {
    pipe: Vec<u16>,
    /// The folders, such as `\\server\Papers`.
    pub all: Vec<(String, String)>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The server as Windows writes it in a path.
fn server(host: &str) -> Result<String> {
    ensure!(!host.is_empty() && !host.contains(['\\', '/', '"', ' ', '?', '*']) && !host.chars().any(char::is_control), "this address cannot be used for shared folders");
    // Colons are not allowed there.
    Ok(if host.contains(':') { format!("{}.ipv6-literal.net", host.replace(':', "-").replace('%', "s")) } else { host.to_owned() })
}

/// Waits for the server.
pub fn connect(host: &str, user: &str, password: &str) -> Result<Shares> {
    ensure!(!user.is_empty() && !password.is_empty(), "a user name and a password are needed");
    let server = server(host)?;
    let mut pipe = wide(&format!(r"\\{server}\IPC$"));
    let (user, password) = (wide(user), Zeroizing::new(wide(password)));
    // SAFETY: all zeros is valid, and every text ends with a zero and lives until the call is over.
    let code = unsafe {
        let mut r: NETRESOURCEW = std::mem::zeroed();
        r.dwType = RESOURCETYPE_ANY;
        r.lpRemoteName = pipe.as_mut_ptr();
        WNetAddConnection2W(&r, password.as_ptr(), user.as_ptr(), CONNECT_TEMPORARY)
    };
    match code {
        0 => {}
        ERROR_LOGON_FAILURE => bail!("the user name or password is wrong"),
        ERROR_ACCESS_DENIED => bail!("this user may not use the shared folders"),
        ERROR_BAD_NETPATH | ERROR_BAD_NET_NAME => bail!("Windows file sharing does not answer there. It may be off, or a firewall stops it (port 445)"),
        ERROR_SESSION_CREDENTIAL_CONFLICT => bail!("Windows already uses this server with another user. Close those folders in Explorer first"),
        code => bail!("{}", std::io::Error::from_raw_os_error(code as i32)),
    }
    let mut shares = Shares { pipe, all: vec![] };
    let name = wide(&format!(r"\\{server}"));
    let (mut list, mut count, mut total) = (null_mut::<u8>(), 0, 0);
    // SAFETY: the list is Windows' own, holds `count` entries, and is given back once.
    unsafe {
        let code = NetShareEnum(name.as_ptr(), 1, &mut list, u32::MAX, &mut count, &mut total, null_mut());
        if code == 0 && !list.is_null() {
            for s in std::slice::from_raw_parts(list as *const SHARE_INFO_1, count as usize) {
                // The highest bits only say that it is for administrators.
                if s.shi1_type & 0xff == STYPE_DISKTREE {
                    let mut n = 0;
                    while *s.shi1_netname.add(n) != 0 {
                        n += 1;
                    }
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(s.shi1_netname, n));
                    if !name.contains(['\\', '/']) && name != ".." && name != "." {
                        shares.all.push((name.clone(), format!(r"\\{server}\{name}")));
                    }
                }
            }
        }
        if !list.is_null() {
            NetApiBufferFree(list as *const _);
        }
        ensure!(code == 0, "its shared folders cannot be listed: {}", std::io::Error::from_raw_os_error(code as i32));
    }
    ensure!(!shares.all.is_empty(), "it shares no folders with this user");
    // What people shared comes before Windows' own, such as C$.
    shares.all.sort_by_key(|(n, _)| (n.ends_with('$'), n == "ADMIN$", n.to_lowercase()));
    Ok(shares)
}

impl Drop for Shares {
    fn drop(&mut self) {
        // SAFETY: the text ends with a zero. Without force, so open files are kept.
        unsafe { WNetCancelConnection2W(self.pipe.as_ptr(), 0, 0) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_server_is_only_a_name() {
        assert_eq!(super::server("pc.example").unwrap(), "pc.example");
        assert_eq!(super::server("fe80::1%4").unwrap(), "fe80--1s4.ipv6-literal.net");
        for bad in ["", r"a\b", "a/b", "a b", "a\n"] {
            assert!(super::server(bad).is_err(), "{bad}");
        }
    }
}
