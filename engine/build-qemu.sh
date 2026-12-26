# Builds the graphics library and the engine: build-qemu.sh SOURCE_FOLDER
set -e
cd "$1"; export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1777269494
if [ ! -f /ucrt64/lib/pkgconfig/virglrenderer.pc ]; then
  meson setup virgl-build virglrenderer --buildtype=release --prefix=/ucrt64 -Dvenus=true -Dvideo=true -Dtests=false
  ninja -C virgl-build -j 16; meson install -C virgl-build
fi
mkdir -p qemu-build; cd qemu-build
[ -f build.ninja ] || ../qemu/configure --target-list=x86_64-softmmu --prefix=/ucrt64 --enable-whpx --enable-opengl \
  --enable-virglrenderer --enable-slirp --enable-libusb --enable-tpm --enable-gnutls --disable-debug-info --disable-docs --disable-plugins
ninja -j 16 qemu-system-x86_64.exe qemu-system-x86_64w.exe qemu-img.exe
