#!/bin/bash
# Makes the small Alpine Linux for terminals on the disk $DISK, in Alpine's own
# installation system (image/live).
set -euo pipefail
export LC_ALL=C
: "${DISK:?} ${SRC:?} ${SERVER:?} ${VERSION:?}"
R=/work/root
trap 'set +e; for m in dev proc sys; do umount -l $R/$m 2>/dev/null; done; umount -l $R 2>/dev/null || true' EXIT

echo "== Preparing the disk"
printf 'label: dos\nstart=2048, type=83, bootable\n' | sfdisk -q "$DISK"; mdev -s
mkfs.ext4 -q -L microman -m 1 -E lazy_itable_init=1,lazy_journal_init=1,discard "${DISK}1"
mkdir -p $R; mount "${DISK}1" $R
mkdir -p $R/etc/apk $R/etc/mkinitfs $R/dev $R/proc $R/sys
cp -r /etc/apk/keys $R/etc/apk/; cp /etc/apk/repositories $R/etc/apk/; cp /etc/resolv.conf $R/etc/
echo 'features="base ext4 virtio"' > $R/etc/mkinitfs/mkinitfs.conf
for m in dev proc sys; do mount --bind /$m $R/$m; done
in_guest() { chroot $R /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root "$@"; }

echo "== Installing Alpine $VERSION"
apk add --root $R --initdb --no-cache --no-progress $(sed 's/#.*//' "$SRC/alpine/packages.txt")
cp -r "$SRC/alpine/files/." $R/
cp "$SRC/files/etc/nftables.conf" "$SRC/files/etc/sudoers.d/90-lxqt" /tmp/
install -m 644 /tmp/nftables.conf $R/etc/nftables.conf
install -D -m 440 /tmp/90-lxqt $R/etc/sudoers.d/90-lxqt
install -m 755 "$SRC/files/usr/local/sbin/compact-control" $R/usr/local/sbin/
install -m 755 "$SRC/files/usr/local/bin/compact-files" $R/usr/local/bin/
install -D -m 644 "$SRC/files/etc/sysctl.d/60-ping.conf" $R/etc/sysctl.d/60-ping.conf
chmod 755 $R/usr/local/bin/* $R/usr/local/sbin/* $R/etc/init.d/microman

echo "== Setting it up"
SKEL=$R/etc/skel; mkdir -p $SKEL/.config/tmux $SKEL/Shared
sed -E 's#/usr/share/(zsh-[a-z-]+)/#/usr/share/zsh/plugins/\1/#' "$SRC/files/etc/skel/.zshrc" > $SKEL/.zshrc
# Without its plugins, which would be fetched from many places.
sed '/^# -- Plugins/,$d; s/ #{cpu_percentage} #{ram_percentage}//' "$SRC/files/etc/skel/.config/tmux/tmux.conf" > $SKEL/.config/tmux/tmux.conf
in_guest addgroup -g 1000 lxqt
in_guest useradd -m -u 1000 -g 1000 -s /bin/zsh -G wheel lxqt
in_guest passwd -l root
touch $R/etc/subuid $R/etc/subgid
# Says that its screen shows no desktop.
mkdir -p $R/etc/systemd/system $R/etc/microman $R/var/lib/compact-lxqt; ln -s /dev/null $R/etc/systemd/system/getty@tty1.service
echo linux-terminal > $R/etc/hostname
printf '127.0.0.1 localhost\n127.0.1.1 linux-terminal\n::1 localhost ip6-localhost\n' > $R/etc/hosts
in_guest cp /usr/share/zoneinfo/Europe/Stockholm /etc/localtime

for s in sysinit:devfs sysinit:mdev sysinit:hwdrivers boot:modules boot:sysctl boot:hostname boot:bootmisc boot:hwclock boot:localmount boot:root boot:fsck default:microman shutdown:killprocs shutdown:mount-ro; do in_guest rc-update -q add ${s#*:} ${s%%:*}; done
printf 'virtio_net\nvirtio_console\n9pnet_virtio\n9p\nnf_tables\n' > $R/etc/modules
sed -i 's/^#\?rc_parallel=.*/rc_parallel="NO"/; s/^#\?rc_interactive=.*/rc_interactive="NO"/' $R/etc/rc.conf
UUID=$(blkid -s UUID -o value "${DISK}1")
echo "UUID=$UUID / ext4 rw,noatime,discard 0 1" > $R/etc/fstab
grub-install --target=i386-pc --boot-directory=$R/boot --modules='part_msdos ext2 biosdisk' --locales= --fonts= --themes= "$DISK"
cat > $R/boot/grub/grub.cfg <<G
set timeout=0
menuentry "Alpine Linux" {
  linux /boot/vmlinuz-virt root=UUID=$UUID rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4 console=ttyS0 console=tty0 quiet
  initrd /boot/initramfs-virt
}
G

echo "== Checking it"
for c in python3 zsh bash tmux eza git ssh curl dig mtr nano ncdu jq sudo nft setpriv setsid sfdisk partx resize2fs pkill visudo chpasswd usermod; do in_guest sh -c "command -v $c" >/dev/null || { echo "missing: $c"; exit 1; }; done
in_guest visudo -c >/dev/null
[ -f $R/boot/vmlinuz-virt ] && [ -f $R/boot/initramfs-virt ]
in_guest apk list -I | sort > $R/usr/share/microman-packages.txt
date -u +%Y%m%dT%H%M%SZ > $R/etc/compact-lxqt-release
printf 'nameserver 10.77.77.1\noptions timeout:3 attempts:3\n' > $R/etc/resolv.conf
rm -rf $R/var/cache/apk/* $R/root/.ash_history $R/boot/grub/i386-pc/*.module
for m in dev proc sys; do umount $R/$m; done
fstrim $R; umount $R; e2fsck -fp "${DISK}1" || [ $? -le 1 ]
