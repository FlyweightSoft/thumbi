//! A list to find something in by typing: the command palette, and the
//! lists of tables, databases and connections that open like it.
//!
//! The arrows move through it, Return picks, Escape closes it.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Action, AnyElement, App, Context, Entity, FocusHandle, KeyBinding, Role, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};

use super::icon::{Icon, IconName};
use super::input::{Input, InputEvent, InputState};
use super::keycap::KeyCap;
use super::look::look;

actions!(
    thumbi_command,
    [CommandUp, CommandDown, CommandPick, CommandClose]
);

const CONTEXT: &str = "ThumbiCommand";
const ROW: f32 = 30.;
/// Rows shown before it scrolls. The half one tells that there are more.
const SHOWN: f32 = 8.5;

pub fn bind_keys(cx: &mut App) {
    let on = Some("ThumbiCommand > Input");
    cx.bind_keys([
        KeyBinding::new("up", CommandUp, on),
        KeyBinding::new("down", CommandDown, on),
        KeyBinding::new("enter", CommandPick, on),
        KeyBinding::new("escape", CommandClose, on),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("ctrl-p", CommandUp, on),
            KeyBinding::new("ctrl-n", CommandDown, on),
        ]);
    }
}

pub struct CommandItem {
    label: SharedString,
    icon: IconName,
    /// Also found by these.
    keywords: Vec<String>,
    /// What it does, for its shortcut.
    action: Option<Box<dyn Action>>,
}

impl CommandItem {
    pub fn new(label: impl Into<SharedString>, icon: IconName) -> Self {
        Self {
            label: label.into(),
            icon,
            keywords: Vec::new(),
            action: None,
        }
    }

    pub fn keywords(mut self, words: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.keywords = words.into_iter().map(Into::into).collect();
        self
    }

    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        self.action = Some(action);
        self
    }
}

/// The items that fit what was typed, the best first and otherwise in their
/// own order.
fn matches(items: &[CommandItem], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let all = |text: &str| words.iter().all(|w| text.contains(w));
    // By how: its start (or that of what follows "theme: "), its name, its
    // other words.
    let mut found: [Vec<usize>; 3] = Default::default();
    for (ix, item) in items.iter().enumerate() {
        let label = item.label.to_lowercase();
        let starts = |text: &str| text.starts_with(&query);
        let how = if starts(&label) || label.split_once(": ").is_some_and(|(_, l)| starts(l)) {
            0
        } else if all(&label) {
            1
        } else if all(&format!(
            "{label} {}",
            item.keywords.join(" ").to_lowercase()
        )) {
            2
        } else {
            continue;
        };
        found[how].push(ix);
    }
    let found = found.concat();
    if !found.is_empty() {
        return found;
    }
    // Nothing: the letters in that order, then ("nwcon" for new connection).
    let in_order = |label: &str| {
        let mut left = label.chars();
        (query.chars().filter(|c| !c.is_whitespace())).all(|q| left.any(|c| c == q))
    };
    (0..items.len())
        .filter(|&ix| in_order(&items[ix].label.to_lowercase()))
        .collect()
}

type OnPick = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnClose = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct CommandList {
    items: Vec<CommandItem>,
    /// Those that fit what was typed.
    matches: Vec<usize>,
    /// The highlighted one of `matches`.
    at: usize,
    query: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// Where the focus was: a shortcut is the one that works there.
    asked_from: Option<FocusHandle>,
    on_pick: OnPick,
    on_close: OnClose,
    _typed: Subscription,
}

impl CommandList {
    /// Ready to type in. `on_pick` is told which of `items`.
    pub fn new(
        hint: &'static str,
        items: Vec<CommandItem>,
        on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let asked_from = window.focused(cx);
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        query.update(cx, |q, cx| q.focus(window, cx));
        let _typed = cx.subscribe(&query, |this, query, ev, cx| {
            if let InputEvent::Change = ev {
                this.matches = matches(&this.items, &query.read(cx).value());
                this.at = 0;
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });
        Self {
            matches: (0..items.len()).collect(),
            items,
            at: 0,
            query,
            scroll: UniformListScrollHandle::new(),
            asked_from,
            on_pick: Rc::new(on_pick),
            on_close: Rc::new(on_close),
            _typed,
        }
    }

    /// Past the last one is the first.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.matches.len() as isize;
        if count > 0 {
            self.at = (self.at as isize + by).rem_euclid(count) as usize;
            self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn pick(&self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&item) = self.matches.get(at) {
            // (Later: it may close this list.)
            let on_pick = self.on_pick.clone();
            window.defer(cx, move |window, cx| on_pick(item, window, cx));
        }
    }

    fn rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let c = look(cx);
        range
            .map(|at| {
                let item = &self.items[self.matches[at]];
                let on = at == self.at;
                let keys = item.action.as_deref().and_then(|action| {
                    (self.asked_from.as_ref())
                        .and_then(|f| window.highest_precedence_binding_for_action_in(action, f))
                        .or_else(|| window.highest_precedence_binding_for_action(action))
                });
                let caps = keys.iter().flat_map(|k| k.keystrokes());
                let caps = caps.map(|k| KeyCap::new(k.inner().clone()));
                div()
                    .id(at)
                    .role(Role::ListBoxOption)
                    .aria_label(item.label.clone())
                    .aria_selected(on)
                    .w_full()
                    .h(px(ROW))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(c.radius)
                    .when(on, |d| d.bg(c.accent).text_color(c.on_accent))
                    .when(!on, |d| d.hover(|d| d.bg(c.button_hover)))
                    .child(Icon::new(item.icon).size(px(14.)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(item.label.clone()),
                    )
                    .children(caps)
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(at, window, cx)))
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for CommandList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = look(cx);
        let count = self.matches.len();
        div()
            .id("command-list")
            .role(Role::ListBox)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &CommandUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &CommandDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &CommandPick, window, cx| {
                this.pick(this.at, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CommandClose, window, cx| {
                let on_close = this.on_close.clone();
                window.defer(cx, move |window, cx| on_close(window, cx));
            }))
            .w_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(c.raised_text)
            .child(
                div().px(px(11.)).border_b_1().border_color(c.border).child(
                    Input::new(&self.query).bare().prefix(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(c.muted),
                    ),
                ),
            )
            .child(div().p(px(4.)).map(|d| {
                match count {
                    0 => d.child(div().p(px(8.)).text_color(c.muted).child("No match")),
                    _ => d.child(
                        uniform_list("commands", count, cx.processor(Self::rows))
                            .track_scroll(&self.scroll)
                            .w_full()
                            .h(px(ROW * (count as f32).min(SHOWN))),
                    ),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandItem, CommandList, bind_keys, matches};
    use crate::ui::icon::IconName;
    use crate::ui::testing::press;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn items() -> Vec<CommandItem> {
        vec![
            CommandItem::new("connection: new…", IconName::Plus).keywords(["add", "create"]),
            CommandItem::new("window: new window", IconName::Plus),
            CommandItem::new("theme: thumbi dark", IconName::Plus),
            CommandItem::new("tools: connections by window", IconName::Plus),
        ]
    }

    #[test]
    fn the_best_match_comes_first() {
        let find = |query| matches(&items(), query);
        assert_eq!(find(" "), [0, 1, 2, 3]);
        assert_eq!(find("con"), [0, 3]);
        assert_eq!(find("window"), [1, 3]);
        assert_eq!(find("New"), [0, 1]);
        assert_eq!(find("dark theme"), [2], "in any order");
        assert_eq!(find("create"), [0], "by another word");
        assert_eq!(find("thmdk"), [2], "by its letters");
        assert!(find("xyz").is_empty());
    }

    #[gpui::test]
    fn it_is_used_by_the_keyboard(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::ui::input::bind_keys(cx);
            bind_keys(cx);
        });
        let heard: Rc<RefCell<Vec<Option<usize>>>> = Rc::default();
        let (pick, close) = (heard.clone(), heard.clone());
        let (_, cx) = cx.add_window_view(|window, cx| {
            CommandList::new(
                "Type…",
                items(),
                move |ix, _, _| pick.borrow_mut().push(Some(ix)),
                move |_, _| close.borrow_mut().push(None),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        // Round the end and back.
        for key in ["up", "enter", "down", "down", "enter"] {
            press(key, cx);
            cx.run_until_parked();
        }
        assert_eq!(heard.take(), [Some(3), Some(1)]);
        cx.simulate_input("dark");
        cx.run_until_parked();
        press("enter", cx);
        press("escape", cx);
        cx.run_until_parked();
        assert_eq!(heard.take(), [Some(2), None]);
        cx.simulate_input("zzz");
        cx.run_until_parked();
        press("down", cx);
        press("enter", cx);
        cx.run_until_parked();
        assert!(heard.take().is_empty());
    }
}
