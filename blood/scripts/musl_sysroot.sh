#!/bin/sh
# Collects what a static kiss for musl links: the C library, libcurl, OpenSSL and what they need, as
# Alpine Linux packages them. Run it in Alpine, on the processor that the program is for:
#
#   docker run --rm -v "$PWD":/src alpine:3.22 sh /src/blood/scripts/musl_sysroot.sh /src/target/musl-sysroot
#
# `scripts/build_kiss_blood.py --target ARCH-unknown-linux-musl --musl-sysroot DIR` uses the result.
# The versions are those of the Alpine release, with its security updates.
set -eu
[ $# = 1 ] || { echo "the directory for the result is missing. Usage: musl_sysroot.sh DIR" >&2; exit 2; }
[ -f /etc/alpine-release ] || { echo "this system is not Alpine Linux. Run the script in the image alpine:3.22, as its head shows" >&2; exit 2; }
out=$1
apk add -q --no-cache gcc musl-dev curl-dev curl-static openssl-libs-static nghttp2-static zlib-static \
    brotli-static zstd-static libidn2-static libunistring-static libpsl-static c-ares-dev linux-headers

rm -rf "$out"
mkdir -p "$out/usr/lib" "$out/lib" "$out/kiss"
cp -RL /usr/include "$out/usr/include"
cp /lib/ld-musl-*.so.1 "$out/lib/"
for name in crt1.o crti.o crtn.o rcrt1.o Scrt1.o libc.a libm.a libpthread.a libdl.a librt.a libresolv.a libutil.a; do
    cp "/usr/lib/$name" "$out/usr/lib/"
done
# With the runtime of its own compiler, the program takes nothing from the machine that links it.
for name in crtbeginT.o crtend.o libgcc.a libgcc_eh.a; do
    cp "$(gcc -print-file-name="$name")" "$out/kiss/"
done

# Alpine compiles some of these archives with the link-time code of GCC, which no other linker reads.
# GCC turns each into one ordinary object here.
for name in curl ssl crypto nghttp2 cares psl idn2 unistring brotlidec brotlicommon zstd z; do
    if gcc-nm "/usr/lib/lib$name.a" 2>/dev/null | grep -q . && ar p "/usr/lib/lib$name.a" | grep -q "\.gnu\.lto_"; then
        gcc -O2 -r -flinker-output=nolto-rel -nostdlib -Wl,--whole-archive "/usr/lib/lib$name.a" -Wl,--no-whole-archive -o "/tmp/$name.o"
        ar rcs "$out/kiss/lib$name.a" "/tmp/$name.o"
    else
        cp "/usr/lib/lib$name.a" "$out/kiss/"
    fi
done
apk info -v | grep -E '^(musl|curl|openssl|nghttp2|c-ares|libpsl|libidn2|libunistring|brotli|zstd|zlib)-(dev|static|libs-static)-[0-9]' | sort >"$out/versions.txt"
# A build outside of the container must be able to read and remove everything.
chmod -R a+rwX "$out"
du -sh "$out"
