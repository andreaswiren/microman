# The VM engine

QEMU with a few changes, built with only what Microman uses. `components.json`
lists every part, its version, licence and source; the build checks it.

Sources, each in a folder of its own under one work folder:

| Folder | From | Changes |
| --- | --- | --- |
| `qemu` | https://gitlab.com/qemu-project/qemu.git, tag `v11.2.0` | `patches/qemu-11.2.0.patch` |
| `virglrenderer` | https://github.com/cmspam/winq-emu-virglrenderer, commit `e80354b8` | `patches/virglrenderer.patch` |
| `libtpms` | https://github.com/stefanberger/libtpms, commit `e09759c5` (0.10.3) | `../tpm/libtpms-windows.patch` |
| `edk2` | https://github.com/tianocore/edk2, tag `edk2-stable202611` | none, see `../tpm/build-uefi.py` |

The 9p file sharing for Windows and the graphics changes come from
[WINQ-EMU](https://github.com/cmspam/winq-emu-qemu) and
[try-omarchy-windows](https://github.com/omacom/try-omarchy-windows).

In an MSYS2 UCRT64 shell:

    bash engine/build-tpm-lib.sh WORK && bash engine/build-tpm.sh WORK
    bash engine/build-qemu.sh WORK
    bash engine/stage-engine.sh WORK

Then `python glfix/fetch.py …` for the graphics libraries (see that file), and
`python build.py` at the top of the project for the rest.
