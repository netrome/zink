//! Reactions in the chat (project 17): the chips under a bubble, and the
//! sheet that says who reacted and takes a reaction of your own.

use leptos::prelude::*;
use zink_app_dto::Reaction;

use crate::chat::touch_device;
use crate::icons::{self, Glyph, IconButton};
use crate::person::Shell;
use crate::widgets::Tick;

/// An advanced switch of this install's UI, off until turned on. Kept in
/// `localStorage`: it decides what is drawn, nothing else.
#[derive(Clone, Copy)]
pub(crate) enum Switch {
    /// A reaction whose target is not held shows as a line of text.
    Unattached,
    /// The sheet reacts to reactions, and shows what stands on them.
    ReactToReactions,
}

impl Switch {
    fn key(self) -> &'static str {
        match self {
            Switch::Unattached => "zink.unattached-reactions",
            Switch::ReactToReactions => "zink.react-to-reactions",
        }
    }

    pub(crate) fn on(self) -> bool {
        let storage = window().local_storage().ok().flatten();
        storage.is_some_and(|storage| storage.get_item(self.key()).ok().flatten().is_some())
    }

    fn set(self, on: bool) -> Result<(), String> {
        let storage = window().local_storage().ok().flatten();
        let storage = storage.ok_or("this device cannot keep settings")?;
        if on {
            storage.set_item(self.key(), "on")
        } else {
            storage.remove_item(self.key())
        }
        .map_err(|_| "could not save it".to_string())
    }
}

/// The two switches, as a part of the settings page.
pub(crate) fn settings(shell: Shell) -> impl IntoView {
    let tick = move |switch: Switch, label: &'static str| {
        let on = RwSignal::new(switch.on());
        let change = move |ticked: bool| match switch.set(ticked) {
            Ok(()) => {
                on.set(ticked);
                shell.ok.run(("saved".to_string(),));
            }
            Err(e) => {
                // The checkbox has already moved: draw it back.
                on.set(switch.on());
                shell.err.run((e,));
            }
        };
        move || view! { <Tick label=label.to_string() ticked=on.get() change=change /> }
    };
    view! {
        <h3>"reactions"</h3>
        {tick(Switch::ReactToReactions, "react to reactions")}
        <div class="dim">
            "in a message's reactions, tap one to react to it. others see that only with this on too"
        </div>
        {tick(Switch::Unattached, "show unattached reactions")}
        <div class="dim">
            "a reaction to a message this device doesn't have shows as a line of text"
        </div>
    }
}

/// Where the sheet stands: the reactions reached from a message's by
/// following `path` (ids of reactions, each standing on the one before),
/// and those that stand on the last. A step that is gone, say a reaction
/// taken back, ends the walk where it is.
pub(crate) fn descend<'a>(
    mut reactions: &'a [Reaction],
    path: &[String],
) -> (Vec<&'a Reaction>, &'a [Reaction]) {
    let mut trail = Vec::new();
    for id in path {
        let Some(next) = reactions.iter().find(|reaction| reaction.id == *id) else {
            break;
        };
        trail.push(next);
        reactions = &next.reactions;
    }
    (trail, reactions)
}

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

/// The reactions on one message, or on one reaction (`on`: its emoji and
/// whose), from the bottom of the screen: react, and see who did. With
/// `open`, each reaction is an entry of its own that leads one level down.
#[component]
pub(crate) fn ReactionSheet(
    reactions: Vec<Reaction>,
    on: Option<(String, String)>,
    toggle: impl Fn(String, bool) + Clone + Send + 'static,
    open: Option<Callback<String>>,
    up: impl Fn() + Copy + Send + 'static,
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
    let who = match open {
        Some(open) => reactions
            .into_iter()
            .map(|reaction| {
                let id = reaction.id;
                let tiny = self::chips(&reaction.reactions)
                    .into_iter()
                    .map(|chip| {
                        view! {
                            <span class=if chip.mine { "tiny mine" } else { "tiny" }>
                                {chip.emoji}
                                " "
                                {chip.by.len()}
                            </span>
                        }
                    })
                    .collect::<Vec<_>>();
                view! {
                    <button class="reacted link-row" on:click=move |_| open.run(id.clone())>
                        <span>
                            <span class="reacted-emoji">{reaction.emoji}</span>
                            {reaction.by}
                            {tiny}
                        </span>
                        <Glyph icon=icons::FORWARD />
                    </button>
                }
                .into_any()
            })
            .collect::<Vec<_>>(),
        None => chips
            .into_iter()
            .map(|chip| {
                view! {
                    <div class="reacted">
                        <span class="reacted-emoji">{chip.emoji}</span>
                        <span>{chip.by.join(", ")}</span>
                    </div>
                }
                .into_any()
            })
            .collect::<Vec<_>>(),
    };
    view! {
        <div class="sheet-back" on:click=move |_| close()>
            <div
                class="sheet"
                role="dialog"
                aria-label="reactions"
                on:click=|ev| ev.stop_propagation()
            >
                {on
                    .map(|(emoji, by)| {
                        view! {
                            <div class="reacted">
                                <IconButton icon=icons::BACK name="back" press=up />
                                <span class="reacted-emoji">{emoji}</span>
                                <span>{by}</span>
                            </div>
                        }
                    })}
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
                {who}
            </div>
        </div>
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use zink_app_dto::Reaction;

    use super::descend;

    wasm_bindgen_test_configure!(run_in_browser);

    fn reaction(id: &str, reactions: Vec<Reaction>) -> Reaction {
        Reaction {
            emoji: "👍".to_string(),
            by: "Bob".to_string(),
            mine: false,
            id: id.to_string(),
            reactions,
        }
    }

    #[wasm_bindgen_test]
    fn descend__should_stop_at_a_reaction_that_is_gone() {
        // Given
        let reactions = [reaction(
            "a",
            vec![reaction("b", vec![reaction("c", vec![])])],
        )];
        let ids = |path: &[&str]| {
            let path: Vec<String> = path.iter().map(|id| id.to_string()).collect();
            let (trail, on_last) = descend(&reactions, &path);
            let trail: Vec<&str> = trail.iter().map(|at| at.id.as_str()).collect();
            let on_last: Vec<&str> = on_last.iter().map(|at| at.id.as_str()).collect();
            (trail, on_last)
        };

        // When
        let top = ids(&[]);
        let down = ids(&["a", "b"]);
        let gone = ids(&["a", "x", "c"]);

        // Then
        assert_eq!(top, (vec![], vec!["a"]));
        assert_eq!(down, (vec!["a", "b"], vec!["c"]));
        assert_eq!(gone, (vec!["a"], vec!["b"]));
    }
}
