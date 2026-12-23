//! Reviewing on the board (child module of `app_board`): its Reviews view
//! (the workspace's open pull requests, what waits for you first), the
//! pull requests that its cards stand for, and the strip of them beside
//! the one being reviewed, so that nothing of it leaves the board.

use super::*;
use crate::github::open::{Item, Need};
use crate::github::pull::Place;

/// How wide the board must be for the strip to leave the changes room.
const STRIP_FROM: f32 = 1180.;

/// An open pull request that a card is, or that closes a card's issue.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct OnCard {
    pub place: Place,
    /// What it waits for you to do.
    pub need: Option<Need>,
}

/// The open pull requests by what cards they belong on ("owner/repo#12",
/// in lower case).
pub(super) type OnCards = Rc<HashMap<String, Vec<OnCard>>>;

fn key(repo: &str, number: u64) -> String {
    format!("{repo}#{number}").to_lowercase()
}

/// Where each pull request belongs: on its own card, and on those of the
/// issues it closes.
fn on_cards(pulls: &[Item], login: &str) -> HashMap<String, Vec<OnCard>> {
    let mut out: HashMap<String, Vec<OnCard>> = HashMap::new();
    for pull in pulls {
        let Some((owner, repo)) = pull.repo.split_once('/') else {
            continue;
        };
        let on = OnCard {
            place: Place {
                owner: owner.to_string(),
                repo: repo.to_string(),
                number: pull.number,
            },
            need: pull.need(login),
        };
        let cards = std::iter::once(key(&pull.repo, pull.number.into()))
            .chain(pull.closes.iter().map(|issue| issue.to_lowercase()));
        for card in cards {
            out.entry(card).or_default().push(on.clone());
        }
    }
    // (What waits for you is the one shown first.)
    for pulls in out.values_mut() {
        pulls.sort_by_key(|p| (p.need.is_none(), p.need));
    }
    out
}

/// A card's open pull requests.
pub(super) fn pulls_on<'a>(all: &'a OnCards, card: &Card) -> &'a [OnCard] {
    let of = card.number.and_then(|n| all.get(&key(&card.repo, n)));
    of.map_or(&[], Vec::as_slice)
}

/// Where a card stands by its pull requests, in the columns' order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    NeedsYou,
    Merge,
    Waiting,
    NoPull,
    Done,
}

impl Next {
    const ALL: [(Next, &str, u32); 5] = [
        (Next::NeedsYou, "Needs You", 0xd29922),
        (Next::Merge, "Ready to Merge", 0x2da44e),
        (Next::Waiting, "Nothing to Do Yet", 0x4493f8),
        (Next::NoPull, "No Pull Request Yet", 0x8e8e93),
        (Next::Done, "Done", 0x9b5de5),
    ];

    fn of(card: &Card, pulls: &[OnCard]) -> Next {
        // (What presses most is first.)
        let need = pulls.first().map(|p| p.need);
        match need {
            _ if !card.state.is_open() => Next::Done,
            Some(Some(Need::Merge)) => Next::Merge,
            Some(Some(_)) => Next::NeedsYou,
            Some(None) => Next::Waiting,
            None if card.kind == Kind::Pull => Next::Waiting,
            None => Next::NoPull,
        }
    }
}

/// The cards (`cards` are indexes) by what happens next with them. Until
/// the pull requests are read, the open ones aren't said to have none.
pub(super) fn next_groups(
    project: &Project,
    cards: &[usize],
    pulls: Option<&OnCards>,
    empty: bool,
) -> Vec<Group> {
    let Some(pulls) = pulls else {
        return vec![Group {
            name: "Pull requests not read yet".into(),
            color: None,
            cards: cards.to_vec(),
        }];
    };
    let mut out = Next::ALL.map(|(_, name, color)| Group {
        name: name.into(),
        color: Some(color),
        cards: Vec::new(),
    });
    for &ix in cards {
        let card = &project.cards[ix];
        let next = Next::of(card, pulls_on(pulls, card));
        if let Some(at) = Next::ALL.iter().position(|(n, _, _)| *n == next) {
            out[at].cards.push(ix);
        }
    }
    let mut out = Vec::from(out);
    out.retain(|g| empty || !g.cards.is_empty());
    out
}

/// A card's pull request as one click to review it: what it waits for you
/// to do, or, on an issue, that there is one.
pub(super) fn review_chip(
    all: &OnCards,
    card: &Card,
    id: ElementId,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> Option<AnyElement> {
    let t = cx.theme();
    let first = pulls_on(all, card).first()?.clone();
    if first.need.is_none() && card.kind == Kind::Pull {
        return None;
    }
    let (said, color) = match first.need {
        Some(need) => (need.action().to_string(), need_color(need, t)),
        None => (format!("PR #{}", first.place.number), t.muted_foreground),
    };
    let tip = SharedString::from(format!("Open {} here, on the board", first.place));
    let app = app.clone();
    Some(
        tag(said, color, t)
            .id(id)
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(move |d| d.bg(color.opacity(0.3)))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(move |_, window, cx| {
                // (Not the card's click, which opens its details.)
                cx.stop_propagation();
                let place = first.place.clone();
                app.update(cx, |this, cx| this.review_card(place, window, cx))
            })
            .into_any_element(),
    )
}

pub(in crate::app) fn need_color(need: Need, t: &gpui_kit::component::theme::Theme) -> Hsla {
    match need {
        Need::Review => t.primary,
        Need::Conflicts | Need::Failing => t.red,
        Need::Changes => t.warning,
        Need::Merge => t.green,
    }
}

impl ThumbiApp {
    /// Open the board at its pull requests.
    pub(in crate::app) fn open_reviews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.collection_ix().map(|ix| &self.workspaces[ix].id);
        if self.board.as_ref().map(|p| &p.workspace) != open {
            self.open_board(window, cx);
        }
        self.show_reviews(true, cx);
    }

    /// The board's pull requests, or its cards. (A review that is open
    /// closes: what was written in it stays, for when it is opened again.)
    pub(super) fn show_reviews(&mut self, on: bool, cx: &mut Context<Self>) {
        self.review = None;
        if let Some(page) = &mut self.board {
            page.reviews = on;
            if on {
                page.card = None;
            }
        }
        if on {
            self.list_shown(cx);
        }
        cx.notify();
    }

    /// The pull requests are of these cards' repositories too, linked here
    /// or not.
    pub(super) fn repos_of_cards(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.board else {
            return;
        };
        let Some(project) = &page.project else {
            return;
        };
        let mut repos: Vec<String> = Vec::new();
        for card in project.cards.iter().filter(|c| c.state.is_open()) {
            if card.repo.contains('/') && !repos.contains(&card.repo) {
                repos.push(card.repo.clone());
            }
        }
        // (A few searches' worth.)
        repos.truncate(20);
        let was = self
            .card_repos
            .insert(page.workspace.clone(), repos.clone());
        if was.unwrap_or_default() != repos {
            self.load_pulls(cx);
        }
    }

    /// Something was sent from a review: the list and the cards follow.
    pub(in crate::app) fn board_follows(&mut self, cx: &mut Context<Self>) {
        self.load_pulls(cx);
        self.reload_board(cx);
    }

    pub(super) fn on_cards(&self) -> OnCards {
        let (pulls, login) = self.open_pull_items();
        Rc::new(on_cards(pulls, login))
    }

    /// Table, Cards or Reviews.
    pub(in crate::app) fn board_views(&self, w: &Workspace, cx: &mut Context<Self>) -> Div {
        let reviews = self.board.as_ref().is_some_and(|p| p.reviews);
        let cards = w.board.as_ref().is_some_and(|b| b.cards);
        let (pulls, login) = self.open_pull_items();
        let waiting = pulls.iter().filter(|p| p.need(login).is_some()).count();
        let label = match waiting {
            0 => "Reviews".to_string(),
            n => format!("Reviews · {n}"),
        };
        let mut views = crate::ui::segmented(cx);
        for (id, label, table) in [
            ("board-view-table", "Table", true),
            ("board-view", "Cards", false),
        ] {
            let on = !reviews && cards != table;
            views = views.child(crate::ui::segment(id, label, on, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.show_reviews(false, cx);
                    this.set_board(|b| b.cards = !table, cx)
                },
            )));
        }
        let tip = match waiting {
            0 => "The open pull requests",
            1 => "The open pull requests: one waits for you",
            _ => "The open pull requests: these wait for you",
        };
        views.child(
            crate::ui::segment("board-view-reviews", label, reviews, cx)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.show_reviews(true, cx))),
        )
    }

    pub(in crate::app) fn reviews_shown(&self) -> bool {
        self.board.as_ref().is_some_and(|p| p.reviews)
    }

    /// The view a review goes back to.
    pub(in crate::app) fn board_view_name(&self) -> &'static str {
        let cards = self.board_workspace().and_then(|w| w.board.as_ref());
        match &self.board {
            Some(page) if page.reviews => "Reviews",
            _ if cards.is_some_and(|b| b.cards) => "Cards",
            _ => "Table",
        }
    }

    /// A review, as part of the board: the board's bar over it, and the
    /// other pull requests beside it where there is room.
    pub(in crate::app) fn on_board(
        &self,
        w: &Workspace,
        review: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(page) = &self.board else {
            return review;
        };
        let strip = (page.width.get() >= STRIP_FROM)
            .then(|| self.pulls_strip(cx))
            .flatten();
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .font_family(crate::settings::ui_font())
            .text_color(cx.theme().foreground)
            .child(super::super::review_view::measure(page.width.clone()))
            .child(self.board_bar(w, page, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .children(strip)
                    .child(review),
            )
            .into_any_element()
    }

    /// The buttons that review a card's pull requests, first among what is
    /// done with it.
    pub(super) fn card_reviews(&self, card: &Card, cx: &mut Context<Self>) -> Vec<Button> {
        if card.kind != Kind::Issue {
            return Vec::new();
        }
        let mut places: Vec<Place> = pulls_on(&self.on_cards(), card)
            .iter()
            .map(|p| p.place.clone())
            .collect();
        // (Its details know the ones of repositories not listed.)
        let details = self.board.as_ref().and_then(|p| p.details.as_ref());
        if let Some((_, Ok(details))) = details.filter(|(of, _)| *of == card.id) {
            for link in details.linked.iter().filter(|l| l.state.is_open()) {
                let place = link.url.as_deref().and_then(github::pull::place);
                places.extend(place.filter(|p| !places.contains(p)));
            }
        }
        places
            .into_iter()
            .take(3)
            .enumerate()
            .map(|(ix, place)| {
                Button::new(("card-review", ix))
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::GitPullRequest).size(px(13.)))
                    .label(format!("Review #{}", place.number))
                    .tooltip("Read its changes, discussion and checks here, on the board")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.review_card(place.clone(), window, cx)
                    }))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Next, OnCard, key, on_cards};
    use crate::github::open::{Item, Need};
    use crate::github::pull::place;
    use crate::github::{Card, Kind, State};

    #[test]
    fn a_card_stands_where_its_pull_requests_are() {
        let card = |kind, state| Card {
            kind,
            state,
            ..blank()
        };
        let on = |need| OnCard {
            place: place("acme/web#7").unwrap(),
            need,
        };
        let issue = card(Kind::Issue, State::Open);
        assert_eq!(Next::of(&issue, &[]), Next::NoPull);
        assert_eq!(Next::of(&issue, &[on(None)]), Next::Waiting);
        let review = [on(Some(Need::Review)), on(Some(Need::Merge))];
        assert_eq!(Next::of(&issue, &review), Next::NeedsYou);
        assert_eq!(Next::of(&issue, &review[1..]), Next::Merge);
        // Closed is done, whatever is still open on it.
        let closed = card(Kind::Issue, State::Closed);
        assert_eq!(Next::of(&closed, &review), Next::Done);
        // An open pull request not among those read isn't one without.
        let pull = card(Kind::Pull, State::Open);
        assert_eq!(Next::of(&pull, &[]), Next::Waiting);
    }

    fn blank() -> Card {
        Card {
            id: String::new(),
            content: String::new(),
            kind: Kind::Issue,
            state: State::Open,
            number: None,
            title: String::new(),
            body: String::new(),
            url: None,
            repo: String::new(),
            author: String::new(),
            created: String::new(),
            updated: String::new(),
            labels: Vec::new(),
            people: Vec::new(),
            milestone: None,
            comments: 0,
            values: Vec::new(),
            hay: String::new(),
        }
    }

    #[test]
    fn a_pull_request_shows_on_its_card_and_on_its_issues() {
        let pull = |number: u32, asked: &str, closes: &[&str]| Item {
            repo: "Acme/web".into(),
            number,
            title: "T".into(),
            url: None,
            draft: false,
            author: "ann".into(),
            updated: String::new(),
            branch: String::new(),
            review: None,
            checks: None,
            conflicts: false,
            comments: 0,
            labels: Vec::new(),
            people: Vec::new(),
            reviewers: vec![asked.into()],
            added: 0,
            removed: 0,
            created: String::new(),
            asked: Vec::new(),
            closes: closes.iter().map(|c| c.to_string()).collect(),
        };
        let all = on_cards(
            &[
                pull(7, "bob", &["Acme/web#1"]),
                pull(8, "me", &["Acme/web#1", "acme/api#1"]),
            ],
            "me",
        );
        let on = |repo: &str, n: u64| -> Vec<(u32, Option<Need>)> {
            let of = all.get(&key(repo, n)).into_iter().flatten();
            of.map(|p| (p.place.number, p.need)).collect()
        };
        assert_eq!(on("acme/web", 7), [(7, None)]);
        // The one that waits for you comes first.
        assert_eq!(on("acme/web", 1), [(8, Some(Need::Review)), (7, None)]);
        assert_eq!(on("acme/api", 1), [(8, Some(Need::Review))]);
        assert!(on("acme/web", 2).is_empty());
    }
}
