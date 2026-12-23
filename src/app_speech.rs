//! Saying what an issue is about instead of typing it (child module of
//! `issue_view`): the Mac writes down what is said, in the language chosen,
//! and the AI puts it in English in the problem's field. See
//! [`crate::speech`].

use super::*;
use crate::speech::{self, Heard, Language, Work};

/// The microphone of the New Issue form.
#[derive(Default)]
pub(super) struct Speech {
    languages: Vec<Language>,
    now: Now,
}

#[derive(Default)]
enum Now {
    #[default]
    Off,
    /// The language isn't on this Mac: may macOS download it?
    Ask,
    /// How much is downloaded.
    Getting(f32),
    /// What is understood so far; `true` once the microphone is on.
    Listening(String, bool, Work),
    /// It is off again, and the last words are being written down.
    Finishing(String),
}

impl IssueForm {
    /// The language spoken: the one chosen last, else English.
    fn spoken(&self) -> Option<&Language> {
        let all = &self.speech.languages;
        let chosen = crate::settings::get().speech_language.clone();
        (all.iter().find(|l| l.id == chosen))
            .or_else(|| all.iter().find(|l| l.id == "en_US"))
            .or(all.first())
    }
}

impl ThumbiApp {
    /// Ask the Mac which languages it understands.
    pub(super) fn read_languages(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.issue.as_ref().map(|f| f.id.clone()) else {
            return;
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let all = cx
                .background_executor()
                .spawn(async move { speech::languages() })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(form) = this.issue.as_mut().filter(|f| f.id == id) {
                    form.speech.languages = all;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose_language(&mut self, id: String, cx: &mut Context<Self>) {
        crate::settings::update(cx, |s| s.speech_language = id);
        if let Some(form) = &mut self.issue {
            form.speech.now = match form.spoken() {
                Some(l) if !l.here => Now::Ask,
                _ => Now::Off,
            };
        }
        cx.notify();
    }

    /// The microphone's button: on, or off again.
    fn toggle_speech(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.issue else {
            return;
        };
        match std::mem::take(&mut form.speech.now) {
            Now::Listening(text, _, work) => {
                work.finish();
                form.speech.now = Now::Finishing(text);
            }
            Now::Off | Now::Ask => match form.spoken().cloned() {
                Some(l) if l.here => self.run_speech(speech::listen(&l.id), l, window, cx),
                Some(_) => form.speech.now = Now::Ask,
                None => {}
            },
            busy => form.speech.now = busy,
        }
        cx.notify();
    }

    fn get_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(l) = self.issue.as_ref().and_then(|f| f.spoken().cloned()) {
            self.run_speech(speech::get(&l.id), l, window, cx);
        }
    }

    /// Follow the program until it is done.
    fn run_speech(
        &mut self,
        started: Result<(Work, tokio::sync::mpsc::UnboundedReceiver<Heard>), String>,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.issue else {
            return;
        };
        let (work, mut heard) = match started {
            Ok(started) => started,
            Err(why) => {
                self.toast(false, why);
                return;
            }
        };
        form.speech.now = match language.here {
            true => Now::Listening(String::new(), false, work),
            false => Now::Getting(0.),
        };
        let id = form.id.clone();
        cx.spawn_in(window, async move |weak, cx| {
            while let Some(event) = heard.recv().await {
                let on = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                    let here = this.issue.as_ref().is_some_and(|f| f.id == id);
                    if here {
                        this.speech_said(event, &language, window, cx);
                    }
                    here
                });
                if !on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn speech_said(
        &mut self,
        event: Heard,
        language: &Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.issue else {
            return;
        };
        let now = &mut form.speech.now;
        match event {
            Heard::Listening => {
                if let Now::Listening(_, on, _) = now {
                    *on = true;
                }
            }
            Heard::Text(said) => {
                if let Now::Listening(text, ..) | Now::Finishing(text) = now {
                    *text = said;
                }
            }
            Heard::Getting(part) => {
                if let Now::Getting(so_far) = now {
                    *so_far = part;
                }
            }
            Heard::Got => {
                *now = Now::Off;
                if let Some(l) = (form.speech.languages.iter_mut()).find(|l| l.id == language.id) {
                    l.here = true;
                }
                self.toast(
                    true,
                    format!("{} is on this Mac. Press the microphone.", language.name),
                );
            }
            Heard::Failed(why) => {
                // (What was understood isn't lost.)
                let said = match std::mem::take(now) {
                    Now::Listening(text, ..) | Now::Finishing(text) => text,
                    _ => String::new(),
                };
                self.toast(false, why);
                self.put_spoken(&said, window, cx);
            }
            Heard::Done(said) => {
                *now = Now::Off;
                if said.is_empty() {
                    self.toast(
                        false,
                        "Nothing was heard. Check the microphone and try again.",
                    );
                } else {
                    self.put_spoken(&said, window, cx);
                    if !language.english() {
                        self.put_in_english(&said, language, window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Add what was said to the problem's field.
    fn put_spoken(&mut self, said: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.issue.as_ref().filter(|_| !said.is_empty()) else {
            return;
        };
        let before = form.ask.read(cx).value().trim().to_string();
        let text = match before.is_empty() {
            true => said.to_string(),
            false => format!("{before} {said}"),
        };
        form.ask.update(cx, |s, cx| s.set_value(text, window, cx));
        self.keep_issue(cx);
    }

    /// Have the AI put the problem's field in English.
    fn put_in_english(
        &mut self,
        said: &str,
        language: &Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &self.issue else {
            return;
        };
        let all = form.ask.read(cx).value().trim().to_string();
        let prompt = format!(
            "The user said what a GitHub issue is about, in {}, and the computer wrote it \
             down. It may have misheard: technical words are often English ones written as \
             they sound. Put what the user means in plain English, short and complete, adding \
             nothing. Write only that into the form: call fill_issue_form with `words` and \
             nothing else, and don't look at the code. All of the field, to be replaced:\n\n{all}",
            language.name
        );
        let folder = self.issue_folder();
        self.ask_ai_in(folder, prompt, said.to_string(), window, cx);
    }

    // ---- drawing ----

    /// The microphone and the language it hears, where the Mac can.
    pub(super) fn speech_buttons(&self, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.issue.as_ref()?;
        let language = form.spoken()?.clone();
        let on = matches!(form.speech.now, Now::Listening(..));
        let busy = matches!(form.speech.now, Now::Getting(..) | Now::Finishing(..));
        let all = form.speech.languages.clone();
        let chosen = language.id.clone();
        let mic = Button::new("issue-mic")
            .small()
            .icon(
                Icon::new(match on {
                    true => IconName::Square,
                    false => IconName::Mic,
                })
                .size(px(14.)),
            )
            .loading(busy)
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_speech(window, cx)));
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .child(match on {
                    true => mic
                        .danger()
                        .label("Stop")
                        .tooltip("Stop, and put it in the field in English"),
                    false => mic.outline().tooltip(format!(
                        "Say it in {}: it is written here in English",
                        language.name
                    )),
                })
                .child(
                    Button::new("issue-mic-language")
                        .small()
                        .ghost()
                        .label(short(&language.name))
                        .dropdown_caret(true)
                        .disabled(on || busy)
                        .dropdown_menu(move |mut menu, _, _| {
                            menu = menu.scrollable(true).max_h(px(320.));
                            for l in &all {
                                let id = l.id.clone();
                                let label = match l.here {
                                    true => l.name.clone(),
                                    false => format!("{} · download first", l.name),
                                };
                                menu = menu.item(
                                    PopupMenuItem::new(label).checked(l.id == chosen).on_click(
                                        move |_, window, cx| {
                                            let id = id.clone();
                                            with_app(app_of(window, cx), cx, |this, cx| {
                                                this.choose_language(id, cx)
                                            });
                                        },
                                    ),
                                );
                            }
                            menu
                        }),
                ),
        )
    }

    /// Under the field: what is heard, or what is needed first.
    pub(super) fn speech_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.issue.as_ref()?;
        let name = form.spoken()?.name.clone();
        let t = cx.theme();
        let (muted, red, fg) = (t.muted_foreground, t.red, t.foreground);
        let row = div().flex().items_center().gap_2().text_size(zrem(12.));
        let heard = |text: &str, otherwise: &str| match text.is_empty() {
            true => div().text_color(muted).child(otherwise.to_string()),
            false => div().text_color(fg).child(text.to_string()),
        };
        Some(match &form.speech.now {
            Now::Off => return None,
            Now::Ask => row
                .child(div().flex_1().min_w_0().text_color(muted).child(format!(
                    "{name} isn't on this Mac yet. macOS downloads it from Apple once; after \
                     that, what you say stays on this Mac."
                )))
                .child(
                    Button::new("issue-mic-not")
                        .small()
                        .ghost()
                        .label("Not Now")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = &mut this.issue {
                                form.speech.now = Now::Off;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("issue-mic-get")
                        .small()
                        .primary()
                        .label("Download")
                        .on_click(cx.listener(|this, _, window, cx| this.get_language(window, cx))),
                ),
            Now::Getting(part) => row
                .child(Spinner::new().small())
                .text_color(muted)
                .child(format!("Downloading {name}: {:.0}%", part * 100.)),
            Now::Listening(_, false, _) => row
                .child(Spinner::new().small())
                .text_color(muted)
                .child("Turning the microphone on…"),
            Now::Listening(text, true, _) => row
                .child(div().flex_none().size(px(8.)).rounded_full().bg(red))
                .child(heard(
                    text,
                    "Listening. Say what the issue is about, then Stop.",
                )),
            Now::Finishing(text) => row
                .child(Spinner::new().small())
                .child(heard(text, "Writing it down…")),
        })
    }
}

/// "Tamil" of "Tamil (India)".
fn short(name: &str) -> String {
    name.split(" (").next().unwrap_or(name).to_string()
}
