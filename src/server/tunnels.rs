//! A server's tunnels: ports on this machine that lead, through the SSH
//! session, to addresses the server can reach. The rules are kept with the
//! server's profile; a tunnel runs until it is stopped or the server is
//! disconnected.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::db::Forward;
use crate::ssh::{Session, Tunnel};
use crate::theme::TextCaption as _;

enum State {
    Stopped,
    Starting,
    Running(Tunnel),
    Failed(String),
}

struct Rule {
    /// Stays the same while rules are added and removed around it.
    id: usize,
    forward: Forward,
    state: State,
}

pub struct TunnelsView {
    /// The server's saved connection (its id).
    conn_id: String,
    session: Arc<Session>,
    rules: Vec<Rule>,
    next_id: usize,
    local: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    /// What is wrong with the rule being added.
    problem: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for TunnelsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.local.read(cx).focus_handle(cx)
    }
}

/// The rule the three fields describe, or what is wrong with them.
fn read_rule(local: &str, host: &str, port: &str) -> Result<Forward, String> {
    let local_port = match local.trim() {
        "" => 0,
        text => text
            .parse::<u16>()
            .map_err(|_| "The local port is a number up to 65535.".to_string())?,
    };
    if (1..1024).contains(&local_port) {
        return Err("Local ports below 1024 need administrator rights.".to_string());
    }
    let host = host.trim();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("Enter the host the server should reach.".to_string());
    }
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or("Enter the port on that host.")?;
    Ok(Forward {
        local_port,
        host: host.to_string(),
        port,
    })
}

impl TunnelsView {
    pub fn new(
        conn: &crate::db::SavedConnection,
        session: Arc<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let (local, host, port) = (
            field("any free port", window, cx),
            field("127.0.0.1", window, cx),
            field("5432", window, cx),
        );
        let subscriptions = [&local, &host, &port]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        this.add(window, cx);
                    }
                })
            })
            .collect();
        let rules: Vec<Rule> = conn
            .forwards
            .iter()
            .cloned()
            .enumerate()
            .map(|(id, forward)| Rule {
                id,
                forward,
                state: State::Stopped,
            })
            .collect();
        Self {
            conn_id: conn.id.clone(),
            session,
            next_id: rules.len(),
            rules,
            local,
            host,
            port,
            problem: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// How many tunnels are open (shown on the tab).
    pub fn running(&self) -> usize {
        self.rules
            .iter()
            .filter(|r| matches!(r.state, State::Running(_)))
            .count()
    }

    /// Change the rules in the server's profile.
    fn save(
        &self,
        change: impl FnOnce(&mut Vec<Forward>) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let id = self.conn_id.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let saved = cx
                .background_executor()
                .spawn(async move { crate::db::change_forwards(&id, change) })
                .await;
            cx.update(|cx| {
                match saved {
                    // The connection list holds the profile too.
                    Ok(()) => crate::windows::reload_connections(cx),
                    Err(e) => {
                        let _ = weak.update(cx, |this, cx| {
                            this.problem = Some(format!("Could not save the tunnels: {e:#}"));
                            cx.notify();
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let host = text(&self.host);
        let forward = match read_rule(
            &text(&self.local),
            if host.trim().is_empty() {
                "127.0.0.1"
            } else {
                &host
            },
            &text(&self.port),
        ) {
            Ok(forward) => forward,
            Err(problem) => {
                self.problem = Some(problem);
                cx.notify();
                return;
            }
        };
        if forward.local_port != 0
            && self
                .rules
                .iter()
                .any(|r| r.forward.local_port == forward.local_port)
        {
            self.problem = Some(format!(
                "Local port {} already has a tunnel.",
                forward.local_port
            ));
            cx.notify();
            return;
        }
        self.problem = None;
        let id = self.next_id;
        self.next_id += 1;
        let added = forward.clone();
        self.rules.push(Rule {
            id,
            forward,
            state: State::Stopped,
        });
        for input in [&self.local, &self.host, &self.port] {
            input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.save(move |all| all.push(added), cx);
        self.start(id, cx);
    }

    fn start(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(rule) = self.rules.iter_mut().find(|r| r.id == id) else {
            return;
        };
        if matches!(rule.state, State::Starting | State::Running(_)) {
            return;
        }
        rule.state = State::Starting;
        let forward = rule.forward.clone();
        let session = self.session.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let opened = crate::db::run_db(async move {
                crate::ssh::forward(session, forward.local_port, forward.host, forward.port).await
            })
            .await;
            let _ = weak.update(cx, |this: &mut TunnelsView, cx| {
                // (Removed meanwhile: the tunnel is dropped, and so closed.)
                if let Some(rule) = this.rules.iter_mut().find(|r| r.id == id) {
                    rule.state = match opened {
                        Ok(tunnel) => State::Running(tunnel),
                        Err(e) => State::Failed(e),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(rule) = self.rules.iter_mut().find(|r| r.id == id) {
            // Dropping the tunnel closes its port.
            rule.state = State::Stopped;
            cx.notify();
        }
    }

    fn remove(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(at) = self.rules.iter().position(|r| r.id == id) else {
            return;
        };
        let gone = self.rules.remove(at).forward;
        // (One of them, when there are two alike.)
        self.save(
            move |all| {
                if let Some(at) = all.iter().position(|f| *f == gone) {
                    all.remove(at);
                }
            },
            cx,
        );
        cx.notify();
    }

    fn render_rule(&self, rule: &Rule, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, green) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.green);
        let id = rule.id;
        let (dot, status, local) = match &rule.state {
            State::Stopped => (muted.opacity(0.5), "Stopped".to_string(), None),
            State::Starting => (muted, "Starting…".to_string(), None),
            State::Running(tunnel) => (green, "Open".to_string(), Some(tunnel.local_port)),
            State::Failed(e) => (red, e.clone(), None),
        };
        let failed = matches!(rule.state, State::Failed(_));
        let running = local.is_some();
        // A rule for "any free port" shows the port it got while it is open.
        let from = match (local, rule.forward.local_port) {
            (Some(port), _) => format!("localhost:{port}"),
            (None, 0) => "localhost:(any)".to_string(),
            (None, port) => format!("localhost:{port}"),
        };
        div()
            .id(("tunnel", id))
            .h(px(34.))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .text_sm()
            .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
            .child(
                div()
                    .flex_none()
                    .w(px(170.))
                    .font_family(crate::settings::editor_font())
                    .text_color(fg)
                    .child(from.clone()),
            )
            .child(div().flex_none().text_color(muted).child("→"))
            .child(
                div()
                    .flex_none()
                    .w(px(240.))
                    .truncate()
                    .font_family(crate::settings::editor_font())
                    .text_color(fg)
                    .child(format!("{}:{}", rule.forward.host, rule.forward.port)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if failed { red } else { muted })
                    .child(status),
            )
            .when(running, |d| {
                d.child(
                    Button::new(("tunnel-copy", id))
                        .small()
                        .label("Copy Address")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(from.clone()));
                        }),
                )
            })
            .child(if running {
                Button::new(("tunnel-stop", id))
                    .small()
                    .label("Stop")
                    .on_click(cx.listener(move |this, _, _, cx| this.stop(id, cx)))
            } else {
                Button::new(("tunnel-start", id))
                    .small()
                    .label("Start")
                    .disabled(matches!(rule.state, State::Starting))
                    .on_click(cx.listener(move |this, _, _, cx| this.start(id, cx)))
            })
            .child(
                Button::new(("tunnel-remove", id))
                    .small()
                    .label("Remove")
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))),
            )
            .into_any_element()
    }
}

impl Render for TunnelsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, red, background) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            t.background,
        );
        let chrome = crate::theme::chrome(cx);
        let rows: Vec<AnyElement> = self
            .rules
            .iter()
            .map(|rule| self.render_rule(rule, cx))
            .collect();
        let empty = rows.is_empty();
        let label = |text: &'static str| div().flex_none().text_sm().text_color(fg).child(text);
        div()
            .id("tunnels-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(chrome)
                    .border_b_1()
                    .border_color(border)
                    .child(label("Local port"))
                    .child(
                        div()
                            .w(px(120.))
                            .flex_none()
                            .child(Input::new(&self.local).small()),
                    )
                    .child(label("→ Host"))
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .child(Input::new(&self.host).small()),
                    )
                    .child(label("Port"))
                    .child(
                        div()
                            .w(px(80.))
                            .flex_none()
                            .child(Input::new(&self.port).small()),
                    )
                    .child(
                        Button::new("tunnel-add")
                            .small()
                            .primary()
                            .label("Add Tunnel")
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(if self.problem.is_some() { red } else { muted })
                            .child(self.problem.clone().unwrap_or_else(|| {
                                "The host is as the server sees it.".to_string()
                            })),
                    ),
            )
            .child(
                div()
                    .id("tunnel-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(empty, |d| {
                        d.items_center()
                            .justify_center()
                            .text_sm()
                            .text_color(muted)
                            .child("No tunnels yet. Add one above: a port here that leads to a host and port the server can reach.")
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::read_rule;

    #[test]
    fn reads_a_rule_and_says_what_is_wrong() {
        let rule = read_rule(" 8080 ", " db.internal ", "5432").unwrap();
        assert_eq!(
            (rule.local_port, rule.host.as_str(), rule.port),
            (8080, "db.internal", 5432)
        );
        // No local port: any free one.
        assert_eq!(read_rule("", "127.0.0.1", "80").unwrap().local_port, 0);
        assert!(read_rule("80", "h", "80").is_err());
        assert!(read_rule("abc", "h", "80").is_err());
        assert!(read_rule("8080", "", "80").is_err());
        assert!(read_rule("8080", "h", "0").is_err());
        assert!(read_rule("8080", "h", "").is_err());
    }
}
