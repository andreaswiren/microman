# Puts the engine's files together: stage-engine.sh SOURCE_FOLDER
set -e
cd "$1"; rm -rf stage; mkdir -p stage/bin/share; B=stage/bin
cp qemu-build/qemu-{system-x86_64,system-x86_64w,img}.exe $B/; strip --strip-unneeded $B/*.exe
P=qemu/pc-bios
# SeaBIOS, the graphics start code for the two graphics cards, and QEMU's own
# interrupt helper. Nothing for starting over the network.
for f in bios-256k.bin vgabios-virtio.bin vgabios-stdvga.bin kvmvapic.bin; do cp $P/$f $B/share/; done
cp /ucrt64/bin/libvirglrenderer-1.dll $B/; strip --strip-debug $B/libvirglrenderer-1.dll
bash omarchy/runtime-build/collect-dlls.sh $B stage/dlls.txt
cp out/microman-tpm.exe $B/
cp uefi/uefi-x64.fd $B/share/
# glfix/fetch.py and engine/licences.py add the rest (README.md)
