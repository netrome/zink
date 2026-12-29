//! Android's notifications (`Notifications.kt`): posting one, and learning
//! which one was tapped.

use std::panic::catch_unwind;
use std::sync::Mutex;

use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use zink_app_commands::Notice;

/// Kotlin's `Notifications`, which posts.
struct Poster {
    vm: JavaVM,
    kotlin: GlobalRef,
}

static POSTER: Mutex<Option<Poster>> = Mutex::new(None);

/// Best-effort, like the port.
pub(crate) fn post(notice: &Notice) {
    let poster = POSTER.lock().expect("poster lock");
    let Some(poster) = &*poster else {
        tracing::warn!("no notification posted: Kotlin is not attached");
        return;
    };
    if let Err(error) = poster.post(notice) {
        tracing::warn!(%error, "no notification posted");
    }
}

impl Poster {
    fn post(&self, notice: &Notice) -> jni::errors::Result<()> {
        let mut env = self.vm.attach_current_thread()?;
        let title = env.new_string(&notice.title)?;
        let body = env.new_string(&notice.body)?;
        let conversation = env.new_string(&notice.conversation)?;
        let posted = env.call_method(
            &self.kotlin,
            "post",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(&title),
                JValue::Object(&body),
                JValue::Object(&conversation),
            ],
        );
        if posted.is_err() {
            // Left pending, it would fail this thread's next call.
            env.exception_clear()?;
        }
        posted.map(|_| ())
    }
}

/// `Notifications.attach()`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_se_blankfors_zink_Notifications_attach<'local>(
    env: JNIEnv<'local>,
    this: JObject<'local>,
) {
    if let (Ok(vm), Ok(kotlin)) = (env.get_java_vm(), env.new_global_ref(this)) {
        // A panic must not unwind into the JVM.
        let _ = catch_unwind(std::panic::AssertUnwindSafe(|| {
            *POSTER.lock().expect("poster lock") = Some(Poster { vm, kotlin });
        }));
    }
}

/// `Notifications.chatTapped(conversation: String)`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_se_blankfors_zink_Notifications_chatTapped<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    conversation: JString<'local>,
) {
    if let Ok(conversation) = env.get_string(&conversation).map(String::from) {
        let _ = catch_unwind(|| crate::chat_tapped(conversation));
    }
}
