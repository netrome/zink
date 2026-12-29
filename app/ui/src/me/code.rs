//! My code, for a friend to scan or be sent. Showing it changes nothing.

use leptos::prelude::*;

use super::{Me, MeSection, NoRelay};
use crate::invite;
use crate::widgets::{CopyButton, LinkRow};

#[component]
pub(super) fn Code(me: Me) -> impl IntoView {
    // Only what is shown here: a reload that changes nothing of it must
    // not redraw a page someone is scanning or copying from.
    let record = Memo::new(move |_| {
        me.state.with(|state| {
            let record = state.as_ref()?.record.as_ref()?;
            Some((record.svg.clone(), record.text.clone()))
        })
    });
    let loaded = Memo::new(move |_| me.state.with(Option::is_some));
    move || match record.get() {
        Some((svg, text)) => {
            let link = invite::web_app().and_then(|web_app| invite::link(&web_app, &text));
            view! {
                <div id="qr" inner_html=svg></div>
                <div class="dim">"let a friend scan this to add you, or send it to them"</div>
                {match link {
                    Some(link) => {
                        view! {
                            <CopyButton
                                label="copy invite link"
                                text=link
                                shell=me.shell
                            />
                        }
                            .into_any()
                    }
                    None => {
                        view! {
                            <LinkRow
                                name="set up invite links"
                                press=move || me.open(MeSection::Settings)
                            />
                        }
                            .into_any()
                    }
                }}
                <CopyButton label="copy code" text=text shell=me.shell />
            }
            .into_any()
        }
        // Without a relay there is no code: nobody could write to it.
        None if loaded.get() => view! { <NoRelay me=me /> }.into_any(),
        None => ().into_any(),
    }
}
