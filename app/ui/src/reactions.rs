//! Reactions in the chat (project 17): the chips under a bubble, and the
//! sheet that says who reacted and takes a reaction of your own.

use leptos::prelude::*;
use zink_app_dto::Reaction;

use crate::chat::touch_device;

/// What the sheet offers without a keyboard.
const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

/// One emoji on a message: who reacted with it, and whether I did.
struct Chip {
    emoji: String,
    by: Vec<String>,
    mine: bool,
}

/// Reactions per emoji, in first-reacted order.
fn chips(reactions: &[Reaction]) -> Vec<Chip> {
    let mut chips: Vec<Chip> = Vec::new();
    for reaction in reactions {
        let at = chips
            .iter()
            .position(|chip| chip.emoji == reaction.emoji)
            .unwrap_or_else(|| {
                chips.push(Chip {
                    emoji: reaction.emoji.clone(),
                    by: Vec::new(),
                    mine: false,
                });
                chips.len() - 1
            });
        chips[at].by.push(reaction.by.clone());
        chips[at].mine |= reaction.mine;
    }
    chips
}

/// The chips under a bubble. A tap adds my reaction, or takes it back:
/// `toggle(emoji, remove)`.
#[component]
pub(crate) fn Chips(
    reactions: Vec<Reaction>,
    toggle: impl Fn(String, bool) + Clone + Send + 'static,
) -> impl IntoView {
    let chips = chips(&reactions);
    (!chips.is_empty()).then(|| {
        view! {
            <div class="reactions">
                {chips
                    .into_iter()
                    .map(|chip| {
                        let toggle = toggle.clone();
                        let (emoji, mine) = (chip.emoji.clone(), chip.mine);
                        view! {
                            <button
                                class=if mine { "reaction mine" } else { "reaction" }
                                title=chip.by.join(", ")
                                aria-pressed=mine.to_string()
                                on:click=move |_| toggle(emoji.clone(), mine)
                            >
                                {chip.emoji}
                                " "
                                {chip.by.len()}
                            </button>
                        }
                    })
                    .collect::<Vec<_>>()}
            </div>
        }
    })
}

/// One message's reactions, from the bottom of the screen: react, and see
/// who did.
#[component]
pub(crate) fn ReactionSheet(
    reactions: Vec<Reaction>,
    toggle: impl Fn(String, bool) + Clone + Send + 'static,
    close: impl Fn() + Copy + Send + 'static,
) -> impl IntoView {
    let chips = chips(&reactions);
    let quick = QUICK
        .into_iter()
        .map(|emoji| {
            let toggle = toggle.clone();
            let mine = chips.iter().any(|chip| chip.mine && chip.emoji == emoji);
            view! {
                <button
                    class=if mine { "secondary mine" } else { "secondary" }
                    aria-pressed=mine.to_string()
                    on:click=move |_| toggle(emoji.to_string(), mine)
                >
                    {emoji}
                </button>
            }
        })
        .collect::<Vec<_>>();
    let other = RwSignal::new(String::new());
    let add_other = move || {
        let emoji = other.get_untracked();
        if !emoji.trim().is_empty() {
            toggle(emoji, false);
        }
    };
    let (on_enter, on_button) = (add_other.clone(), add_other);
    // A phone's keyboard would cover the sheet it was opened from.
    let other_box = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if !touch_device()
            && let Some(other_box) = other_box.get()
        {
            let _ = other_box.focus();
        }
    });
    view! {
        <div class="sheet-back" on:click=move |_| close()>
            <div
                class="sheet"
                role="dialog"
                aria-label="reactions"
                on:click=|ev| ev.stop_propagation()
            >
                <div class="quick">{quick}</div>
                <div class="composer-row">
                    <input
                        placeholder="another emoji"
                        node_ref=other_box
                        prop:value=move || other.get()
                        on:input=move |ev| other.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" {
                                on_enter();
                            }
                        }
                    />
                    <button class="secondary" on:click=move |_| on_button()>
                        "react"
                    </button>
                </div>
                {chips
                    .into_iter()
                    .map(|chip| {
                        view! {
                            <div class="reacted">
                                <span class="reacted-emoji">{chip.emoji}</span>
                                <span>{chip.by.join(", ")}</span>
                            </div>
                        }
                    })
                    .collect::<Vec<_>>()}
            </div>
        </div>
    }
}
