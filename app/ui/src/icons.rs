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
