//! A script on the server that runs only while the view it feeds is on
//! screen: a hidden tab, another page or a minimised window stops it, and
//! drawing the view again starts it anew.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::ssh::Session;
use crate::ssh::exec::{Followed, follow};

/// Not drawn for this long: nobody is looking.
const UNSEEN: Duration = Duration::from_secs(7);

pub struct Live {
    task: Option<Task<()>>,
    drawn: Instant,
}

impl Live {
    pub fn new() -> Self {
        Self {
            task: None,
            drawn: Instant::now(),
        }
    }

    /// Note that the view is being drawn; whether the script has to be
    /// started.
    pub fn drawn(&mut self) -> bool {
        self.drawn = Instant::now();
        self.task.is_none()
    }

    pub fn stop(&mut self) {
        self.task = None;
    }
}

/// Start `script` for a view, handing it what arrives in batches (one
/// redraw each).
pub fn start<V: 'static>(
    session: Arc<Session>,
    script: String,
    live: fn(&mut V) -> &mut Live,
    take: fn(&mut V, Vec<Followed>, &mut Context<V>),
    cx: &mut Context<V>,
) -> Task<()> {
    cx.spawn(async move |weak, cx: &mut AsyncApp| {
        let opened = crate::db::run_db(async move { Ok::<_, String>(follow(session, &script)) });
        let Ok(mut rx) = opened.await else { return };
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            while let Ok(more) = rx.try_recv() {
                batch.push(more);
            }
            let watched = weak.update(cx, |view, cx| {
                take(view, batch, cx);
                let live = live(view);
                let watched = live.drawn.elapsed() < UNSEEN;
                if !watched {
                    live.stop();
                }
                watched
            });
            if !matches!(watched, Ok(true)) {
                return;
            }
        }
    })
}

impl Live {
    pub fn run(&mut self, task: Task<()>) {
        self.task = Some(task);
    }
}
