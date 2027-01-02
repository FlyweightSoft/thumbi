<div align="center">

<img src="assets/icon/thumbi-1024.png" width="128" alt="Thumbi icon">

# Thumbi

### One app for everything a developer connects to.

**Databases. SSH servers. Kubernetes. S3. Your whole project, in one fast native window.**

Stop juggling a database client, a terminal app, an SFTP tool, a Kubernetes dashboard and an
S3 browser. Thumbi does all of it, beautifully, in one place, so you spend your day building
instead of switching windows.

Thumbi (தும்பி, Tamil for *dragonfly*) is light, quick and keyboard-driven, and it runs on
macOS, Windows and Linux. It's written in Rust and drawn on the GPU, so it opens in an instant
and stays smooth with millions of rows or a busy terminal.

[![Website](https://img.shields.io/badge/website-thumbi.flyweightsoft.com-2DD4BF?logo=googlechrome&logoColor=white)](https://thumbi.flyweightsoft.com)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Sponsor](https://img.shields.io/badge/sponsor-FlyweightSoft-ea4aaa?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/flyweightsoft)
[![Docs: Wiki](https://img.shields.io/badge/docs-wiki-0FA3A3?logo=readthedocs&logoColor=white)](https://github.com/flyweightsoft/thumbi/wiki)
![macOS 14+](https://img.shields.io/badge/macOS-14%2B-black)
![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4)
![Linux x86_64](https://img.shields.io/badge/Linux-x86__64-FCC624)

<h3>⬇️ Download Thumbi</h3>

<!-- Download links: scripts/tag-release.sh updates the version in these on every release. -->
<p>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-macos-arm64.dmg"><img src="https://img.shields.io/badge/macOS-Apple%20Silicon-000000?style=for-the-badge&logo=apple&logoColor=white" alt="Download for macOS (Apple Silicon)"></a>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-windows-x64.msi"><img src="https://img.shields.io/badge/Windows-x64-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows (x64)"></a>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-windows-arm64.msi"><img src="https://img.shields.io/badge/Windows-ARM64-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows (ARM64)"></a>
</p>
<p>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-ubuntu-amd64.deb"><img src="https://img.shields.io/badge/Ubuntu%20%2F%20Debian-.deb-E95420?style=for-the-badge&logo=ubuntu&logoColor=white" alt="Download for Ubuntu or Debian"></a>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-fedora-x86_64.rpm"><img src="https://img.shields.io/badge/Fedora-.rpm-51A2DA?style=for-the-badge&logo=fedora&logoColor=white" alt="Download for Fedora"></a>
  <a href="https://github.com/flyweightsoft/thumbi/releases/download/v0.15.0/Thumbi-0.15.0-arch-x86_64.pkg.tar.zst"><img src="https://img.shields.io/badge/Arch%20Linux-package-1793D1?style=for-the-badge&logo=archlinux&logoColor=white" alt="Download for Arch Linux"></a>
</p>

Free and open source · Portable Windows `.zip`, Linux `.tar.gz` and checksums on the **[Releases page](https://github.com/flyweightsoft/thumbi/releases/latest)**

🌐 **[thumbi.flyweightsoft.com](https://thumbi.flyweightsoft.com)** · 📖 New to Thumbi? Start with the **[guides in the wiki](https://github.com/flyweightsoft/thumbi/wiki)** · ⚖️ [How Thumbi compares](https://thumbi.flyweightsoft.com/alternatives/)

<details>
<summary><b>🍎 On a Mac? The first launch needs one extra click.</b> Here's why, and how.</summary>
<br>

**Why:** macOS only skips its security warning for apps signed with a paid Apple Developer
membership. Thumbi is free and independent, and isn't signed by Apple yet. Nothing is wrong with
your download: every line of code is open right here, and every release is built in public by
GitHub Actions.

**How** (only once):

1. Drag **Thumbi** into **Applications** and try to open it.
2. Open **System Settings › Privacy & Security**, scroll down, click **Open Anyway**, then **Open**.

Or run this in Terminal: `xattr -dr com.apple.quarantine /Applications/Thumbi.app`

💖 [Sponsorships](https://github.com/sponsors/flyweightsoft) will pay for Apple signing, so this step disappears.

</details>

<img src="docs/screenshots/sql.png" alt="Thumbi: SQL editor with query results" width="100%">

<br>

<a href="https://github.com/sponsors/flyweightsoft"><img src="docs/sponsor-banner.svg" width="100%" alt="Love Thumbi? Help keep it free. Sponsor on GitHub"></a>

<h3>💖 Sponsored by</h3>

<!--
  Adding a sponsor:
  - Company partner / Company: save their logo as docs/sponsors/<name>.svg (or .png), then
    replace one placeholder with:
      <a href="https://their-site.example"><img src="docs/sponsors/<name>.svg" width="360" alt="<Name>"></a>
    (width 360 for partners, 240 for companies). Keep one placeholder at the end of each row.
  - Supporter / Power user: add their GitHub name as a link, e.g. [@name](https://github.com/name).
-->

<h4 align="center">🌟 Company partners</h4>

<p align="center">
  <a href="https://github.com/sponsors/flyweightsoft"><img src="docs/sponsors/partner-placeholder.svg" width="360" alt="Your logo here: become a Thumbi Company partner"></a>
</p>

<h4 align="center">🏢 Companies</h4>

<p align="center">
  <a href="https://github.com/sponsors/flyweightsoft"><img src="docs/sponsors/company-placeholder.svg" width="240" alt="Your logo here: sponsor Thumbi as a company"></a>
  <a href="https://github.com/sponsors/flyweightsoft"><img src="docs/sponsors/company-placeholder.svg" width="240" alt="Your logo here: sponsor Thumbi as a company"></a>
</p>

<h4 align="center">🪰 Supporters</h4>

<p align="center">
  <i>Your name here.</i> <a href="https://github.com/sponsors/flyweightsoft">Become a supporter →</a>
</p>

</div>

## Why Thumbi

> **No more separate apps.** One download replaces the tools you keep open all day.

| Instead of… | Thumbi gives you |
|---|---|
| A database client | PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore |
| A terminal and SSH app | SSH terminals with tabs and split panes |
| An SFTP / file transfer app | A file browser with uploads, downloads and progress |
| A tunnel manager | Saved port forwards, started with one click |
| A Kubernetes dashboard | Namespaces, pods, logs, scaling and apply |
| An S3 browser | Buckets, folders, uploads and share links |
| Docker, just to run a local database | One-click local PostgreSQL, MySQL, MariaDB, MongoDB, Redis and Mailpit |

And it's built the way developers like their tools:

- **Everything in one connection list.** Databases, servers, clusters and buckets sit side by side, ready in one click.
- **Projects stay together.** A workspace holds a project's connections, code folders, environment profiles and scripts, so switching clients is one click.
- **Native and light.** No Electron and no web view. Everything is drawn on the GPU, so a table with millions of rows or a busy terminal stays smooth.
- **Keyboard first.** Every action is in the command palette (<kbd>⌘</kbd><kbd>⇧</kbd><kbd>P</kbd>), and the common ones have shortcuts.
- **AI that never takes the wheel.** The assistant reads your schema and writes a query into a new tab. You review it and run it.
- **Private by default.** No account and no telemetry. Passwords live in your system's keychain.

## What's inside

<p align="center"><img src="docs/screenshots/new-connection.png" alt="New connection: databases, SSH, Kubernetes and S3" width="600"></p>

## Start where you left off

<img src="docs/screenshots/welcome.png" alt="Welcome screen with workspaces" width="100%">

The home page comes in four layouts, chosen in **Settings ▸ Interface ▸ Launcher Layout**:

- **Two Panes** (the default): your workspaces on the left; the chosen one on the right, with its connections, terminal, code, reviews and board.
- **Recent**: the three connections you used last, then your workspaces.
- **Cards**: a card for each workspace, with connections that open in one click.
- **Search**: one large search box with what you used last under it, all from the keyboard.

In each, <kbd>⌘</kbd><kbd>1</kbd>–<kbd>⌘</kbd><kbd>5</kbd> open the first five workspaces. Start typing to find any connection or workspace, and press Enter to open it. Create a connection, import one from a connection URL or a Docker Compose file, or start a local database server with one click.

Connections, Local Services and Installed Tools open in windows of their own. Keep them beside your work or on a second screen; a connection you pick there opens in the main window they were opened from, which asks first if unsaved work would go.

To see two databases or servers side by side, right-click a connection and pick **Open in New Window**, or press <kbd>⌘</kbd><kbd>⇧</kbd><kbd>N</kbd> for an empty one. Each window has its own connection, tabs and unsaved work; saved connections and workspaces stay the same in all of them.

<img src="docs/screenshots/connections.png" alt="Saved connections across PostgreSQL, MySQL, Redis and MongoDB" width="100%">

## Databases

### A data grid you can edit

<img src="docs/screenshots/grid.png" alt="Data grid" width="100%">

- Double-click a cell to edit it with a typed editor (dates, enums, numbers, JSON). Edits and deletes are highlighted and saved together in **one transaction** with <kbd>⌘</kbd><kbd>S</kbd>, with full undo and redo.
- Filter by any column, or write a raw SQL condition, and export what's shown.
- Right-click a row to copy it as TSV, CSV, JSON, `INSERT`, `UPDATE` or Markdown.
- Tables that share a name prefix (`ai_messages`, `ai_settings`) sit together in one sidebar folder. Drag folders into the order you like.

### Structure and indexes

<img src="docs/screenshots/structure.png" alt="Structure editor" width="100%">

Change columns, types, defaults, nullability, comments and indexes in place. Thumbi writes each engine's own DDL and tells you before you save if an engine can't make a change in place. New tables and views can be designed from the sidebar's `+` menu.

### SQL editor

- Completions and diagnostics come from bundled language servers: [postgres-language-server](https://github.com/supabase-community/postgres-language-server) for PostgreSQL and [sqls](https://github.com/sqls-server/sqls) for MySQL and MariaDB. SQLite, MongoDB and Redis complete from the live catalog.
- **Run Current** (<kbd>⌘</kbd><kbd>↵</kbd>) runs the statement under the cursor; **Run All** (<kbd>⌘</kbd><kbd>⇧</kbd><kbd>↵</kbd>) gives each `SELECT` its own result tab.
- When a query fails, **Ask AI to Fix** hands the error and the query to the assistant.

### An AI assistant that shows its work

Open the AI panel with <kbd>⌘</kbd><kbd>L</kbd> and ask in plain language. The agent looks at the tables it needs, writes a query into a new tab and explains its assumptions. Thumbi never lets it run SQL.

Agents connect over the [Agent Client Protocol](https://agentclientprotocol.com), so you can use Claude, Codex, Gemini CLI or your own, and they reach your open connection through Thumbi's built-in MCP server. The agent runs on your machine under its CLI's own account; Thumbi sends nothing anywhere itself.

Choosing the agent and signing in to it happen once, on Home: press **AI** at the top (its dot is green when it is ready, amber when it needs a sign-in). Every chat then uses it: beside a database, and when you write a new issue.

### More database tools

- **SQLite files:** open a `.db` file like any other connection, or make a new one. There is no server and nothing to install.
- **Database diagram:** the tables and their links, with those that share a prefix grouped in circles.
- **Backup and restore** for PostgreSQL and MySQL, and user management for MySQL.
- **Export** tables and results as CSV, JSON or SQL, and **import** from CSV.
- **Process list** with cancel and kill for every engine.
- **Audit columns last:** one click writes the script that moves `created_at`, `updated_by` and friends back to the end of a table.

## SSH servers

<img src="docs/screenshots/ssh-terminal.png" alt="SSH terminal with split panes: shell on the left, htop on the right" width="100%">

Connect to a server once and everything runs on that one signed-in session:

- **Terminals** in tabs and split panes, with a real terminal emulator (colors, mouse, full-screen programs).
- **Files**: browse, upload and download over SFTP with progress. Servers without SFTP are browsed over `scp`.
- **Tunnels**: saved port forwards that lead from your machine to anything the server can reach.
- **Monitor**: processor, memory, network and disks of a Linux server live, with its processes (end one from the list) and the ports it listens on. Nothing is installed there, and it reads only while you look.
- **Containers**: what Docker, Podman or nerdctl runs on the server and what each container uses; start, stop, restart or remove one, follow its logs or open a shell in it, and see its images.
- **Type in All**: what you type goes to every pane of a split tab.
- **Snippets**: commands you keep by name and type into a terminal with one click.
- **Projects**: note which client's project lives where on a shared machine (folder, address, ports).

Hosts import from `~/.ssh/config`, and host keys are checked against `~/.ssh/known_hosts`.

## Kubernetes

<img src="docs/screenshots/kubernetes.png" alt="Kubernetes cluster: pods, deployments and services in a namespace" width="100%">

Open a kubeconfig, pick a context and namespace, and run `get`, `describe`, `logs`, `scale`, `rollout restart`, `delete` and `apply`. Anything that changes the cluster asks first, and a production cluster makes you type its name. Thumbi can also open the **Kubernetes Dashboard** through a local proxy and sign you in.

## S3 storage

Amazon S3 and compatible stores such as MinIO: buckets, folders, upload, download, delete and time-limited share links. The secret key stays in the keychain.

## Workspaces

A workspace is a project: the connections that belong to it, its code folders (opened in VSCodium or Visual Studio Code), and its environments. One connection can be in several workspaces, and workspaces can be grouped by client.

**Profiles** (dev, staging, prod…) are this Mac's setup with changes for one project. A profile's page lists the CLIs you have with their version and whose login each uses. They start as you are on this Mac; **Separate** gives one (`aws`, `gcloud`, `az`, `kubectl`, `helm`, `oci`, `docker`, `firebase`, `stripe`, `gh`, `npm`, `claude`, `codex`) a config folder of the profile's own, and **Sign In** runs its login there.

Secrets work the same way. **This Mac's Secrets** go to every profile, and a profile adds its own or overrides one. A shared secret that would sign in a separate CLI (`GH_TOKEN` when `gh` is separate) is held back. A variable your shell's startup files set beats both, and the page says so. Values are in the keychain. **Open Terminal** starts your shell in the project with all of it set, and `WORKSPACE_NAME` / `WORKSPACE_ENV` are there for your prompt. Profiles apply in Thumbi's terminals and scripts, not in other terminal apps.

**GitHub Board** shows a workspace's GitHub project: its issues and pull requests as a table (the default) you can sort and group, or as cards in columns by status (or another field, assignee, milestone or repository), with search, filters and a card's description, comments and linked pull requests. Sign in to GitHub in Thumbi itself: in your browser with a code, or with a token you paste. One **shared account** serves every workspace, and a workspace can have **its own**, so each client's board uses that client's account; a workspace whose own account is signed out shows nothing until you sign in again, never the shared one's view. Choose it from the **GitHub** menu on the workspace's page or its pull requests, and manage the accounts in Settings › GitHub. Sign-ins are kept in the Keychain and sent only to GitHub; the GitHub CLI isn't needed. Change a status from the table's Status menu, by dragging a card to another column in the cards view (while its columns are the statuses: one click puts them back), or in a card's details. A pasted token needs the `repo`, `read:org` and `project` scopes.

**Work on an issue** from its card: comment, edit its title and description (it says so when someone changed it on GitHub meanwhile, instead of writing over them), put labels on, assign it, and close or reopen it. **Start Work** makes a branch for it from the newest main branch in the linked folder (`57-dark-mode`), or goes back to the one it has, assigns the issue to you, moves its card to In Progress and opens your editor. It does nothing while that folder has changes not committed. The pull request made from that branch says `Closes #57`, so merging it closes the issue.

**New Issue** (on the board, or the workspace's GitHub Board section) writes an issue for one of the workspace's repositories. Say in a few words, in any language, what it is about and press **Write with AI**: the AI panel opens beside the form, and the agent (Claude Code, or whichever you use in the AI panel) looks at your linked code and fills in a clear title, a Markdown description with acceptance criteria, and labels from the repository's own. Change anything yourself, or ask in the chat ("shorter", "add a Safari note") and it rewrites the form. It warns when an open issue looks like the same thing. Nothing reaches GitHub until you press **Create Issue**: it is made with its labels and assignees, put on the board in the column you picked, and the agent can't create it itself. What you wrote is kept until it is created or discarded, also across quitting.

**Say it instead of typing** (macOS 26 and later): the microphone beside that field writes down what you say, in the language you choose (Tamil, Hindi, French, Japanese… whichever your macOS understands), and the AI puts it there in English for you to check. A language that isn't on your Mac is downloaded from Apple once, when you say so. Your voice stays on your Mac; the AI gets only the words.

**Review on the board**, without leaving it. A card says what waits for you (*Review it*, *Ready to merge*), an issue's card too when a pull request that closes it is open: click that, or **Review #12** in its details. The review opens under the board's bar, with the other pull requests beside it in a wide window, and **Next** goes on to the next one. **Reviews**, a button at the top of the board, opens a page that lists them all, and its number is how many wait for you; **Board** goes back. Sending a review or merging updates the list and the cards.

**Columns: What's Next** (in Cards; Group by in the table) lets the cards place themselves by their pull requests, with no status to keep up: Needs You, Ready to Merge, Nothing to Do Yet, No Pull Request Yet and Done. The statuses on GitHub stay as they are, and one click goes back to columns by status.

**Reviews** lists the open pull requests of the board's cards' repositories and of the workspace's linked code folders (from their GitHub remotes), and you can add others by `owner/repo` or link. A workspace without a board has the same list as **Pull Requests**. The list is in three parts, so what is yours to do never mixes with the rest. **Needs you** comes first, each saying what to do: *Review it* (your review is asked), *Fix conflicts*, *Fix failing checks*, *Answer requested changes* or *Ready to merge* (on yours). Reviews asked of you say how long they have waited ("waiting 2 days", amber after a day and red after three), the one waiting longest first. Your own pull request is ready to merge once its checks pass when no review is required or asked for, so working alone nothing waits for a review that isn't coming. **Nothing to do yet** says what each waits for, such as a review or checks still running. **Drafts** are still being written. Search finds them by title, `#12`, `@author`, branch or label. It needs only the login's access to the repositories. Once you have opened that list, the workspace's tile on Home and its page show one badge, "3 need you", with what they are in its tooltip. Click it to open the list. When one newly needs you, Thumbi also tells you in a macOS notification ("acme/web #41 needs your review"), counted in the background every few minutes; click it to open that pull request. Several at once come as one notification. What already needed you when Thumbi started isn't told again: the badge shows it. The bell on the list turns a workspace's notifications off or on.

**Review a pull request** in Thumbi from that list or its card on the board, or open any github.com pull request by its link with **Open by Link** on the workspace's page. You see in a sentence whether it can be merged and what is missing, then its changes file by file, the discussion and the checks. Files that GitHub leaves out of the changes are named and can be loaded whole. New commits never move what you are reading: a bar offers to show them. Above the files, **All Changes** opens a menu: one commit's changes alone, or **Since Your Review**, what changed since the commit you last reviewed, so a second look is quick; the arrows (or `[` and `]`) step from commit to commit. Comments go on all the changes, so pick All Changes to write one. Tick a file as viewed with the box beside it, **Viewed**, or `V` (which goes on to the next file): it is the same tick as on GitHub, both ways, and a file that changed since you ticked it shows an amber dot. Press `?` there for the keys. When it is ready, **Merge…** asks how (the ways the repository allows, the one you used last first), says what that does, and offers to delete its branch; nothing happens until you confirm, and if new commits came in since you read it, GitHub refuses instead of merging them unseen. While it still waits for checks or approvals, **Merge When Ready…** asks GitHub to merge it by itself once all it needs is there (where the repository allows that); the page then says so, with **Cancel It**. When its base has newer commits, **Update Branch** merges them into its branch, as on github.com.

You can answer it there too. Pick lines in a file and press **Comment** (or C): **Add to Review** keeps the comment, marked "Not sent yet", and **Comment Now** sends it on its own. **Suggest Change** puts the lines picked into the comment as a GitHub suggestion, to edit into what they should be. Where a comment suggests a change and you may push to the branch, **Apply Suggestion** commits it there, as on github.com (refused if new commits came in since you read it). **Reply** and **Resolve** are under each discussion. **D** (or N on the Conversation tab, or its arrows) jumps to the next discussion not yet resolved, Shift+D back, and **Open Only** hides the rest of the conversation. **Write a Comment** is at the end of the conversation. **Review…** (or **Finish Review · N** when comments wait) sends your review: Comment, Approve or Request Changes, with what you say and every comment kept for it, in one go. Nothing reaches GitHub until you press the button that sends it. Comments kept for a review, and whatever you were writing and didn't send (a comment, a reply, the review's own words), are kept on this Mac: leave the page or quit Thumbi, and they are back when you open that pull request again. Cancel forgets what was being written.

**When a check fails**, **Show Log** under it on the Checks tab shows the end of its log, the step that failed with its error in red, so you rarely need to open GitHub to see why. **Re-run Failed Jobs** runs the failed jobs again on the same commit (for GitHub Actions). Under the header, **Reviewers** shows who approved, who asked for changes and who is still asked: **Ask…** asks someone for a review, GitHub's suggestions first (or asks again after they reviewed), and × takes a request back. **Labels…** puts the repository's labels on it or takes them off. A draft gets **Ready for Review**; an open one, **Back to Draft** and **Close…**, which asks first and keeps its branch; a closed one, **Reopen**. Each shows only where your login may do it.

**Commit** shows on a linked folder with changes: tick the files, click one to see its lines, say what the commit does (or let the AI write that from the changes, for you to check), then Commit, or Commit and Push. Only the ticked files are committed, your git hooks run, and new files that may hold passwords or keys (`.env`, `*.pem`…) start unticked.

**Clean Up** shows once the branch's pull request is merged, squashed or not: the folder goes back to the main branch with the latest from GitHub, and the finished branch is removed from your computer. It does nothing when you have changes not committed, or commits that aren't in the pull request.

**Create Pull Request** shows on a linked folder whose branch has commits that aren't on its base, next to the branch and how far ahead it is. It fills in the title and description from the commits, pushes the branch if it needs to be (saying so first), makes the pull request, optionally as a draft, and opens it. A branch that has one already shows its number instead, and opens it, with where it stands: conflicts, checks failed or running, changes asked, a review needed, or approved. The line also says how far it is from GitHub ("3 behind", "2 not pushed"), asking GitHub what is new every few minutes. **Pull** brings in the new commits where no merge is needed, and **Push** sends yours. When both have changed, it says so, for a merge or rebase in a terminal or your editor. A linked `.code-workspace` file counts as the folders it lists: each one on a branch gets its own line under it, with the same button.

**Open in Editor** on a pull request checks its branch out into a git worktree beside your linked folder of that repository (`web-pr-41` next to `web`), so your own work there is never touched, and opens it in the folder's editor. The branch tracks the pull request's, so a push updates it. When GitHub says it conflicts, the button reads **Fix Conflicts in Editor**: the base branch is merged in without committing, and the editor shows the conflicts to fix; then commit and push. Thumbi itself never commits or pushes. The linked folder can also be one listed in a linked `.code-workspace` file. These folders are listed at the end of the Reviews (or Pull Requests) list, with their sizes and whether their pull requests are open, merged or closed. **Remove merged and closed** clears the ones done with in one click. A folder with uncommitted changes is never removed, and branches stay, with their commits.

**Scripts** come from a `workspace.scripts.json` file at the root of a linked code folder:

```json
{
  "scripts": [
    { "name": "Setup Project", "run": "./scripts/setup.sh", "undo": "./scripts/teardown.sh" },
    { "name": "Seed Data", "run": "npm run seed", "confirm": true }
  ]
}
```

Each one runs in a terminal tab with the profile you pick. A script with `undo` gets an **Undo** button once it has run.

## Local services

**Local Services** installs and runs database servers and Mailpit on your Mac, without Homebrew or Docker: PostgreSQL 16–18, MySQL 8.4 and 9.7, MariaDB 11.8 and 12.3 (Macs with Apple Silicon), MongoDB 7.0 and 8.0, Redis 7.4 and 8.2, and Mailpit to catch the mail your project sends. Each download is checked against its SHA-256, and servers listen on `127.0.0.1` only.

## Installed Tools

**Installed Tools** (on the home page, in the Tools menu and the command palette) shows what your terminal can run: every command on the PATH your login shell sets up, where each one came from (Homebrew, npm, Cargo, rustup, uv, an app, the system) with its version, and the config folders the well-known CLIs keep in your home folder, marked when they can hold logins.

**My Tools** leaves out the system's commands and the packages Homebrew only pulled in for others: one row for each tool you installed, with its version and when it was installed or last updated, the newest first. **Uninstall…** (the bin on a row, on macOS and Linux) is there for what Homebrew, npm, uv, pipx or Cargo installed: it shows the exact command and what stays behind, asks, and then types it into a terminal in the popup, where you see it work and enter your password if it needs one. Settings folders are never deleted.

The **Problems** tab lists what's wrong: links to programs that were uninstalled, files that aren't marked as programs, scripts whose interpreter is missing, PATH folders that are missing or repeated, and copies hidden by another one earlier on the PATH. Each fix is a command you copy and run yourself. Nothing listed is run by looking at it, and no config file is opened.

## Across the app

### Everything is one keystroke away

<img src="docs/screenshots/palette.png" alt="Command palette" width="100%">

The command palette lists every action with its shortcut and switches connections, databases, schemas and themes. The console shows every statement Thumbi sends, and history keeps every query you've run.

### Make it yours

<img src="docs/screenshots/theme-dark.png" alt="Thumbi in the Tokyo Night theme" width="49%"> <img src="docs/screenshots/settings.png" alt="Settings" width="49%">

More than 30 light and dark themes, an accent color, your own UI and table fonts, editor and grid settings, and **Safe Mode** confirmations before destructive statements.

A theme is a JSON file in the themes folder (**Settings › Appearance › Open Themes Folder**). Only `background` and `foreground` are required; every other color is worked out from those two. Saving the file re-themes the app while you watch, and **Duplicate Current Theme** writes out the one on screen as a starting point.

```json
{
  "name": "Harbor",
  "mode": "dark",
  "background": "#101418",
  "foreground": "#d8dee9",
  "accent": "#4fb3d9"
}
```

## Keyboard shortcuts

On Windows and Linux, use <kbd>Ctrl</kbd> wherever the table shows <kbd>⌘</kbd>. The full list is in the [wiki](https://github.com/flyweightsoft/thumbi/wiki/Keyboard-shortcuts).

| Action | Shortcut |
| --- | --- |
| Command palette | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>P</kbd> |
| Quick open table | <kbd>⌘</kbd><kbd>P</kbd> |
| New connection / Open connection | <kbd>⌘</kbd><kbd>N</kbd> / <kbd>⌘</kbd><kbd>⇧</kbd><kbd>O</kbd> |
| New window | <kbd>⌘</kbd><kbd>⇧</kbd><kbd>N</kbd> |
| New SQL tab | <kbd>⌘</kbd><kbd>T</kbd> |
| Run current / Run all | <kbd>⌘</kbd><kbd>↵</kbd> / <kbd>⌘</kbd><kbd>⇧</kbd><kbd>↵</kbd> |
| Save pending changes | <kbd>⌘</kbd><kbd>S</kbd> |
| Undo / Redo | <kbd>⌘</kbd><kbd>Z</kbd> / <kbd>⌘</kbd><kbd>⇧</kbd><kbd>Z</kbd> |
| AI panel | <kbd>⌘</kbd><kbd>L</kbd> |
| Settings | <kbd>⌘</kbd><kbd>,</kbd> |

## Getting started

Thumbi runs on macOS 14 (Sonoma) or later on Apple Silicon, Windows 10 or 11 (x64 or ARM64), and x86_64 Linux on a Wayland desktop (Xwayland works as a fallback).

> 📖 **The [Thumbi wiki](https://github.com/flyweightsoft/thumbi/wiki) has step-by-step guides:** [Installation](https://github.com/flyweightsoft/thumbi/wiki/Installation),
> [First steps](https://github.com/flyweightsoft/thumbi/wiki/First-steps), [Databases](https://github.com/flyweightsoft/thumbi/wiki/Databases), [SSH](https://github.com/flyweightsoft/thumbi/wiki/SSH-SFTP-and-tunnels),
> [Kubernetes](https://github.com/flyweightsoft/thumbi/wiki/Kubernetes), [S3](https://github.com/flyweightsoft/thumbi/wiki/S3-storage), [Workspaces](https://github.com/flyweightsoft/thumbi/wiki/Workspaces),
> [Keyboard shortcuts](https://github.com/flyweightsoft/thumbi/wiki/Keyboard-shortcuts) and [Troubleshooting](https://github.com/flyweightsoft/thumbi/wiki/Troubleshooting).

### Download

Grab the latest version from the **[Releases page](https://github.com/flyweightsoft/thumbi/releases/latest)**:

| Your system | Download |
|---|---|
| **macOS** (Apple Silicon) | `Thumbi-<version>-macos-arm64.dmg` |
| **Windows** (x64 or ARM64) | `Thumbi-<version>-windows-x64.msi` installer, or the portable `.zip` (use `arm64` on ARM PCs) |
| **Ubuntu / Debian** | `Thumbi-<version>-ubuntu-amd64.deb` |
| **Fedora** | `Thumbi-<version>-fedora-x86_64.rpm` |
| **Arch Linux** | `Thumbi-<version>-arch-x86_64.pkg.tar.zst` |
| **Any other Linux** | `Thumbi-<version>-linux-x86_64.tar.gz` |

**macOS:** open the DMG and drag Thumbi into Applications. The first launch needs one extra
click, explained [just below](#opening-thumbi-on-macos-for-the-first-time).

**Windows:** run the `.msi`. If SmartScreen says *"Windows protected your PC"*, click
**More info › Run anyway**. Thumbi isn't code-signed yet, for the same reason as on macOS.

**Linux:** install the package for your distribution:

```sh
sudo apt install ./Thumbi-*-ubuntu-amd64.deb              # Ubuntu, Debian
sudo dnf install ./Thumbi-*-fedora-x86_64.rpm             # Fedora
sudo pacman -U ./Thumbi-*-arch-x86_64.pkg.tar.zst         # Arch
```

Every release is built in the open by [GitHub Actions](.github/workflows/release.yml) straight
from the tagged source. To check that a file is genuine, compare it with `SHA256SUMS.txt` on the
release page, or verify its build attestation with the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify Thumbi-<version>-macos-arm64.dmg --repo flyweightsoft/thumbi
```

### Opening Thumbi on macOS for the first time

When you open a downloaded copy of Thumbi for the first time, macOS may say
that Thumbi *"can't be opened because Apple cannot check it for malicious software."* Don't worry,
nothing is wrong with your download.

**Why this happens:** Apple only skips that warning for apps signed with a paid Apple Developer
membership. Thumbi is a free, independent project and isn't signed by Apple yet. All of its code
is open right here for anyone to read, and you can always build it yourself instead.

**To open it (you only need to do this once):**

1. Move **Thumbi** to your **Applications** folder and try to open it once.
2. Open **System Settings › Privacy & Security**, scroll down, and click **Open Anyway** next to the message about Thumbi.
3. Confirm with **Open**. From then on, Thumbi opens like any other app.

If you prefer the Terminal, this does the same thing:

```sh
xattr -dr com.apple.quarantine /Applications/Thumbi.app
```

> 💡 **Help make this step disappear.** [Sponsorships](https://github.com/sponsors/flyweightsoft)
> will pay for an Apple Developer membership, so future versions open with no warning at all.

### Build from source

Prefer to build it yourself? `rust-toolchain.toml` pins the Rust version and
[rustup](https://rustup.rs) installs it on the first build.

#### macOS

You need the Xcode Command Line Tools.

```sh
git clone https://github.com/flyweightsoft/thumbi.git && cd thumbi
cargo run --release
```

For a standalone `Thumbi.app` with the SQL language servers and PostgreSQL client tools bundled:

```sh
scripts/bundle.sh            # → target/release/bundle/Thumbi.app
```

#### Windows

Install the Visual Studio Build Tools with the **Desktop development with C++** workload, [LLVM](https://github.com/llvm/llvm-project/releases) (for `clang`), CMake, Git and Rust. Then:

```sh
git clone https://github.com/flyweightsoft/thumbi.git && cd thumbi
cargo build --release          # → target\release\thumbi.exe
```

Backup and restore use the PostgreSQL client tools from `C:\Program Files\PostgreSQL\<version>\bin`, `PATH` or `THUMBI_PG_BIN`. To use the SQL language servers, point `THUMBI_PGLS` and `THUMBI_SQLS` at `postgres-language-server.exe` and `sqls.exe`.

#### Linux

You need a C/C++ compiler, CMake, Go (for the SQL language server), `pkg-config`, and GPUI's Wayland, font and Vulkan libraries.

```sh
# Arch
sudo pacman -S --needed base-devel clang cmake go git curl pkgconf wayland libxkbcommon-x11 fontconfig vulkan-icd-loader dbus gnome-keyring postgresql-libs
# Ubuntu 24.04
sudo apt install clang cmake golang-go git curl pkg-config libasound2-dev libdbus-1-dev libfontconfig-dev libwayland-dev libx11-xcb-dev libxkbcommon-x11-dev libvulkan-dev
# Fedora
sudo dnf install clang cmake golang git curl pkgconf-pkg-config alsa-lib-devel dbus-devel fontconfig-devel wayland-devel libxcb-devel libxkbcommon-x11-devel vulkan-loader-devel

git clone https://github.com/flyweightsoft/thumbi.git && cd thumbi
cargo run --release
```

`scripts/install-linux.sh` installs the binary, the SQL language servers and a desktop launcher under `~/.local`. Saved passwords go to your desktop's Secret Service (GNOME Keyring or a compatible KWallet). Pick the GPU under **Settings › General › Graphics Device**.

### Try it with sample data

The repo includes a Docker Compose file that starts PostgreSQL 17 with a seeded demo database: three schemas, views, functions and a 500,000-row `events` table.

```sh
docker compose up -d       # PostgreSQL on localhost:55432
```

In Thumbi, choose **File › Import › Connections from Docker Compose…** and pick this repo's `docker-compose.yml`.

### Run the tests

```sh
cargo test
```

Some integration tests need the Docker database above; the ones for other engines skip when their containers aren't running.

## Where your data lives

| What | Where |
| --- | --- |
| Connections, groups, workspaces, settings, history | macOS `~/Library/Application Support/thumbi/` · Windows `%APPDATA%\thumbi\` · Linux `~/.local/share/thumbi/` |
| Passwords and SSH passphrases | macOS Keychain, Windows Credential Manager or Linux Secret Service |

Set `THUMBI_DATA_DIR` to use another folder, for example a clean test profile.

## 💖 Sponsor Thumbi

Thumbi is made by one independent developer, and it's free for everyone. No ads, no account,
no telemetry, and no paid tier hiding the good parts. Sponsorship is what keeps it that way.

<div align="center">

<a href="https://github.com/sponsors/flyweightsoft"><img src="docs/sponsor-banner.svg" width="100%" alt="Love Thumbi? Help keep it free. Sponsor on GitHub"></a>

</div>

### For companies

If your team uses Thumbi every day, sponsoring is one of the best-value tools in your budget:

- **It pays for itself.** One app instead of five means fewer licences to buy and less context switching for every engineer.
- **You keep a tool your team relies on alive.** Sponsorship funds new features, fixes and support for the databases and platforms you use.
- **You help shape what comes next.** Sponsors' requests and bug reports get looked at first.
- **Your support is seen.** Company sponsors are thanked right here, with your logo, in front of every developer who visits.

### For individuals

Every sponsorship counts, from the price of a coffee a month to a one-time thank-you. It tells me
Thumbi is worth the late nights, and it goes straight back into making it better.

### Our sponsors

Sponsors are thanked with their logo **[at the top of this page](#thumbi)**, the first thing every visitor sees.
Every spot is open: yours could be the first. 🙏

### Other ways to help

Not able to sponsor right now? That's completely fine. Star the repo, tell a friend, report a
bug or share an idea. See [CONTRIBUTING.md](CONTRIBUTING.md). It all helps.

## Built with

[GPUI](https://github.com/zed-industries/zed) for the UI, [sqlx](https://github.com/launchbadge/sqlx) and a native driver per engine, [russh](https://github.com/warp-tech/russh) for SSH and SFTP, [alacritty_terminal](https://github.com/alacritty/alacritty) for the terminal, [kube-rs](https://github.com/kube-rs/kube) for Kubernetes, and [rust-s3](https://github.com/durch/rust-s3) for S3. A small patch to `accesskit_macos` lives in `vendor/` under its own license.

## License

[MIT](LICENSE). See also [NOTICE](NOTICE).
