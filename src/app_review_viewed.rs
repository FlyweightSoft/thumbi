//! Ticking files as viewed (child module of the review page), the same tick
//! as on GitHub: what is ticked here shows ticked there, and back.

use super::*;

impl ReviewPage {
    /// Tick `path` (or take its tick away) in what is shown.
    fn mark(&mut self, path: &str, read: Option<bool>, stale: bool, cx: &App) {
        for files in [&mut self.files, &mut self.pr_files].into_iter().flatten() {
            let files = Arc::make_mut(files);
            if let Some(file) = files.files.iter_mut().find(|f| f.path == path) {
                file.read = read;
                file.stale = stale;
            }
        }
        self.list(cx);
    }

    /// The next listed file not ticked yet, after the open one.
    fn next_unread(&self) -> Option<String> {
        let files = &self.files.as_ref()?.files;
        let reads: Vec<Option<bool>> = self.listed.iter().map(|&ix| files[ix].read).collect();
        let row = first_unread(&reads, self.file_row().map_or(0, |row| row + 1))?;
        Some(files[self.listed[row]].path.clone())
    }
}

impl ThumbiApp {
    /// Tick `path` as viewed (or not), here and on GitHub. `then_next`: go
    /// on to the next file not ticked.
    pub(super) fn set_viewed(
        &mut self,
        path: String,
        viewed: bool,
        then_next: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut() else {
            return;
        };
        let (Some(pull), Some(profile)) = (page.pull.clone(), page.profile.clone()) else {
            return;
        };
        let Some(was) = page
            .files
            .as_ref()
            .and_then(|f| f.files.iter().find(|f| f.path == path))
            .map(|f| (f.read, f.stale))
        else {
            return;
        };
        // (One commit's files aren't ticked; GitHub ticks the whole file.)
        if was.0.is_none() || page.scope != Scope::All {
            self.toast(
                false,
                "Files are ticked on all the changes: pick All Changes.",
            );
            cx.notify();
            return;
        }
        if !page.ticking.insert(path.clone()) {
            return;
        }
        page.mark(&path, Some(viewed), false, cx);
        if then_next && let Some(next) = page.next_unread() {
            page.open_file(next);
        }
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let sent = path.clone();
            let done = cx
                .background_executor()
                .spawn(async move { pull::set_viewed(&source, &pull, &sent, viewed) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.ticking.remove(&path);
                if let Err(problem) = done {
                    page.mark(&path, was.0, was.1, cx);
                    this.toast(
                        false,
                        format!("The tick didn't reach GitHub. {}", problem.explain()),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// V: tick the open file and go on to the next, or take its tick away.
    pub(super) fn toggle_viewed(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.review.as_ref().and_then(|p| p.file()) else {
            return;
        };
        let (path, viewed) = (file.path.clone(), file.read != Some(true));
        self.set_viewed(path, viewed, viewed, cx);
    }
}

/// The first row from `from` on that isn't ticked.
fn first_unread(reads: &[Option<bool>], from: usize) -> Option<usize> {
    (from..reads.len()).find(|&row| reads[row] != Some(true))
}

/// The tick in front of a file in the list: click it to tick or untick.
pub(super) fn tick_box(file: &File, ix: usize, app: &Entity<ThumbiApp>, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (green, amber, border) = (t.green, t.yellow, t.muted_foreground.opacity(0.55));
    let Some(read) = file.read else {
        return div().flex_none().w(px(14.)).into_any_element();
    };
    let tip = match (read, file.stale) {
        (true, _) => "Viewed. Click to take the tick away.",
        (false, true) => "It changed since you viewed it. Click to tick it again.",
        (false, false) => "Click to tick it as viewed (V). GitHub shows it ticked too.",
    };
    let (app, path) = (app.clone(), file.path.clone());
    div()
        .id(("review-tick", ix))
        .flex_none()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .map(|d| match (read, file.stale) {
            (true, _) => d.child(Icon::new(IconName::Check).size(px(13.)).text_color(green)),
            (false, true) => d.child(div().size(px(7.)).rounded_full().bg(amber)),
            (false, false) => d
                .border_1()
                .border_color(border)
                .hover(|d| d.border_color(green)),
        })
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            app.update(cx, |this, cx| {
                this.set_viewed(path.clone(), !read, false, cx)
            })
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::first_unread;

    #[test]
    fn the_next_file_to_read_skips_the_ticked() {
        let reads = [Some(false), Some(true), Some(true), None, Some(false)];
        assert_eq!(first_unread(&reads, 1), Some(3));
        assert_eq!(first_unread(&reads, 4), Some(4));
        assert_eq!(first_unread(&reads, 5), None);
        assert_eq!(first_unread(&[Some(true)], 0), None);
    }
}
