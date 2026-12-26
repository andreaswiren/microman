# Tools only. The guest itself is bootstrapped from the Debian archive by build-image.sh.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      mmdebstrap debian-archive-keyring ca-certificates curl gnupg python3-minimal \
      fdisk e2fsprogs util-linux qemu-utils grub-pc-bin grub2-common zstd \
  && apt-get clean
