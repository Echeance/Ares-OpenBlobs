#!/bin/bash
# Construit ares_orbites sans soong, avec le rustc d'Android et les crates de l'arbre (lecture seule).
#   construire.sh hote|android|essais|clippy|asan
# Tout va dans sortie/ (voir SORTIE). Priorité basse, 4 fils au plus.
set -euo pipefail
S=${S:?chemin des sources Android}
ICI=$(cd "$(dirname "$0")" && pwd); W=$(dirname "$ICI")
# Dossier de travail (outils_pc/) ou arbre de la ROM (orbites/essais/) : là, la sortie va hors de l'arbre.
if [ -d "$W/orbites/src" ]; then P=$W/orbites; SORTIE=$W/sortie; else P=$W; SORTIE=${SORTIE:-${TMPDIR:-/tmp}/ares_orbites}; fi
C=$S/external/rust/android-crates-io/crates
R=$S/prebuilts/rust-toolchain/linux-x86/1.93.1/bin
CL=$S/prebuilts/clang/host/linux-x86/clang-r584948b
I=$S/out/soong/.intermediates
B=$S/external/boringssl
V=android_arm64_armv8-2a-dotprod
BUT=${1:?hote, android, essais, clippy ou asan}
renice -n 10 $$ >/dev/null
SAN=()
case $BUT in
    android) CIBLE=aarch64-linux-android; O=$SORTIE/android;;
    asan) CIBLE=x86_64-unknown-linux-gnu; O=$SORTIE/asan; export RUSTC_BOOTSTRAP=1; SAN=(-Zsanitizer=address -Zexternal-clangrt -C linker="$CL/bin/clang" -C link-arg=-fsanitize=address -C link-arg=-fuse-ld=lld);;
    *) CIBLE=x86_64-unknown-linux-gnu; O=$SORTIE/hote;;
esac
mkdir -p "$O"
OPT=(--target "$CIBLE" -C opt-level=2 -C codegen-units=4 -L "$O" "${SAN[@]}")
[ "$CIBLE" = aarch64-linux-android ] && OPT+=(-C panic=abort -C opt-level=s)

crate() { # nom racine édition [arguments]
    local nom=$1 racine=$2 ed=$3; shift 3
    [ "$O/lib$nom.rlib" -nt "$racine" ] && return 0
    echo "  $nom"
    CARGO_PKG_VERSION=0 CARGO_PKG_NAME=$nom CARGO_MANIFEST_DIR=$(dirname "$(dirname "$racine")") \
        "$R/rustc" --crate-name "$nom" --crate-type rlib --edition "$ed" --cap-lints allow "${OPT[@]}" \
        -o "$O/lib$nom.rlib" "$@" "$racine"
}
f() { for x in "$@"; do printf -- '--cfg\nfeature="%s"\n' "$x"; done; }
x() { for n in "$@"; do printf -- '--extern\n%s=%s\n' "$n" "$O/lib$n.rlib"; done; }

# Liaisons de BoringSSL : bindgen avec les options d'AOSP
mkdir -p "$O/bssl"
if [ ! -e "$O/bssl/bindgen.rs" ]; then
    if [ "$CIBLE" = aarch64-linux-android ]; then
        cp "$I/external/boringssl/libbssl_sys_raw/${V}_source/bindgen.rs" "$O/bssl/bindgen.rs"
        cp "$I/external/boringssl/libbssl_sys_raw_staticfns/${V}_static/libbssl_sys_raw_staticfns.a" "$O/bssl/libstaticfns.a"
        # comme dans la ROM : libcrypto.so de la partition vendor, liée dynamiquement
        cp "$I/external/boringssl/libcrypto/${V/android_/android_vendor_}_shared/libcrypto.so" "$O/bssl/libcrypto.so"
    else
        cp "$I/external/boringssl/libcrypto_static/linux_glibc_x86_64_static/libcrypto_static.a" "$O/bssl/libcrypto.a"
        (cd "$S" && LIBCLANG_PATH=$CL/lib prebuilts/clang-tools/linux-x86/bin/bindgen external/boringssl/src/rust/bssl-sys/wrapper.h \
            --no-derive-default --enable-function-attribute-detection --use-core --default-macro-constant-type=signed \
            --rustified-enum=point_conversion_form_t '--allowlist-file=.*[[:punct:]]include[[:punct:]]openssl[[:punct:]].*\.h' \
            '--allowlist-file=.*[[:punct:]]rust_wrapper\.h' --experimental --wrap-static-fns \
            --wrap-static-fns-path="$O/bssl/statiques.c" -o "$O/bssl/bindgen.rs" -- -Iexternal/boringssl/include)
        (cd "$S" && "$CL/bin/clang" -O2 -c -I. -Iexternal/boringssl/include "$O/bssl/statiques.c" -o "$O/bssl/statiques.o")
        "$CL/bin/llvm-ar" rcs "$O/bssl/libstaticfns.a" "$O/bssl/statiques.o"
    fi
fi
mapfile -t F < <(f alloc std i128 default)
crate zeroize $C/zeroize/src/lib.rs 2021 "${F[@]}"
crate subtle $C/subtle/src/lib.rs 2018 "${F[@]}"
crate untrusted $C/untrusted/src/lib.rs 2018
crate once_cell $C/once_cell/src/lib.rs 2021 "${F[@]}" --cfg 'feature="race"'
crate log $C/log/src/lib.rs 2021 --cfg 'feature="std"'
crate libc $C/libc/src/lib.rs 2021 --cfg 'feature="std"'
export OUT_DIR=$O/bssl
crate bssl_sys $B/src/rust/bssl-sys/src/lib.rs 2021 --cfg soong -L "$O/bssl" -l static=staticfns -l "$([ "$CIBLE" = aarch64-linux-android ] && echo dylib || echo static)=crypto"
mapfile -t F < <(f alloc std default); mapfile -t X < <(x zeroize)
crate rustls_pki_types $C/rustls-pki-types/src/lib.rs 2021 "${F[@]}" "${X[@]}"
mapfile -t F < <(f alloc aws-lc-sys default ring-io ring-sig-verify); mapfile -t X < <(x bssl_sys untrusted zeroize)
crate aws_lc_rs $C/aws-lc-rs/src/lib.rs 2021 "${F[@]}" "${X[@]}"
mapfile -t F < <(f alloc aws-lc-rs std); mapfile -t X < <(x aws_lc_rs untrusted)
crate webpki $C/rustls-webpki/src/lib.rs 2021 "${F[@]}" "${X[@]}" --extern pki_types=$O/librustls_pki_types.rlib
mapfile -t F < <(f aws-lc-rs aws_lc_rs log std); mapfile -t X < <(x aws_lc_rs log once_cell subtle webpki zeroize)
crate rustls $C/rustls/src/lib.rs 2021 "${F[@]}" "${X[@]}" --extern pki_types=$O/librustls_pki_types.rlib

# Le programme
mapfile -t X < <(x libc rustls aws_lc_rs)
AV=(-D warnings -W unsafe_op_in_unsafe_fn)
LIEN=()
if [ "$CIBLE" = aarch64-linux-android ]; then
    L=$O/lien; mkdir -p "$L"
    for l in libc libm libdl; do cp "$I/bionic/$l/$l/${V}_shared/$l.so" "$L/"; done
    cp "$I/system/logging/liblog/liblog/${V}_shared/liblog.so" "$L/"
    cp $I/bionic/libc/crtbegin_dynamic/$V/crtbegin_dynamic.o $I/bionic/libc/crtend_android/$V/crtend_android.o "$L/"
    cp $CL/lib/clang/*/lib/linux/libclang_rt.builtins-aarch64-android.a "$L/libgcc_eh.a"
    cp $CL/lib/clang/*/lib/linux/aarch64/libunwind.a "$L/libunwind.a" 2>/dev/null || cp $CL/lib/clang/*/lib/linux/aarch64/libunwind.a "$L/"
    LIEN=(-C linker="$CL/bin/clang" -C link-arg=--target=aarch64-linux-android10000 -C link-arg=-fuse-ld=lld -C link-arg=-nostdlib
          -C link-arg=-L"$L" -C link-arg=-L"$O/bssl" -C link-arg="$L/crtbegin_dynamic.o" -C link-arg="$L/crtend_android.o" -C link-arg="$L/libgcc_eh.a" -C link-arg=-Wl,-dynamic-linker,/system/bin/linker64
          -C link-arg=-Wl,--gc-sections -C link-arg=-Wl,-z,max-page-size=16384 -C strip=symbols -C lto=no)
fi
LIB=("$R/rustc" --crate-name ares_orbites_lib --edition 2021 "${OPT[@]}" "${AV[@]}" "${X[@]}" "$P/src/lib.rs")
echo "  ares_orbites"
case $BUT in
    clippy)
        "$R/clippy-driver" --crate-name ares_orbites_lib --crate-type rlib --edition 2021 "${OPT[@]}" "${AV[@]}" "${X[@]}" \
            --emit=metadata -o "$O/clippy.rmeta" "$P/src/lib.rs"; exit;;
esac
"${LIB[@]}" --crate-type rlib -o "$O/libares_orbites_lib.rlib"
XP=(--extern ares_orbites_lib="$O/libares_orbites_lib.rlib" "${X[@]}")
"$R/rustc" --crate-name ares_orbites --edition 2021 "${OPT[@]}" "${AV[@]}" "${LIEN[@]}" "${XP[@]}" -o "$O/ares_orbites" "$P/src/main.rs"
case $BUT in essais|asan)
    "${LIB[@]}" --test -o "$O/essais_unites"
    "$R/rustc" --test --crate-name essais --edition 2021 "${OPT[@]}" "${AV[@]}" "${XP[@]}" -o "$O/essais_ensemble" "$P/essais/ensemble.rs"
    export ORBITES_CERTS=$O/certificats
    "$ICI/certificats.sh" "$ORBITES_CERTS"
    "$O/essais_unites" --test-threads=4
    "$O/essais_ensemble" --test-threads=4;;
esac
ls -l "$O/ares_orbites"
