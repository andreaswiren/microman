# Builds the TPM 2.0 library: build-tpm-lib.sh SOURCE_FOLDER
set -e
cd "$1"; export LC_ALL=C
mkdir -p tpm-build
[ -f libtpms/configure ] || (cd libtpms && NOCONFIGURE=1 ./autogen.sh)
cd tpm-build
[ -f Makefile ] || ../libtpms/configure --with-tpm2 --without-tpm1 --with-openssl --disable-shared --enable-static CPPFLAGS="-I$(cygpath -m "$1/../../tpm/include")" CFLAGS="-O2 -g0 -Wno-error"
make -k -C src -j 8
