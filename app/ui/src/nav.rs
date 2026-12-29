//! Which screen is showing, and the way back from it. Every screen opened
//! gets an entry in the browser's session history, which is what a back
//! button follows: the browser's own, and Android's, which the Tauri shell
//! hands to the webview's history.
//!
//! The screens themselves are kept here ([`Trail`]). A history entry
//! carries only its position in the trail.

use leptos::prelude::*;
use wasm_bindgen::JsValue;
use zink_app_dto::{Key, PersonRef};

use crate::me::MeSection;
use crate::person::{PageTarget, Section};

/// Which screen is showing. `Chat` carries its label so the header doesn't
/// need a lookup; `Draft` is a chat with no genesis yet (project 6 S1) —
/// the picked people, nothing stored.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum View {
    Chats,
    Chat {
        id: String,
        label: String,
    },
    Draft {
        to: Vec<PersonRef>,
    },
    People,
    /// The person page for a contact person, by opaque person id (project
    /// 7 S3) — ids identify, labels display, so a rename never invalidates
    /// the view.
    Person {
        id: String,
    },
    /// The same page for a bare key — the stranger variant (S3): message
    /// requests preview here without opening the chat.
    Key {
        key: Key,
    },
    /// A page under a person's page.
    Section {
        of: PageTarget,
        section: Section,
    },
    Me,
    /// A page under Me.
    Mine {
        section: MeSection,
    },
    /// Changing a profile's name and photo.
    Edit {
        whom: Whom,
    },
}

/// Whose profile: mine, or a contact's by person id.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Whom {
    Me,
    Person(String),
}

/// Where back leads from a view.
enum Parent {
    /// Out of the app.
    Outside,
    Chats,
    /// Whichever screen it was opened from.
    Opener,
}

impl View {
    fn parent(&self) -> Parent {
        match self {
            View::Chats => Parent::Outside,
            View::Chat { .. } | View::Draft { .. } | View::People | View::Me => Parent::Chats,
            View::Person { .. }
            | View::Key { .. }
            | View::Section { .. }
            | View::Mine { .. }
            | View::Edit { .. } => Parent::Opener,
        }
    }
}

/// What the browser's history has to do to follow the trail.
#[derive(Debug, PartialEq)]
enum Follow {
    /// Nothing: the current entry's position is still right.
    Stay,
    /// Add an entry for this position.
    Push(usize),
    /// Go back this many entries.
    Back(usize),
}

/// What an entry the browser moved to means.
#[derive(Debug, PartialEq)]
enum Landing {
    /// Already showing.
    Here,
    Show(View),
    /// An entry the app did not make (a link opened in the running app
    /// adds one). It now stands for the current screen, at this position.
    Adopt(usize),
    /// Left from before a reload, with no screen behind it any more. Go
    /// back this many entries.
    Back(usize),
}

/// The screens behind the history entries, and which one is showing. The
/// first is always Chats. Those past `at` are what "forward" leads to.
#[derive(Debug)]
struct Trail {
    views: Vec<View>,
    at: usize,
}

impl Trail {
    fn new() -> Self {
        Self {
            views: vec![View::Chats],
            at: 0,
        }
    }

    fn open(&mut self, view: View) -> Follow {
        let position = match view.parent() {
            Parent::Outside => 0,
            Parent::Chats => 1,
            Parent::Opener => self.at + 1,
        };
        let from = std::mem::replace(&mut self.at, position);
        if position > from {
            // One step at most: every position is 0, 1 or `from + 1`.
            self.views.truncate(position);
            self.views.push(view);
            Follow::Push(position)
        } else {
            self.views[position] = view;
            match from - position {
                0 => Follow::Stay,
                steps => Follow::Back(steps),
            }
        }
    }

    /// The screen one step back; `None` on the first.
    fn back(&mut self) -> Option<View> {
        self.at = self.at.checked_sub(1)?;
        Some(self.views[self.at].clone())
    }

    /// The browser moved to an entry marked `position`; `None` for one
    /// without a mark.
    fn landed(&mut self, position: Option<usize>) -> Landing {
        match position {
            Some(position) if position == self.at => Landing::Here,
            Some(position) => match self.views.get(position) {
                Some(view) => {
                    self.at = position;
                    Landing::Show(view.clone())
                }
                None => Landing::Back(position - self.at),
            },
            None => Landing::Adopt(self.adopt()),
        }
    }

    /// Take in an entry the app did not make, one past the current one, as
    /// another of the current screen. Returns its position.
    fn adopt(&mut self) -> usize {
        let current = self.views[self.at].clone();
        self.at += 1;
        self.views.truncate(self.at);
        self.views.push(current);
        self.at
    }
}

/// Moves between screens, keeping the trail and the browser's history in
/// step. The trail moves at once and history follows: going back is
/// asynchronous, and a second tap must not count from the old position.
#[derive(Clone, Copy)]
pub(crate) struct Nav {
    trail: StoredValue<Trail>,
    show: Callback<(View,)>,
}

impl Nav {
    /// Start on Chats. `show` puts a view on screen, whether the app opened
    /// it or the browser went back to it.
    pub fn start(show: Callback<(View,)>) -> Self {
        let nav = Self {
            trail: StoredValue::new(Trail::new()),
            show,
        };
        match marked_position() {
            // Reloaded further in: the screens are gone, their entries
            // are not. Return to the first.
            Some(position) => go_back(position),
            None => mark_entry(0),
        }
        window_event_listener(leptos::ev::popstate, move |_| nav.landed());
        // Opening a link in the running app is a hash change; a browser may
        // not report it as a popstate too. It only ever adopts: it arrives
        // late, when the app may have moved on with history yet to follow,
        // and the entry's mark is then not where the app is.
        window_event_listener(leptos::ev::hashchange, move |_| {
            if marked_position().is_none() {
                nav.landed();
            }
        });
        nav
    }

    pub fn open(&self, view: View) {
        let follow = self
            .trail
            .try_update_value(|trail| trail.open(view.clone()))
            .expect("the trail lives as long as the app");
        match follow {
            Follow::Stay => {}
            Follow::Push(position) => push_entry(position),
            Follow::Back(steps) => go_back(steps),
        }
        self.show.run((view,));
    }

    /// The on-screen back buttons: the same step the system's takes.
    pub fn back(&self) {
        let previous = self
            .trail
            .try_update_value(Trail::back)
            .expect("the trail lives as long as the app");
        if let Some(view) = previous {
            go_back(1);
            self.show.run((view,));
        }
    }

    fn landed(&self) {
        let landing = self
            .trail
            .try_update_value(|trail| trail.landed(marked_position()))
            .expect("the trail lives as long as the app");
        match landing {
            Landing::Here => {}
            Landing::Show(view) => self.show.run((view,)),
            Landing::Adopt(position) => mark_entry(position),
            Landing::Back(steps) => go_back(steps),
        }
    }
}

// The browser's side. All of it is best-effort: without a history the app
// still works, and only the system's back button does not.

fn history() -> Option<web_sys::History> {
    web_sys::window()?.history().ok()
}

fn marked_position() -> Option<usize> {
    let mark = history()?.state().ok()?.as_string()?;
    mark.parse().ok()
}

fn mark(position: usize) -> JsValue {
    JsValue::from_str(&position.to_string())
}

fn mark_entry(position: usize) {
    if let Some(history) = history() {
        let _ = history.replace_state(&mark(position), "");
    }
}

fn push_entry(position: usize) {
    if let Some(history) = history() {
        let _ = history.push_state(&mark(position), "");
    }
}

fn go_back(steps: usize) {
    // `go(0)` is a reload.
    if steps == 0 {
        return;
    }
    if let (Some(history), Ok(steps)) = (history(), i32::try_from(steps)) {
        let _ = history.go_with_delta(-steps);
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::{Follow, Landing, Trail, View};

    wasm_bindgen_test_configure!(run_in_browser);

    fn chat(id: &str) -> View {
        View::Chat {
            id: id.to_string(),
            label: id.to_string(),
        }
    }

    fn person(id: &str) -> View {
        View::Person { id: id.to_string() }
    }

    fn trail_through(views: &[View]) -> Trail {
        let mut trail = Trail::new();
        for view in views {
            trail.open(view.clone());
        }
        trail
    }

    #[wasm_bindgen_test]
    fn back__should_retrace_to_chats_and_stop_there() {
        // Given
        let mut trail = trail_through(&[View::People, person("bob")]);

        // When
        let steps = [trail.back(), trail.back(), trail.back()];

        // Then
        assert_eq!(steps, [Some(View::People), Some(View::Chats), None]);
    }

    #[wasm_bindgen_test]
    fn back__should_lead_from_a_chat_to_chats_wherever_it_was_opened() {
        // Given
        let mut trail = trail_through(&[View::People, person("bob")]);

        // When
        let follow = trail.open(chat("bob"));

        // Then
        assert_eq!(follow, Follow::Back(1));
        assert_eq!(trail.back(), Some(View::Chats));
    }

    #[wasm_bindgen_test]
    fn open__should_replace_a_draft_with_the_chat_it_became() {
        // Given
        let mut trail = trail_through(&[View::Draft { to: Vec::new() }]);

        // When
        let follow = trail.open(chat("bob"));

        // Then
        assert_eq!(follow, Follow::Stay);
        assert_eq!(trail.back(), Some(View::Chats));
    }

    #[wasm_bindgen_test]
    fn landed__should_ignore_the_arrival_of_a_step_already_taken() {
        // Given
        let mut trail = trail_through(&[View::People, person("bob")]);
        trail.back();

        // When
        let landing = trail.landed(Some(1));

        // Then
        assert_eq!(landing, Landing::Here);
    }

    #[wasm_bindgen_test]
    fn landed__should_show_the_screen_behind_the_entry_back_and_forward() {
        // Given
        let mut trail = trail_through(&[View::People, person("bob")]);

        // When
        let landings = [trail.landed(Some(1)), trail.landed(Some(2))];

        // Then
        assert_eq!(
            landings,
            [Landing::Show(View::People), Landing::Show(person("bob"))]
        );
    }

    #[wasm_bindgen_test]
    fn landed__should_give_a_foreign_entry_the_current_screen() {
        // Given
        let mut trail = trail_through(&[chat("bob")]);

        // When
        let landing = trail.landed(None);

        // Then
        assert_eq!(landing, Landing::Adopt(2));
        assert_eq!(trail.open(View::People), Follow::Back(1));
        assert_eq!(trail.back(), Some(View::Chats));
    }

    #[wasm_bindgen_test]
    fn landed__should_turn_back_from_an_entry_older_than_the_trail() {
        // Given
        let mut trail = Trail::new();

        // When
        let landing = trail.landed(Some(2));

        // Then
        assert_eq!(landing, Landing::Back(2));
        assert_eq!(trail.back(), None);
    }
}
