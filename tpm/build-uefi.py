"""Builds the UEFI firmware in a throwaway VM: python tpm/build-uefi.py DATA_ROOT OUT_FOLDER

TianoCore's edk2, with Secure Boot and TPM 2.0. The settings that Secure Boot
needs to protect are kept by the VM engine (its uefi-vars device), because
Windows' hypervisor has no protected processor mode (SMM) for the firmware.
"""
import io, os, sys, tarfile, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests"))
from vm import VM

TAG, COMMIT = "edk2-stable202611", "556dcfb466e9f05affeaff881d738807f8156d3c"
# Newer than the one edk2 comes with, for its security fixes.
OPENSSL, OPENSSL_COMMIT = "openssl-3.5.10", "938b2b47eb2a7c2d12fd0f23aa14b560249883ca"
FLAGS = "SECURE_BOOT_ENABLE=TRUE QEMU_PV_VARS=TRUE TPM2_ENABLE=TRUE TPM2_CONFIG_ENABLE=TRUE NETWORK_IP6_ENABLE=TRUE FD_SIZE_4MB BUILD_SHELL=FALSE"
BUILD = f"""set -e; cd /tmp; mkdir -p b; sudo mount -t tmpfs -o size=9g none b; sudo chmod 777 b; cd b
git clone -q --depth 1 -b {TAG} https://github.com/tianocore/edk2.git; cd edk2
test "$(git rev-parse HEAD)" = {COMMIT}
git submodule --quiet update --init --depth 1 --jobs 8
git -C CryptoPkg/Library/OpensslLib/openssl fetch -q --depth 1 origin tag {OPENSSL}
git -C CryptoPkg/Library/OpensslLib/openssl checkout -q {OPENSSL}
test "$(git -C CryptoPkg/Library/OpensslLib/openssl rev-parse HEAD)" = {OPENSSL_COMMIT}
export PYTHON_COMMAND=python3 WORKSPACE=$PWD PACKAGES_PATH=$PWD
make -C BaseTools -j12 >/tmp/tools.log 2>&1 || {{ tail -30 /tmp/tools.log; exit 1; }}
set +e; . ./edksetup.sh >/dev/null; set -e
build -q -n 12 -a X64 -t GCC -b RELEASE -p OvmfPkg/OvmfPkgX64.dsc {" ".join("-D " + f for f in FLAGS.split())} >/tmp/uefi.log 2>&1 || {{ tail -40 /tmp/uefi.log; exit 1; }}
cd Build/OvmfX64/RELEASE_GCC/FV; ls -l; cp OVMF_CODE.fd /tmp/uefi-x64.fd; cp $WORKSPACE/License.txt /tmp/edk2-licence.txt; cp $WORKSPACE/CryptoPkg/Library/OpensslLib/openssl/LICENSE.txt /tmp/openssl-licence.txt
cd /tmp; tar -cf - uefi-x64.fd edk2-licence.txt openssl-licence.txt | sudo dd of=/dev/vdb bs=1M; sync"""

root, out = sys.argv[1], os.path.abspath(sys.argv[2])
os.makedirs(out, exist_ok=True)
disk = os.path.join(out, "carry.raw")
with open(disk, "wb") as f:
    f.truncate(16 << 20)
start = time.time()
with VM(root, disks=[(disk, "raw")], cpus=12, memory=14336) as vm:
    for cmd, most in (("sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends build-essential git nasm acpica-tools uuid-dev python3 >/dev/null", 400), (BUILD, 1500)):
        text, code = vm.sh(cmd, most, check=True)
        print(text[-3000:], f"\n({code}, {time.time() - start:.0f} s)", flush=True)
        if code:
            sys.exit(1)
    vm.qmp("quit")
    vm.p.wait(60)
with open(disk, "rb") as f, tarfile.open(fileobj=io.BytesIO(f.read())) as t:
    for m in t:
        if m.isfile() and "/" not in m.name:
            open(os.path.join(out, m.name), "wb").write(t.extractfile(m).read())
            print(m.name, m.size)
os.remove(disk)
