//! The network cards in this PC, and whether they can carry VLAN tags.
//!
//! Two things are asked: the driver itself (which options it reports to
//! Windows) and its setting "Packet Priority & VLAN". Whether the switch at the
//! other end of the cable lets a VLAN through cannot be seen from here.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::Ndis::{NDIS_MAC_OPTION_8021Q_VLAN, OID_GEN_MAC_OPTIONS, OID_GEN_MEDIA_CONNECT_STATUS};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};

const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
const NAMES: &str = r"SYSTEM\CurrentControlSet\Control\Network\{4D36E972-E325-11CE-BFC1-08002BE10318}";
/// Has a place on a bus, unlike the ones programs add.
const PHYSICAL: u32 = 4;
const WIFI: u32 = 9;
const ASK_DRIVER: u32 = 0x0017_0002;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Vlan {
    Yes,
    /// The card can, but it is turned off in its settings.
    Off,
    Wifi,
    No,
}

#[derive(Clone, Debug)]
pub struct Card {
    /// The GUID Windows gave it.
    pub id: String,
    pub name: String,
    pub model: String,
    pub connected: bool,
    pub vlan: Vlan,
}

impl Vlan {
    pub fn text(self) -> &'static str {
        match self {
            Vlan::Yes => "Can carry VLANs. The switch port must let the VLAN through too.",
            Vlan::Off => "Can carry VLANs, but it is turned off. In Device Manager, open the card, Advanced, and turn on \"Packet Priority & VLAN\".",
            Vlan::Wifi => "Wi-Fi does not carry VLAN tags. Use a card with a cable.",
            Vlan::No => "Its driver does not say that it can carry VLANs. Try the driver from the card's maker instead of the one from Windows.",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Vlan::Yes => "VLAN supported",
            Vlan::Off => "VLAN turned off",
            Vlan::Wifi | Vlan::No => "No VLAN support",
        }
    }
}

/// `setting` is the driver's own, `options` what it answered.
fn judge(media: u32, setting: Option<u32>, options: Option<u32>) -> Vlan {
    let says = options.map(|o| o & NDIS_MAC_OPTION_8021Q_VLAN != 0);
    match (setting, says) {
        _ if media == WIFI => Vlan::Wifi,
        (Some(s), _) if s & 2 == 0 => Vlan::Off,
        (_, Some(true)) | (Some(_), None) => Vlan::Yes,
        _ => Vlan::No,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(key: &str, name: &str) -> Option<String> {
    let mut data = [0u16; 512];
    let mut size = size_of_val(&data) as u32;
    let code = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ, null_mut(), data.as_mut_ptr().cast(), &mut size) };
    (code == 0).then(|| String::from_utf16_lossy(&data[..(size as usize / 2).saturating_sub(1)]))
}

fn number(key: &str, name: &str) -> Option<u32> {
    let (mut data, mut size) = (0u32, 4u32);
    let code = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut data).cast(), &mut size) };
    (code == 0).then_some(data)
}

/// One question to the driver. None: it is not there or does not answer.
fn ask(id: &str, question: u32) -> Option<u32> {
    unsafe {
        let device = CreateFileW(wide(&format!(r"\\.\{id}")).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if device == INVALID_HANDLE_VALUE {
            return None;
        }
        let (mut answer, mut got) = (0u32, 0u32);
        let ok = DeviceIoControl(device, ASK_DRIVER, (&raw const question).cast(), 4, (&raw mut answer).cast(), 4, &mut got, null_mut());
        CloseHandle(device);
        (ok != 0 && got == 4).then_some(answer)
    }
}

pub fn cards() -> Vec<Card> {
    let mut all = Vec::new();
    // Windows numbers them, with gaps where one was removed.
    for n in 0..200 {
        let key = format!(r"{CLASS}\{n:04}");
        let Some(id) = text(&key, "NetCfgInstanceId") else { continue };
        if number(&key, "Characteristics").unwrap_or(0) & PHYSICAL == 0 {
            continue;
        }
        // The setting is kept as text.
        let setting = text(&key, "*PriorityVLANTag").and_then(|s| s.trim().parse().ok());
        let model = text(&key, "DriverDesc").unwrap_or_default();
        all.push(Card {
            name: text(&format!(r"{NAMES}\{id}\Connection"), "Name").unwrap_or_else(|| model.clone()),
            connected: ask(&id, OID_GEN_MEDIA_CONNECT_STATUS) == Some(0),
            vlan: judge(number(&key, "*PhysicalMediaType").unwrap_or(0), setting, ask(&id, OID_GEN_MAC_OPTIONS)),
            model,
            id,
        });
    }
    all.sort_by_key(|c| (!c.connected, c.vlan != Vlan::Yes, c.name.clone()));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_judged_by_its_driver_and_its_setting() {
        const TAGS: Option<u32> = Some(NDIS_MAC_OPTION_8021Q_VLAN | 0x40);
        assert_eq!(judge(14, Some(3), TAGS), Vlan::Yes);
        assert_eq!(judge(14, Some(2), None), Vlan::Yes);
        assert_eq!(judge(14, None, TAGS), Vlan::Yes);
        assert_eq!(judge(14, Some(1), TAGS), Vlan::Off);
        assert_eq!(judge(14, Some(0), None), Vlan::Off);
        // Its setting is on, but the driver itself says no.
        assert_eq!(judge(14, Some(3), Some(0x40)), Vlan::No);
        assert_eq!(judge(14, None, None), Vlan::No);
        assert_eq!(judge(WIFI, Some(3), TAGS), Vlan::Wifi);
    }

    #[test]
    fn the_cards_here_can_be_read() {
        for c in cards() {
            let options = ask(&c.id, OID_GEN_MAC_OPTIONS);
            println!("{} | {} | connected {} | {:?} | driver {options:x?}", c.name, c.model, c.connected, c.vlan);
            assert!(c.id.starts_with('{') && !c.name.is_empty());
        }
    }
}
