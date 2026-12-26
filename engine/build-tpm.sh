# Builds the TPM program: build-tpm.sh SOURCE_FOLDER PROJECT
set -e
cd "$1"; mkdir -p out
gcc -O2 -Wall -Wextra -static -s -o out/microman-tpm.exe "$2/tpm/tpm.c" -Ilibtpms/include $(find tpm-build -name libtpms.a) -lcrypto -lsystre -ltre -lintl -liconv -lws2_32 -lcrypt32 -lgdi32 -ladvapi32 -lbcrypt -luser32
ls -l out; objdump -p out/microman-tpm.exe | grep "DLL Name"
