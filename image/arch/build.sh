#!/bin/bash
# Makes CachyOS or Omarchy on the disk $DISK, in Alpine's own installation system
# (image/live), with Arch's own package manager, which Alpine has too.
set -euo pipefail
export LC_ALL=C
: "${DISK:?} ${SRC:?} ${MIRROR:?} ${KIND:?} ${DESKTOP:?}"
OMARCHY=; NAME=CachyOS; KERNEL=linux-cachyos
if [ "$KIND" = omarchy ]; then OMARCHY=yes; NAME=Omarchy; KERNEL=linux-omarchy; fi
R=/work/root
KEYS=/work/keys
CACHE=/work/cache
VOLUME=/dev/mapper/system-root
ARCH=https://geo.mirror.pkgbuild.com
# Omarchy has a copy of Arch's packages of its own, that fits its version.
[ -z "$OMARCHY" ] || ARCH=https://stable-mirror.omarchy.org
trap 'set +e; for m in var/cache/pacman/pkg dev/pts dev proc sys run; do umount -l $R/$m 2>/dev/null; done; umount -l $R 2>/dev/null || true' EXIT
# Nobody answers for udev in here.
lvm_() { LVM_SUPPRESS_FD_WARNINGS=1 lvm "$@" --config 'activation{udev_sync=0 udev_rules=0} devices{use_devicesfile=0} backup{backup=0 archive=0}'; }
in_guest() { chroot $R /usr/bin/env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/bin HOME=/root LC_ALL=C.UTF-8 "$@"; }

echo "== Preparing the disk"
modprobe dm_mod
printf 'label: dos\nstart=2048, type=8e, bootable\n' | sfdisk -q "$DISK"; mdev -s
for i in $(seq 20); do lvm_ pvcreate -qq -ff -y "${DISK}1" && break; sleep 0.5; done
lvm_ vgcreate -qq system "${DISK}1"
lvm_ lvcreate -qq -y -W n -l 100%FREE -n root system
mkfs.ext4 -q -L system -E lazy_itable_init=1,lazy_journal_init=1,discard $VOLUME
mkdir -p $R $CACHE $KEYS; mount $VOLUME $R
# What is downloaded is thrown away with this disk.
mkfs.ext4 -q -E lazy_itable_init=1,lazy_journal_init=1 /dev/vdb; mount /dev/vdb $CACHE
mkdir -p $R/var/lib/pacman $R/var/cache/pacman/pkg $R/dev $R/proc $R/sys $R/run $R/etc/pacman.d $R/tmp; chmod 1777 $R/tmp
mount --bind $CACHE $R/var/cache/pacman/pkg
for m in dev proc sys; do mount --bind /$m $R/$m; done; mount -t devpts devpts $R/dev/pts 2>/dev/null || true; mount -t tmpfs -o mode=755 tmpfs $R/run; mkdir -p $R/run/lock

echo "== Checking the signing keys"
KEY=882DCFE48E2051D48E2562ABF3B607488DB35A47
[ -z "$OMARCHY" ] || KEY=40DFB630FF42BCFFB047046CF0134EE680CAC571
curl -fsSL --retry 3 "https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x$KEY" -o $KEYS/own.asc
got=$(gpg --show-keys --with-colons $KEYS/own.asc 2>/dev/null | awk -F: '/^pub/{p=1} /^fpr/&&p{print $10; p=0}')
[ "$got" = $KEY ] || { echo "the key of $NAME is another one: $got"; exit 1; }
K="pacman-key --gpgdir $KEYS/gnupg"
$K --init >/dev/null 2>&1
$K --populate archlinux >/dev/null 2>&1
$K --add $KEYS/own.asc >/dev/null 2>&1; $K --lsign-key $KEY >/dev/null 2>&1

# Packages for newer processors, where this one can run them.
FAST=yes; [ -z "$OMARCHY" ] || FAST=
for flag in avx2 bmi1 bmi2 f16c fma movbe abm; do grep -qw $flag /proc/cpuinfo || FAST=; done
{
  printf '[options]\nArchitecture = x86_64%s\nSigLevel = Required DatabaseOptional\nLocalFileSigLevel = Optional\nParallelDownloads = 8\nDisableDownloadTimeout\nDisableSandbox\n' "${FAST:+ x86_64_v3}"
  if [ -n "$FAST" ]; then for n in cachyos-v3 cachyos-core-v3 cachyos-extra-v3; do printf '[%s]\nServer = %s/x86_64_v3/$repo\n' $n "$MIRROR"; done; fi
  if [ -n "$OMARCHY" ]; then printf '[omarchy]\nServer = %s/stable/$arch\n' "$MIRROR"; else printf '[cachyos]\nServer = %s/x86_64/$repo\n' "$MIRROR"; fi
  for n in core extra multilib; do printf '[%s]\nServer = %s/$repo/os/x86_64\n' $n $ARCH; done
} > /work/pacman.conf
[ -n "$OMARCHY" ] || echo "packages for x86-64-v3: ${FAST:-no}"

echo "== Installing $NAME and its desktop"
pac() { pacman --root $R --dbpath $R/var/lib/pacman --cachedir $CACHE --gpgdir $KEYS/gnupg --config /work/pacman.conf --noconfirm --noprogressbar "$@"; }
cp /etc/resolv.conf $R/etc/resolv.conf
# Its settings have to be there before the kernel makes its boot files.
mkdir -p $R/etc/mkinitcpio.conf.d
echo 'MODULES=(virtio_pci virtio_blk virtio_scsi virtio_gpu dm_mod ext4)
HOOKS=(base udev modconf keyboard keymap block lvm2 filesystems fsck)' > $R/etc/mkinitcpio.conf.d/zz-microman.conf
get() {
  for try in 1 2 3 4; do
    pac -Sy --needed "$@" && return
    [ $try = 4 ] || sleep 10
  done
  exit 1
}
if [ -n "$OMARCHY" ]; then
  # Omarchy starts with Limine and keeps snapshots on btrfs. This system starts
  # with GRUB from LVM, and Microman keeps the snapshots. An empty package says so.
  mkdir -p /work/boot; printf 'pkgname = microman-boot\npkgbase = microman-boot\npkgver = 1-1\npkgdesc = Starts with GRUB in Microman\nurl = https://github.com/andreaswiren/microman\nbuilddate = 1\npackager = Microman\nsize = 0\narch = any\nprovides = omarchy-boot=99\nconflict = omarchy-boot\n' > /work/boot/.PKGINFO
  tar -C /work/boot -czf /work/microman-boot-1-1-any.pkg.tar.gz .PKGINFO
  pac -U /work/microman-boot-1-1-any.pkg.tar.gz
  # The keyboard is known before the kernel makes its boot files.
  printf 'KEYMAP=sv-latin1\nXKBLAYOUT=se,us\n' > $R/etc/vconsole.conf
  get $(sed 's/#.*//' "$SRC/arch/omarchy.txt")
  # Its own list, without what is for real hardware, and Secure Boot.
  get $(sed 's/#.*//' $R/usr/share/omarchy/install/omarchy-base.packages | grep -vxE ' *(asdcontrol|bolt|brightnessctl|ddcutil|omarchy-boot-secure|wireless-regdb)? *')
else
  get $(sed 's/#.*//' "$SRC/arch/cachyos.txt" "$SRC/arch/$DESKTOP.txt")
fi

echo "== Setting it up"
F=$SRC/files
OURS="etc/sysctl.d/60-ping.conf etc/systemd/network/10-nat.network etc/systemd/network/10-nat0.link etc/systemd/system.conf.d/compact.conf etc/systemd/user.conf.d/compact.conf
  etc/systemd/system/compact-control.service etc/systemd/system/serial-getty@ttyS0.service.d/autologin.conf etc/systemd/system/home-lxqt-Shared.mount.d/shared.conf
  etc/systemd/zram-generator.conf etc/udev/rules.d/90-compact.rules etc/polkit-1/rules.d/50-compact-power.rules etc/xdg/autostart/compact-agent.desktop"
# Omarchy has a firewall, a login screen and shell settings of its own.
[ -n "$OMARCHY" ] || OURS="$OURS etc/nftables.conf etc/systemd/system/getty@tty1.service.d/autologin.conf etc/skel/.config/tmux/tmux.conf"
for f in $OURS; do install -D -m 644 $F/$f $R/$f; done
install -D -m 440 $F/etc/sudoers.d/90-lxqt $R/etc/sudoers.d/90-lxqt
for f in usr/local/sbin/compact-control usr/local/bin/compact-files usr/local/bin/compact-agent; do install -D -m 755 $F/$f $R/$f; done
if [ -z "$OMARCHY" ]; then
  sed -E 's#/usr/share/(zsh-[a-z-]+)/#/usr/share/zsh/plugins/\1/#' $F/etc/skel/.zshrc > $R/etc/skel/.zshrc
  cp -r "$SRC/wayland/." $R/; [ "$DESKTOP" != cosmic ] || cp -r "$SRC/cosmic/." $R/
  chmod 755 $R/usr/local/bin/*
fi
sed -i 's/^#\(en_US\|sv_SE\|en_GB\)\.UTF-8/\1.UTF-8/' $R/etc/locale.gen; in_guest locale-gen
echo 'LANG=en_US.UTF-8' > $R/etc/locale.conf; [ -n "$OMARCHY" ] || echo KEYMAP=sv-latin1 > $R/etc/vconsole.conf
ln -sf /usr/share/zoneinfo/Europe/Stockholm $R/etc/localtime
OWN=$(echo $NAME | tr A-Z a-z)
echo $OWN > $R/etc/hostname
printf "127.0.0.1 localhost\n127.0.1.1 $OWN\n::1 localhost ip6-localhost\n" > $R/etc/hosts
if [ -z "$OMARCHY" ]; then
# Which servers it updates from.
cp $R/etc/pacman.conf /work/pacman.guest
{
  sed '/^\[core\]/,$d; s/^Architecture.*/Architecture = auto/; s/^#\(Color\|VerbosePkgLists\)/\1/' /work/pacman.guest | sed '/^\[cachyos/,$d'
  if [ -n "$FAST" ]; then for n in cachyos-v3 cachyos-core-v3 cachyos-extra-v3; do printf '[%s]\nInclude = /etc/pacman.d/cachyos-v3-mirrorlist\n\n' $n; done; fi
  printf '[cachyos]\nInclude = /etc/pacman.d/cachyos-mirrorlist\n\n'
  for n in core extra multilib; do printf '[%s]\nInclude = /etc/pacman.d/mirrorlist\n\n' $n; done
} > $R/etc/pacman.conf
printf 'Server = %s/$repo/os/$arch\n' $ARCH > $R/etc/pacman.d/mirrorlist
fi
in_guest pacman-key --init; in_guest pacman-key --populate
[ -n "$OMARCHY" ] || in_guest pacman -Sy >/dev/null

echo "== User and services"
in_guest ldconfig
SHELL_=/usr/bin/zsh; [ -z "$OMARCHY" ] || SHELL_=/usr/bin/bash
in_guest useradd -m -u 1000 -s $SHELL_ -G wheel,audio,video,render,input,users,systemd-journal lxqt
in_guest passwd -l root >/dev/null
install -d -o 1000 -g 1000 $R/home/lxqt/Shared
in_guest systemctl enable compact-control systemd-networkd systemd-timesyncd fstrim.timer
if [ -n "$OMARCHY" ]; then
  # Its own setup, as its installer does it. It thinks that snapper is there.
  mkdir -p $R/etc/snapper/configs; touch $R/etc/snapper/configs/root
  in_guest OMARCHY_PATH=/usr/share/omarchy omarchy-apply-pacman stable; in_guest pacman -Sy >/dev/null
  in_guest OMARCHY_LOG_TO_STDOUT=1 OMARCHY_MIRROR=stable omarchy-apply-system --install-user lxqt --first-install
  rm -rf "${R:?}/etc/snapper" "${R:?}/etc/conf.d/snapper"
  in_guest runuser -u lxqt -- env HOME=/home/lxqt USER=lxqt LOGNAME=lxqt OMARCHY_INSTALL_LOG_FILE= omarchy-provision-user --force --first-install
  in_guest omarchy-system-login lxqt --autologin
  # The user has no password until one is chosen, so nothing may lock the screen.
  in_guest runuser -u lxqt -- env HOME=/home/lxqt omarchy-toggle-idle stay-awake
  # Its setup turns this off each time it runs, and Microman gives the address.
  mkdir -p $R/etc/systemd/system/compact-control.service.d
  printf '[Unit]\nWants=systemd-networkd.service\n' > $R/etc/systemd/system/compact-control.service.d/network.conf
  in_guest systemctl enable systemd-networkd
  # Its network panel shows the connection, and leaves it alone.
  printf '[main]\nno-auto-default=*\ndns=none\n' > $R/etc/NetworkManager/conf.d/zz-microman.conf
  in_guest systemctl disable systemd-networkd-wait-online.service systemd-resolved.service 2>/dev/null || true
  in_guest systemctl set-default graphical.target
else
  in_guest systemctl enable nftables
  in_guest systemctl disable systemd-networkd-wait-online.service systemd-resolved.service 2>/dev/null || true
  # ananicy crashes in a VM, and there is no Wi-Fi. The network and the login are ours.
  in_guest systemctl disable ananicy-cpp.service cachyos-iw-set-regdomain.path NetworkManager.service cosmic-greeter.service 2>/dev/null || true
  in_guest systemctl set-default multi-user.target
fi

echo "== Boot loader"
UUID=$(blkid -s UUID -o value $VOLUME)
sed "s/@UUID@/$UUID/" $F/etc/fstab > $R/etc/fstab
in_guest grub-install --target=i386-pc --modules='part_msdos lvm ext2 biosdisk' "$DISK"
CMDLINE=$(. $F/etc/default/grub; echo "$GRUB_CMDLINE_LINUX $GRUB_CMDLINE_LINUX_DEFAULT")
sed -i -E "s#^GRUB_TIMEOUT=.*#GRUB_TIMEOUT=0#; s#^GRUB_CMDLINE_LINUX_DEFAULT=.*#GRUB_CMDLINE_LINUX_DEFAULT=\"$CMDLINE\"#" $R/etc/default/grub
# The kernel's files keep their names when it is updated.
cat > $R/boot/grub/grub.cfg <<G
set timeout=0
insmod part_msdos
insmod lvm
insmod ext2
search --no-floppy --fs-uuid --set=root $UUID
menuentry "$NAME" {
  linux /boot/vmlinuz-$KERNEL root=$VOLUME rw $CMDLINE
  initrd /boot/initramfs-$KERNEL.img
}
G

echo "== Checking it"
[ -f $R/boot/vmlinuz-$KERNEL ] && [ -f $R/boot/initramfs-$KERNEL.img ] || { ls -la $R/boot; exit 1; }
if [ -n "$OMARCHY" ]; then OWN="Hyprland quickshell omarchy foot nvim google-chrome-stable ufw"; elif [ "$DESKTOP" = plasma ]; then OWN="startplasma-wayland kwin_wayland plasmashell dolphin konsole kate"; else OWN="start-cosmic cosmic-comp cosmic-panel cosmic-files cosmic-term"; fi
[ -n "$OMARCHY" ] || OWN="$OWN zsh nft"
for c in $OWN firefox libreoffice wl-paste tmux eza duf gping ncdu jq git dig wget curl ping tracepath mtr ip python3 sfdisk partx resize2fs; do
  in_guest sh -c "command -v $c" >/dev/null || { echo "missing: $c"; exit 1; }
done
in_guest visudo -c >/dev/null
in_guest python3 -c 'import PyQt6.QtGui'

echo "== Cleaning up"
mkdir -p $R/var/lib/compact-lxqt
in_guest pacman -Q > $R/usr/share/microman-packages.txt
wc -l < $R/usr/share/microman-packages.txt
umount $R/var/cache/pacman/pkg
rm -rf ${R:?}/var/log/journal ${R:?}/var/log/pacman.log ${R:?}/var/lib/systemd/random-seed ${R:?}/etc/pacman.d/gnupg/S.* ${R:?}/etc/pacman.d/gnupg/*/S.*
: > $R/etc/machine-id
rm -f "${R:?}/etc/resolv.conf"
printf 'nameserver 10.77.77.1\noptions timeout:3 attempts:3\n' > $R/etc/resolv.conf
date -u +%Y%m%dT%H%M%SZ > $R/etc/compact-lxqt-release
df -h $R | tail -1
for p in $(ls /proc | grep '^[0-9]'); do [ "$(readlink /proc/$p/root 2>/dev/null)" != $R ] || kill -9 $p 2>/dev/null || true; done; sleep 0.5
umount $R/dev/pts 2>/dev/null || true
for m in dev proc sys run; do umount $R/$m; done
fstrim $R || true
umount $R; e2fsck -fp $VOLUME || [ $? -le 1 ]
lvm_ vgchange -qq -an system
