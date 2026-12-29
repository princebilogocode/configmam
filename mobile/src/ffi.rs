//! Les portes vers Kotlin et Swift.

use std::ffi::{CStr, CString, c_char};

fn safe(ask: &str) -> String {
    // Une panique ne doit pas traverser la frontière : l'application se fermerait sans rien dire.
    std::panic::catch_unwind(|| crate::call(ask)).unwrap_or_else(|_| r#"{"erreur":"Le cœur a rencontré une erreur."}"#.into())
}

/// Pour Swift. Le texte rendu appartient à l'appelant, qui le rend avec [`configmam_rendre`].
/// # Safety
/// `ask` : un texte UTF-8 terminé par zéro.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn configmam_appel(ask: *const c_char) -> *mut c_char {
    let ask = if ask.is_null() { "".into() } else { unsafe { CStr::from_ptr(ask) }.to_string_lossy() };
    CString::new(safe(&ask)).unwrap_or_default().into_raw()
}

/// # Safety
/// `p` vient de [`configmam_appel`] et n'a pas déjà été rendu.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn configmam_rendre(p: *mut c_char) {
    if !p.is_null() {
        drop(unsafe { CString::from_raw(p) });
    }
}

/// Pour Kotlin : `Coeur.appel(String): String`. Les textes passent en octets UTF-8, sans la variante propre à Java.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_princebilogocode_configmam_Coeur_appel<'a>(env: jni::JNIEnv<'a>, _: jni::objects::JClass<'a>, ask: jni::objects::JByteArray<'a>) -> jni::sys::jbyteArray {
    let ask = env.convert_byte_array(&ask).unwrap_or_default();
    let r = safe(&String::from_utf8_lossy(&ask));
    env.byte_array_from_slice(r.as_bytes()).map_or(std::ptr::null_mut(), |a| a.into_raw())
}
