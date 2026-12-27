#!/bin/bash
# Makes Debian trixie, or Ubuntu ($KIND), with a desktop ($DESKTOP) and apps on the disk $DISK, in Alpine's own
# installation system (image/live). It first unpacks a small Debian on the disk
# /dev/vdb, and goes on in there, because it needs Debian's tools.
set -euo pipefail
export LC_ALL=C.UTF-8
UBUNTU=; [ "${KIND#ubuntu}" = "$KIND" ] || UBUNTU=yes
if [ -z "${INSIDE:-}" ]; then
  echo "== Fetching Debian's tools"
  T=/work/tools
  DEBIAN=$MIRROR; [ -z "$UBUNTU" ] || DEBIAN=https://deb.debian.org/debian
  mkfs.ext4 -q -E lazy_itable_init=1,lazy_journal_init=1 /dev/vdb; mkdir -p $T; mount /dev/vdb $T
  # These tools are thrown away, so no waiting for the disk after each file.
  mkdir -p $T/etc/dpkg/dpkg.cfg.d; echo force-unsafe-io > $T/etc/dpkg/dpkg.cfg.d/quick
  # A server that does not answer once is asked again.
  for try in 1 2 3; do
    debootstrap --variant=minbase --include=ca-certificates,mmdebstrap,debian-archive-keyring,ubuntu-keyring,zstd,xz-utils,parted,fdisk,e2fsprogs,lvm2,udev,grub-pc-bin,curl,gnupg,python3-minimal trixie $T "$DEBIAN" && break
    [ $try = 3 ] && exit 1
    umount -R $T/proc $T/sys 2>/dev/null || true; rm -rf $T/debootstrap; sleep 10
  done
  mkdir -p $T/src/image; cp -r "$SRC/." $T/src/image/; cp "$SRC"/debian/*.txt $T/src/image/; cp /etc/resolv.conf $T/etc/
  modprobe dm_mod
  for m in dev proc sys; do mount --rbind /$m $T/$m; done; mkdir -p $T/dev/pts; mount -t devpts devpts $T/dev/pts 2>/dev/null || true
  exec chroot $T /usr/bin/env -i INSIDE=1 PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root DISK=$DISK KIND=$KIND DESKTOP=$DESKTOP MIRROR="$MIRROR" bash /src/image/debian/build.sh
fi
SRC=/src/image
OUT=/out
ROOT=/work/root
USERNAME=lxqt
PART=${DISK}1
# The system is on LVM, so that it can grow over more than its first disk.
VOLUME=/dev/mapper/system-root
# Nobody answers for udev in here.
lvm_() { LVM_SUPPRESS_FD_WARNINGS=1 lvm "$@" --config 'activation{udev_sync=0 udev_rules=0} devices{use_devicesfile=0} backup{backup=0 archive=0}'; }
cleanup() {
  set +e
  for m in dev/pts dev proc sys run; do umount -l "$ROOT/$m" 2>/dev/null; done
  umount -l "$ROOT" 2>/dev/null
}
trap cleanup EXIT

mkdir -p "$ROOT" "$OUT"

echo "== Preparing the disk"
printf 'label: dos\nstart=2048, type=8e, bootable\n' | sfdisk -q "$DISK"
for i in $(seq 50); do [ -b "$PART" ] && break; sleep 0.1; done
# Its device is made anew after the partition table was written.
for i in $(seq 20); do lvm_ pvcreate -qq -ff -y "$PART" && break; sleep 0.5; done
lvm_ vgcreate -qq system "$PART"
lvm_ lvcreate -qq -y -W n -l 100%FREE -n root system
mkfs.ext4 -q -L clxqt-root -E lazy_itable_init=1,lazy_journal_init=1,discard "$VOLUME"
mount "$VOLUME" "$ROOT"
mountpoint -q "$ROOT"

echo "== Checking the signing keys"
KEYS=$(mktemp -d /work/keys.XXXXXX)
fetch_key() { # name url fingerprint
  curl -fsSL --retry 3 "$2" -o "$KEYS/$1.asc"
  local got
  got=$(gpg --show-keys --with-colons "$KEYS/$1.asc" | awk -F: '/^pub/{p=1} /^fpr/&&p{print $10; p=0}')
  grep -qx "$3" <<<"$got" || { echo "key $1: fingerprint mismatch: $got" >&2; exit 1; }
}
fetch_key google-chrome https://dl.google.com/linux/linux_signing_key.pub EB4C1BFD4F042F6DDDCCEC917721F63BD38B4796
fetch_key microsoft     https://packages.microsoft.com/keys/microsoft.asc BC528686B50D79E339D3721CEB3E94ADBE1229CF
fetch_key claude-code   https://downloads.claude.ai/keys/claude-code.asc 31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE
fetch_key github-cli    https://cli.github.com/packages/githubcli-archive-keyring.gpg 2C6106201985B60E6C7AC87323F3D4EA75716059
mv "$KEYS/github-cli.asc" "$KEYS/github-cli.gpg"   # a binary file: apt goes by the name
# Symbols for eza's icons. Checked against the hash GitHub shows for the file.
NERD=https://github.com/ryanoasis/nerd-fonts/releases/download/v3.5.1/NerdFontsSymbolsOnly.tar.xz
curl -fsSL --retry 3 "$NERD" -o "$KEYS/nerd.tar.xz"
echo "01172f37db8543edb102e5cb5c64101c9f4686630804d49b419aa07b23a69996  $KEYS/nerd.tar.xz" | sha256sum -c --quiet

echo "== Installing the system and its desktop"
[ -z "$UBUNTU" ] || sed -i -e 's/^linux-image-amd64$/linux-image-virtual/' -e '/^\(firefox-esr.*\|chromium.*\)$/d' "$SRC/packages.txt"
if [ "$DESKTOP" != lxqt ]; then
  # Everything but what belongs to LXQt.
  sed -i -e '/^# --- LXQt/,/^# --- /{/^# --- /!d}' -e "/^pavucontrol-qt$/d; s/^libreoffice-qt6$/$([ "$DESKTOP" = plasma ] && echo libreoffice-kf6 || echo libreoffice-gtk3)/" "$SRC/packages.txt"
  cat "$SRC/$([ -n "$UBUNTU" ] && echo ubuntu || echo $DESKTOP).txt" >> "$SRC/packages.txt"
fi
PKGS=$(sed 's/#.*//' "$SRC/packages.txt" | xargs | tr ' ' ',')
if [ -n "$UBUNTU" ]; then set -- resolute "$ROOT" \
  "deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] $MIRROR resolute main restricted universe multiverse" \
  "deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] $MIRROR resolute-updates main restricted universe multiverse" \
  "deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] $MIRROR resolute-security main restricted universe multiverse"
else set -- trixie "$ROOT" \
  "deb $MIRROR trixie main non-free-firmware" \
  "deb $MIRROR trixie-updates main non-free-firmware" \
  "deb http://security.debian.org/debian-security trixie-security main non-free-firmware"
fi
mmdebstrap --verbose --mode=root --variant=minbase --format=directory \
  --aptopt='APT::Install-Recommends "false"' \
  --aptopt='Acquire::Retries "5"' \
  --dpkgopt="$SRC/files/etc/dpkg/dpkg.cfg.d/90-compact" \
  --include="$PKGS" \
  "$@"

for m in dev dev/pts proc sys; do mount --bind "/$m" "$ROOT/$m"; done
mount -t tmpfs tmpfs "$ROOT/run"
in_guest() { chroot "$ROOT" /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive "$@"; }
printf '#!/bin/sh\nexit 101\n' > "$ROOT/usr/sbin/policy-rc.d"; chmod 755 "$ROOT/usr/sbin/policy-rc.d"

echo "== Setting it up"
rm -f "${ROOT:?}/etc/apt/sources.list" "${ROOT:?}/etc/apt/sources.list.d/0000sources.list" "${ROOT:?}/etc/resolv.conf"
cp -r --no-preserve=ownership,mode "$SRC/files/." "$ROOT/"
chmod 755 "$ROOT"/usr/local/bin/* "$ROOT"/usr/local/sbin/* "$ROOT"/etc/X11/xinit/xinitrc.d/*
chmod 440 "$ROOT/etc/sudoers.d/90-lxqt"
install -d -m 755 "$ROOT/etc/apt/keyrings"
install -m 644 "$KEYS"/*.asc "$KEYS"/*.gpg "$ROOT/etc/apt/keyrings/"
cp /etc/resolv.conf "$ROOT/etc/resolv.conf"

echo "== The look"
if [ "$DESKTOP" = plasma ]; then
  rm -rf "${ROOT:?}/etc/skel/.config/lxqt" "${ROOT:?}/etc/skel/.config/qterminal.org" "${ROOT:?}/usr/local/bin/lxqt-config-monitor"
  cp -r --no-preserve=ownership,mode "$SRC/debian/plasma/." "$ROOT/"
elif [ -n "$UBUNTU" ]; then
  rm -rf "${ROOT:?}/etc/skel/.config/lxqt" "${ROOT:?}/etc/skel/.config/qterminal.org" "${ROOT:?}/usr/local/bin/lxqt-config-monitor" "${ROOT:?}/etc/skel/.xinitrc" "${ROOT:?}/etc/skel/.zprofile" \
    "${ROOT:?}/etc/systemd/system/getty@tty1.service.d" "${ROOT:?}/etc/apt/sources.list.d/debian.sources"
  cp -r --no-preserve=ownership,mode "$SRC/ubuntu/." "$ROOT/"
  in_guest dconf update
elif [ "$DESKTOP" = cosmic ]; then
  rm -rf "${ROOT:?}/etc/skel/.config/lxqt" "${ROOT:?}/etc/skel/.config/qterminal.org" "${ROOT:?}/usr/local/bin/lxqt-config-monitor" "${ROOT:?}/etc/skel/.xinitrc"
  cp -r --no-preserve=ownership,mode "$SRC/wayland/." "$SRC/cosmic/." "$ROOT/"; chmod 755 "$ROOT/usr/local/bin/compact-session"
else
sh "$SRC/files/usr/local/sbin/compact-look" "$ROOT"
install -d "$ROOT/etc/skel/.config/openbox"
sed '0,/<name>Clearlooks</s//<name>microman</' "$ROOT/etc/xdg/openbox/rc.xml" > "$ROOT/etc/skel/.config/openbox/rc.xml"
fi
install -d "$ROOT/usr/local/share/fonts/nerd-symbols"
tar -C "$ROOT/usr/local/share/fonts/nerd-symbols" --no-same-owner -xf "$KEYS/nerd.tar.xz"
in_guest fc-cache -f

# Names that say what the programs do. The rest of each entry is the original.
name() { # id english swedish
  sed -E "/^(Name|GenericName)\[/d; /^GenericName=/d; s/^Name=.*/Name=$2\nName[sv]=$3/" \
    "$ROOT/usr/share/applications/$1.desktop" > "$ROOT/usr/local/share/applications/$1.desktop"
}
if [ "$DESKTOP" = lxqt ]; then
name pcmanfm-qt "File manager" "Filhanterare"
name qterminal "Terminal" "Terminal"
name lxqt-config "All settings" "Alla inställningar"
name pcmanfm-qt-desktop-pref "Desktop and wallpaper" "Skrivbord och bakgrund"
name pavucontrol-qt "Sound" "Ljud"
sed -i 's/--desktop-pref=general/--desktop-pref=bg/' "$ROOT/usr/local/share/applications/pcmanfm-qt-desktop-pref.desktop"
fi

echo "== Terminal tools"
# The plugins named in tmux.conf, so that tmux is ready the first time. tpm
# looks for the others next to tmux.conf.
for r in $(sed -n "s/^set -g @plugin '\(.*\)'/\1/p" "$ROOT/etc/skel/.config/tmux/tmux.conf" | sort -u); do
  P=/etc/skel/.config/tmux/plugins/${r#*/}
  [ "$r" != tmux-plugins/tpm ] || P=/etc/skel/.tmux/plugins/tpm
  in_guest git clone -q --depth 1 "https://github.com/$r" "$P"
  echo "$r $(in_guest git -C "$P" rev-parse HEAD)"
done

echo "== Installing Chrome, VS Code, Claude Code, GitHub CLI"
# The packages would otherwise add their own duplicate repository entries.
printf 'repo_add_once="false"\nrepo_reenable_on_distupgrade="false"\n' > "$ROOT/etc/default/google-chrome"
echo 'code code/add-microsoft-repo boolean false' | in_guest debconf-set-selections
in_guest apt-get update
in_guest apt-get -y dist-upgrade
in_guest apt-get -y --no-install-recommends install google-chrome-stable code claude-code gh
rm -f "${ROOT:?}/etc/cron.daily/google-chrome"
ls "$ROOT/etc/apt/sources.list.d"

if [ "$DESKTOP" = cosmic ]; then
  # Made for Ubuntu 24.04. Debian 13 has everything it needs but one small library.
  curl -fsSL --retry 3 https://mirrors.kernel.org/ubuntu/pool/universe/libd/libdisplay-info/libdisplay-info1_0.1.1-2build1_amd64.deb -o "$ROOT/tmp/libdisplay-info1.deb"
  echo "a3bfce18d53aa9d635d899f1f555e84bbbf2c859d80cef3b4eb1c36b2c772026  $ROOT/tmp/libdisplay-info1.deb" | sha256sum -c --quiet
  in_guest apt-get -y --no-install-recommends install /tmp/libdisplay-info1.deb xdg-desktop-portal-gtk
  in_guest python3 /usr/local/sbin/compact-control install-cosmic
  rm -f "$ROOT/tmp/libdisplay-info1.deb"
  in_guest systemctl disable NetworkManager.service cosmic-greeter.service cosmic-greeter-daemon.service 2>/dev/null || true
  rm -f "${ROOT:?}/etc/systemd/system/display-manager.service"
fi

echo "== User and services"
sed -i -E 's/^# *(en_US.UTF-8|sv_SE.UTF-8|en_GB.UTF-8)/\1/' "$ROOT/etc/locale.gen"
in_guest locale-gen
echo 'LANG=en_US.UTF-8' > "$ROOT/etc/default/locale"
echo Europe/Stockholm > "$ROOT/etc/timezone"
ln -sf /usr/share/zoneinfo/Europe/Stockholm "$ROOT/etc/localtime"
OWN=compact-lxqt; [ -z "$UBUNTU" ] || OWN=ubuntu
echo $OWN > "$ROOT/etc/hostname"
printf '127.0.0.1 localhost\n127.0.1.1 '$OWN'\n::1 localhost ip6-localhost\n' > "$ROOT/etc/hosts"
in_guest useradd -m -u 1000 -s /bin/zsh -G sudo,audio,video,render,input,plugdev,users $USERNAME
in_guest passwd -l root >/dev/null
install -d -o 1000 -g 1000 "$ROOT/home/$USERNAME/Shared"
in_guest systemctl enable compact-control systemd-networkd nftables systemd-timesyncd fstrim.timer compact-apps.timer apt-daily.timer apt-daily-upgrade.timer
in_guest systemctl disable systemd-networkd-wait-online.service 2>/dev/null || true
if [ -n "$UBUNTU" ]; then
  in_guest systemctl set-default graphical.target
  in_guest systemctl disable systemd-resolved.service systemd-networkd-persistent-storage.service 2>/dev/null || true
else
  in_guest systemctl set-default multi-user.target
  in_guest update-alternatives --set x-www-browser /usr/bin/firefox-esr
fi

echo "== Boot loader"
UUID=$(blkid -s UUID -o value "$VOLUME")
sed "s/@UUID@/$UUID/" "$SRC/files/etc/fstab" > "$ROOT/etc/fstab"
in_guest update-initramfs -u -k all
# Written by hand because grub-install probes the build container's devices.
GI="$ROOT/usr/lib/grub/i386-pc"
mkdir -p "$ROOT/boot/grub/i386-pc" "$ROOT/boot/grub/fonts"
cp "$GI"/*.mod "$GI"/*.lst "$GI/boot.img" "$ROOT/boot/grub/i386-pc/"
grub-mkimage -O i386-pc -d "$GI" -o "$ROOT/boot/grub/i386-pc/core.img" -p '(lvm/system-root)/boot/grub' part_msdos lvm ext2 biosdisk
WHOLE=$DISK
# Boot code goes to the MBR (keeping the partition table), core.img to the gap after it.
CORE="$ROOT/boot/grub/i386-pc/core.img"
SECTORS=$(( ($(stat -c %s "$CORE") + 511) / 512 ))
[ "$SECTORS" -lt 2047 ]
python3 - "$ROOT/boot/grub/i386-pc/boot.img" "$CORE" "$WHOLE" "$SECTORS" <<'P'
import struct, sys
boot, core, dev, sectors = open(sys.argv[1],'rb').read(), bytearray(open(sys.argv[2],'rb').read()), sys.argv[3], int(sys.argv[4])
with open(dev, 'r+b') as d:
    old = d.read(512)
    mbr = bytearray(boot[:512])
    mbr[0x5c:0x64] = struct.pack('<Q', 1)      # core.img starts at LBA 1
    mbr[0x64] = 0xff                           # boot from the BIOS drive
    mbr[0x66:0x68] = b'\x90\x90'               # same patch as grub-bios-setup
    mbr[0x1b8:0x1fe] = old[0x1b8:0x1fe]        # disk id and partition table
    core[0x1f4:0x200] = struct.pack('<QHH', 2, sectors - 1, 0x820)
    d.seek(0); d.write(mbr)
    d.seek(512); d.write(core)
P
sync
# First config by hand with the final UUID; the guest regenerates it itself
# (update-grub) on every kernel update.
KVER=$(ls "$ROOT/lib/modules" | sort -V | tail -1)
CMDLINE=$(. "$SRC/files/etc/default/grub"; echo "$GRUB_CMDLINE_LINUX $GRUB_CMDLINE_LINUX_DEFAULT")
cat > "$ROOT/boot/grub/grub.cfg" <<G
set timeout=0
insmod part_msdos
insmod lvm
insmod ext2
search --no-floppy --fs-uuid --set=root $UUID
menuentry "$OWN" {
  linux /boot/vmlinuz-$KVER root=$VOLUME ro $CMDLINE
  initrd /boot/initrd.img-$KVER
}
G

echo "== Checking it"
if [ -n "$UBUNTU" ]; then OWN="gnome-shell nautilus ptyxis gdm3 snap"; elif [ "$DESKTOP" = plasma ]; then OWN="startplasma-x11 kwin_x11 dolphin konsole kate systemsettings"; elif [ "$DESKTOP" = cosmic ]; then OWN="start-cosmic cosmic-comp cosmic-panel cosmic-files cosmic-term wl-paste"; else OWN="pcmanfm-qt startlxqt"; fi
[ -n "$UBUNTU" ] || OWN="$OWN firefox-esr chromium"
for c in $OWN libreoffice google-chrome-stable code claude zsh tmux eza duf gping ncdu tea-cli gh jq dig wget curl ping tracepath mtr ip python3 pip3; do
  in_guest sh -c "command -v $c" >/dev/null || { echo "missing: $c" >&2; exit 1; }
done
[ "$DESKTOP" != lxqt ] || sed -n 's/^\(apps\|favorites\).*desktop\(File\)\?=//p' "$ROOT/etc/skel/.config/lxqt/panel.conf" | while read -r f; do
  [ -f "$ROOT$f" ] || { echo "the panel points to a missing file: $f" >&2; exit 1; }
done
in_guest claude --version
in_guest dpkg-query -W -f '${Package}\t${Version}\t${Architecture}\n' > "$OUT/packages.manifest.txt"

echo "== Cleaning up"
in_guest apt-get clean
in_guest find /var/lib/apt/lists /var/log -type f -delete
rm -f "${ROOT:?}/usr/sbin/policy-rc.d" "${ROOT:?}/var/lib/systemd/random-seed" "${ROOT:?}/var/lib/dbus/machine-id"
: > "$ROOT/etc/machine-id"
printf 'nameserver 10.77.77.1\noptions timeout:3 attempts:3\n' > "$ROOT/etc/resolv.conf"
date -u +%Y%m%dT%H%M%SZ > "$ROOT/etc/compact-lxqt-release"
df -h "$ROOT" | tail -1
for m in dev/pts dev proc sys run; do umount "$ROOT/$m"; done
fstrim "$ROOT" || true
umount "$ROOT"
e2fsck -fp "$VOLUME" || [ $? -le 1 ]
lvm_ vgchange -qq -an system
sync
