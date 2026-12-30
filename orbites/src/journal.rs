// SPDX-License-Identifier: Apache-2.0
//! Journal : changements d'état seulement. Jamais de position, de pays ni d'identifiant.

#[cfg(target_os = "android")]
pub fn noter(texte: &str) {
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(priorite: i32, etiquette: *const libc::c_char, texte: *const libc::c_char) -> i32;
    }
    let propre: Vec<u8> = texte.bytes().filter(|o| *o != 0).collect();
    if let Ok(c) = std::ffi::CString::new(propre) {
        // SAFETY: deux chaînes C valides le temps de l'appel ; 4 = INFO.
        unsafe { __android_log_write(4, c"ares_orbites".as_ptr(), c.as_ptr()) };
    }
}

#[cfg(not(target_os = "android"))]
pub fn noter(texte: &str) {
    eprintln!("ares_orbites: {texte}");
}

#[macro_export]
macro_rules! note { ($($a:tt)*) => { $crate::journal::noter(&format!($($a)*)) } }
