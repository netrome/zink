//! The app's icons: a few strokes each, drawn inline in the text colour.
//! An icon says nothing to a screen reader, so a button that is only an
//! icon is an [`IconButton`], which has to be given a name.

use leptos::prelude::*;

/// An icon as the path it is stroked along, in a 24 × 24 box.
#[derive(Clone, Copy)]
pub(crate) struct Icon(&'static str);

pub(crate) const BACK: Icon = Icon("M15 5l-7 7 7 7");
pub(crate) const FORWARD: Icon = Icon("M9 5l7 7-7 7");
/// Two sliders, each with its knob.
pub(crate) const SETTINGS: Icon = Icon(
    "M4 8h8M18 8h2M12 8a3 3 0 1 0 6 0 3 3 0 1 0-6 0M4 16h2M12 16h8M6 16a3 3 0 1 0 6 0 3 3 0 1 0-6 0",
);
pub(crate) const CHAT: Icon = Icon("M4 5h16v11H11l-5 4v-4H4z");
pub(crate) const PEOPLE: Icon = Icon(
    "M5.5 7.5a3.5 3.5 0 1 0 7 0 3.5 3.5 0 1 0-7 0M2.5 20c0-3.5 3-6 6.5-6s6.5 2.5 6.5 6M16 4.2a3.5 3.5 0 0 1 0 6.6M18 14.6c2 .9 3.5 2.9 3.5 5.4",
);
pub(crate) const ME: Icon =
    Icon("M8 8a4 4 0 1 0 8 0 4 4 0 1 0-8 0M4.5 20.5c0-4 3.5-6.5 7.5-6.5s7.5 2.5 7.5 6.5");
/// The three corner squares of a QR code, and a bit of its pattern.
pub(crate) const CODE: Icon =
    Icon("M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h2.5v2.5M20 14v2M14 20h1M18.5 20H20");
pub(crate) const PHOTO: Icon = Icon("M4 5h16v14H4zM4 16l4.5-4.5 4 4 2.5-2.5 5 5M15.5 9h.01");
/// A paper plane.
pub(crate) const SEND: Icon = Icon("M20 4L3.5 10.5l7 3 3 7zM10.5 13.5L20 4");
/// A smiling face.
pub(crate) const REACT: Icon = Icon(
    "M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0M9 10h.01M15 10h.01M8.5 14.5c1 1.3 2.2 2 3.5 2s2.5-.7 3.5-2",
);
pub(crate) const EDIT: Icon = Icon("M4 20l1-4L16 5l3 3L8 19zM13.5 7.5l3 3");

/// The drawing itself, for beside a text that says what it means.
#[component]
pub(crate) fn Glyph(icon: Icon) -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d=icon.0 />
        </svg>
    }
}

#[component]
pub(crate) fn IconButton(
    icon: Icon,
    /// What the button does, for whoever cannot see the icon.
    name: &'static str,
    press: impl Fn() + Send + 'static,
) -> impl IntoView {
    view! {
        <button class="icon-button" title=name aria-label=name on:click=move |_| press()>
            <Glyph icon=icon />
        </button>
    }
}
