# Builds the graphics library and the engine: build-qemu.sh SOURCE_FOLDER
#
# Only what Microman uses is built in: no window of its own, no VNC, no USB from
# the PC but what Microman hands to it (usb-far), no network that reaches the PC's own network. Vulkan (venus) is built in, but
# a VM only gets it with "3D for programs such as Blender" on.
set -e
cd "$(cygpath -u "$(cd "$1" && pwd -W)")"; export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1777269494
if [ ! -f /ucrt64/lib/pkgconfig/virglrenderer.pc ]; then
  meson setup virgl-build virglrenderer --buildtype=release --prefix=/ucrt64 -Dvenus=true -Dvideo=false -Dtests=false
  ninja -C virgl-build -j 16; meson install -C virgl-build
fi
here=$(pwd -W)  # not to be named in the finished files
# The engine finds its files beside itself. The prefix is only a name, in a place
# where nobody but an administrator could put a file.
mkdir -p qemu-build; cd qemu-build
[ -f build.ninja ] || ../qemu/configure --target-list=x86_64-softmmu --prefix=C:/Windows/qemu \
  --enable-whpx --enable-opengl --enable-virglrenderer --enable-dbus-display --enable-tpm --enable-gnutls --enable-virtfs --enable-dsound --enable-zstd \
  --disable-tcg --disable-sdl --disable-gtk --disable-vnc --disable-spice --disable-curses --disable-slirp --disable-libusb --disable-usb-redir --disable-smartcard \
  --disable-libssh --disable-curl --disable-bzip2 --disable-dmg --disable-png --disable-nettle --disable-gcrypt --disable-guest-agent --disable-rust \
  --extra-cflags="-ffile-prefix-map=$here/=" \
  --disable-debug-info --disable-docs --disable-plugins --audio-drv-list=dsound
ninja -j "${JOBS:-12}" qemu-system-x86_64.exe qemu-system-x86_64w.exe qemu-img.exe
