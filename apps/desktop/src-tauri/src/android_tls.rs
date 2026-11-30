//! rustls-platform-verifier verifies through Android's TrustManager over JNI and panics on the
//! first handshake unless it holds the JVM and application context. `NativeRuntimeInstaller`
//! calls this once right after loading libapp, before foreground or background Rust code runs.

use jni_0_22::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JObject},
};

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_flow_1like_app_NativeRuntimeInstaller_nativeInitTls<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
) {
    env.with_env(|env| rustls_platform_verifier::android::init_with_env(env, context))
        .resolve::<ThrowRuntimeExAndDefault>();
}
