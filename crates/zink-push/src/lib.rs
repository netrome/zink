//! zink-push: the push gateway (project 12).
//!
//! A relay that holds a device's wake URL sends it one empty POST when the
//! device's mail sits undrained. For a device woken through Google's FCM,
//! that URL points here: `POST /fcm/<token>`. The gateway holds the one
//! thing a relay must not, the Firebase service-account key, and forwards
//! the wake to FCM as a content-free data message.
//!
//! **Stateless.** The push token rides in the URL; there are no accounts,
//! no key ↔ token table, and nothing a user depends on. **Content-free.**
//! A request with a body is refused, so nothing a relay holds can transit.
//!
//! Domain in `gateway`, the FCM adapter in `fcm`, the hyper edge in `http`.

pub mod clock;
pub mod fcm;
pub mod gateway;
pub mod http;
