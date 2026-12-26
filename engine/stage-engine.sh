# Puts the engine's files together: stage-engine.sh SOURCE_FOLDER
set -e
cd "$1"; rm -rf stage; mkdir -p stage/bin/share; B=stage/bin
cp qemu-build/qemu-{system-x86_64,system-x86_64w,img}.exe $B/; strip --strip-unneeded $B/*.exe
P=qemu/pc-bios
for f in bios-256k.bin bios.bin bios-microvm.bin linuxboot_dma.bin multiboot_dma.bin pvh.bin qboot.rom kvmvapic.bin vgabios-virtio.bin vgabios-stdvga.bin vgabios.bin vgabios-bochs-display.bin vgabios-ramfb.bin efi-virtio.rom efi-e1000e.rom pxe-virtio.rom; do cp $P/$f $B/share/; done
cp -r $P/keymaps $B/share/keymaps 2>/dev/null || cp -r qemu-build/pc-bios/keymaps $B/share/keymaps
cp /ucrt64/bin/libvirglrenderer-1.dll $B/; strip --strip-debug $B/libvirglrenderer-1.dll
bash omarchy/runtime-build/collect-dlls.sh $B stage/dlls.txt
cp out/microman-tpm.exe $B/
cp uefi/uefi-x64.fd $B/share/
