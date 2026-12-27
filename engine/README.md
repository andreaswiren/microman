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

The firmware is made before the last of these, by `../tpm/build-uefi.py`, in a VM.

Then the graphics libraries and the licences, where ENGINE is `WORK/stage/bin`:

    python glfix/fetch.py WORK_FOLDER OUT ENGINE MSYS2_FOLDER   # then copy OUT over ENGINE
    python engine/licences.py WORK ENGINE

ANGLE, the graphics library, is built from Google's source at the revision that the newest
Chrome uses, with only its Direct3D 11 part. `../glfix/angle/build.py` names the revision and
says how to move to a newer one. It needs MSYS2's `gn`, `ninja`, `gcc` and `python` (UCRT64).
Put the checksums of its two files in `components.json`.

`python engine/sources.py WORK DOWNLOADS microman-engine-sources.zip` collects the source
code that a release must offer. `python build.py` at the top of the project does the rest.

## When a build stops at a known vulnerability

Update the part if there is a newer version. If the hole cannot matter here, or our
patches fix it, say so with the reason in `vulnerabilities.json`. The reason ends up in
the reports of the release, so it must be true.
