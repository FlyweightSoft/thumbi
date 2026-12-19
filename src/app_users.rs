//! Tools ▸ User Management. Postgres: the server's roles (system `pg_*`
//! roles hidden), each as a form of its attributes. MySQL / MariaDB: the
//! accounts (`user@host`), each as a form of its login settings and its
//! global and per-database privileges (see `crate::mysql_users`).
//! MongoDB: the users of every database, each with its password and its
//! roles per database (see `crate::mongo_users`). New / Drop / Save for all.

use crate::ui::SheetIn as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::InputEvent;

use super::*;
use crate::mongo_users::{self, MongoUser};
use crate::mysql_users::{self, Account};

const SQL_ROLES: &str = "SELECT r.rolname AS name, r.rolsuper, r.rolinherit, r.rolcreaterole,
        r.rolcreatedb, r.rolcanlogin, r.rolreplication, r.rolbypassrls, r.rolconnlimit,
        to_char(r.rolvaliduntil, 'YYYY-MM-DD HH24:MI:SS') AS valid_until,
        COALESCE((SELECT string_agg(g.rolname, ', ' ORDER BY g.rolname)
            FROM pg_auth_members m JOIN pg_roles g ON g.oid = m.roleid
           WHERE m.member = r.oid), '') AS member_of
   FROM pg_roles r
  WHERE r.rolname !~ '^pg_'
  ORDER BY r.rolname";

/// One role's attributes as loaded / edited.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct RoleAttrs {
    pub name: String,
    pub superuser: bool,
    pub inherit: bool,
    pub create_role: bool,
    pub create_db: bool,
    pub login: bool,
    pub replication: bool,
    pub bypass_rls: bool,
    pub conn_limit: i64,
    pub valid_until: Option<String>,
    pub member_of: String,
}

impl RoleAttrs {
    fn from_json(v: &serde_json::Value) -> Self {
        let b = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        Self {
            name: s("name").unwrap_or_default(),
            superuser: b("rolsuper"),
            inherit: b("rolinherit"),
            create_role: b("rolcreaterole"),
            create_db: b("rolcreatedb"),
            login: b("rolcanlogin"),
            replication: b("rolreplication"),
            bypass_rls: b("rolbypassrls"),
            conn_limit: v.get("rolconnlimit").and_then(|x| x.as_i64()).unwrap_or(-1),
            valid_until: s("valid_until"),
            member_of: s("member_of").unwrap_or_default(),
        }
    }

    /// The attribute clause of CREATE / ALTER ROLE.
    fn options(&self) -> String {
        let f = |on: bool, yes: &str, no: &str| if on { yes.to_string() } else { no.to_string() };
        let mut out = vec![
            f(self.superuser, "SUPERUSER", "NOSUPERUSER"),
            f(self.inherit, "INHERIT", "NOINHERIT"),
            f(self.create_role, "CREATEROLE", "NOCREATEROLE"),
            f(self.create_db, "CREATEDB", "NOCREATEDB"),
            f(self.login, "LOGIN", "NOLOGIN"),
            f(self.replication, "REPLICATION", "NOREPLICATION"),
            f(self.bypass_rls, "BYPASSRLS", "NOBYPASSRLS"),
            format!("CONNECTION LIMIT {}", self.conn_limit),
        ];
        out.push(match &self.valid_until {
            Some(v) if !v.trim().is_empty() => {
                format!(
                    "VALID UNTIL {}",
                    crate::engine::Dialect::Postgres.literal(v.trim())
                )
            }
            _ => "VALID UNTIL 'infinity'".into(),
        });
        out.join(" ")
    }
}

pub(super) struct UserMgmt {
    pub roles: Vec<RoleAttrs>,
    /// Index into `roles`, or `None` for a role being created.
    pub selected: Option<usize>,
    pub creating: bool,
    pub draft: RoleAttrs,
    pub name_input: Entity<InputState>,
    pub password: Entity<InputState>,
    pub limit: Entity<InputState>,
    pub valid: Entity<InputState>,
    /// MySQL / MariaDB accounts (`None`: Postgres roles). `selected`,
    /// `creating`, `name_input`, `password` and `limit` serve both.
    pub my: Option<MyUsers>,
    /// MongoDB users (`None` unless the connection is MongoDB). `selected`,
    /// `creating`, `name_input` and `password` serve them too.
    pub mongo: Option<MongoUsers>,
    _subs: Vec<Subscription>,
}

pub(super) struct MongoUsers {
    pub users: Vec<MongoUser>,
    pub draft: MongoUser,
    /// The database a new user is created in.
    pub auth_db: Entity<InputState>,
    /// The server's databases, for the role scope menu.
    pub databases: Vec<String>,
    /// The database whose roles are shown.
    pub scope: String,
}

pub(super) struct MyUsers {
    pub accounts: Vec<Account>,
    pub draft: Account,
    pub host: Entity<InputState>,
    /// The server's databases, for the privilege scope menu.
    pub databases: Vec<String>,
    /// The privileges shown: `mysql_users::GLOBAL` or a database.
    pub scope: String,
    /// Which tab is open: the database privileges, else the global ones.
    pub by_database: bool,
}

impl ThumbiApp {
    pub(super) fn open_user_mgmt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pool.is_none() {
            return;
        }
        self.close_tool_panels();
        let engine = self.pool.as_ref().map(|p| p.engine());
        let mysql = matches!(
            engine,
            Some(crate::engine::Engine::MySql | crate::engine::Engine::MariaDb)
        );
        let mongo = engine == Some(crate::engine::Engine::MongoDb);
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name_input = input(
            if mysql || mongo {
                "user_name"
            } else {
                "role_name"
            },
            window,
            cx,
        );
        let password = input("Type a password", window, cx);
        let limit = input(
            if mysql {
                "0 (no limit)"
            } else {
                "-1 (no limit)"
            },
            window,
            cx,
        );
        let valid = input("never expires", window, cx);
        let my = mysql.then(|| MyUsers {
            accounts: Vec::new(),
            draft: Account::default(),
            host: input("% (any host)", window, cx),
            databases: Vec::new(),
            scope: mysql_users::GLOBAL.to_string(),
            by_database: false,
        });
        let mongo_users = mongo.then(|| MongoUsers {
            users: Vec::new(),
            draft: MongoUser::default(),
            auth_db: input("admin", window, cx),
            databases: Vec::new(),
            scope: mongo_users::ADMIN.to_string(),
        });
        let subs = vec![
            cx.subscribe(&limit, |this, i, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(u) = this.users.as_mut()
                {
                    u.draft.conn_limit = i.read(cx).value().trim().parse().unwrap_or(-1);
                }
            }),
            cx.subscribe(&valid, |this, i, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(u) = this.users.as_mut()
                {
                    let v = i.read(cx).value().trim().to_string();
                    u.draft.valid_until = (!v.is_empty()).then_some(v);
                }
            }),
        ];
        self.users = Some(UserMgmt {
            roles: Vec::new(),
            selected: None,
            creating: false,
            draft: RoleAttrs::default(),
            name_input,
            password,
            limit,
            valid,
            my,
            mongo: mongo_users,
            _subs: subs,
        });
        if mysql {
            self.load_mysql_users(Vec::new(), window, cx);
        } else if mongo {
            self.load_mongo_users(Vec::new(), window, cx);
        } else {
            self.load_roles(None, window, cx);
        }
    }

    fn is_mysql_users(&self) -> bool {
        self.users.as_ref().is_some_and(|u| u.my.is_some())
    }

    fn is_mongo_users(&self) -> bool {
        self.users.as_ref().is_some_and(|u| u.mongo.is_some())
    }

    fn new_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_mysql_users() {
            self.new_mysql_user(window, cx)
        } else if self.is_mongo_users() {
            self.new_mongo_user(window, cx)
        } else {
            self.new_role(window, cx)
        }
    }

    fn save_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_mysql_users() {
            self.save_mysql_user(window, cx)
        } else if self.is_mongo_users() {
            self.save_mongo_user(window, cx)
        } else {
            self.save_role(window, cx)
        }
    }

    fn drop_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_mysql_users() {
            self.drop_mysql_user(window, cx)
        } else if self.is_mongo_users() {
            self.drop_mongo_user(window, cx)
        } else {
            self.drop_role(window, cx)
        }
    }

    /// Put the form back to what the server has (or leave a new user).
    fn discard_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.users.as_ref() else { return };
        let ix = if u.creating {
            0
        } else {
            u.selected.unwrap_or(0)
        };
        if self.is_mysql_users() {
            self.select_mysql_user(ix, window, cx)
        } else if self.is_mongo_users() {
            self.select_mongo_user(ix, window, cx)
        } else {
            self.select_role(ix, window, cx)
        }
    }

    /// Read the users from the server again.
    fn reload_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_mysql_users() {
            let keep = self
                .users
                .as_ref()
                .and_then(|u| u.my.as_ref().zip(u.selected))
                .and_then(|(my, i)| my.accounts.get(i))
                .map(|a| (a.user.clone(), a.host.clone()));
            self.load_mysql_users(keep.into_iter().collect(), window, cx)
        } else if self.is_mongo_users() {
            self.load_mongo_users(Vec::new(), window, cx)
        } else {
            self.load_roles(None, window, cx)
        }
    }

    /// MySQL: how many statements Save would run for the form as it stands.
    fn mysql_pending(&self, cx: &App) -> usize {
        let Some(u) = &self.users else { return 0 };
        let Some(my) = &u.my else { return 0 };
        let orig = if u.creating {
            None
        } else {
            match u.selected.and_then(|i| my.accounts.get(i)) {
                Some(o) => Some(o),
                None => return 0,
            }
        };
        let host = my.host.read(cx).value().trim().to_string();
        let draft = Account {
            user: u.name_input.read(cx).value().trim().to_string(),
            host: if host.is_empty() { "%".into() } else { host },
            max_connections: u.limit.read(cx).value().trim().parse().unwrap_or(0),
            ..my.draft.clone()
        };
        mysql_users::save_statements(orig, &draft, &u.password.read(cx).value()).len()
    }

    // ---- MongoDB ----

    /// Load every user and select the first of `select` (user, database)
    /// that exists, else the first user.
    fn load_mongo_users(
        &mut self,
        select: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let loaded = async {
                let reply = db::run_query_rows(&pool, mongo_users::LIST_COMMAND, 1).await?;
                let databases = db::fetch_databases(&pool).await.unwrap_or_default();
                let users = reply
                    .first()
                    .map(mongo_users::users_from)
                    .unwrap_or_default();
                Ok::<_, String>((users, databases))
            }
            .await;
            let _ = this.update_main(cx, |this, window, cx| {
                match loaded {
                    Ok((users, databases)) => {
                        let ix = select
                            .iter()
                            .find_map(|(user, db)| {
                                users.iter().position(|u| u.user == *user && u.db == *db)
                            })
                            .or(if users.is_empty() { None } else { Some(0) });
                        if let Some(m) = this.users.as_mut().and_then(|u| u.mongo.as_mut()) {
                            m.users = users;
                            m.databases = databases;
                        }
                        if let Some(ix) = ix {
                            this.select_mongo_user(ix, window, cx);
                        }
                    }
                    Err(e) => this.toast(false, format!("Users: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fill_mongo_form(
        &mut self,
        m: MongoUser,
        creating: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(u) = self.users.as_mut() else { return };
        let Some(auth_db) = u.mongo.as_ref().map(|m| m.auth_db.clone()) else {
            return;
        };
        u.creating = creating;
        let (name, pw) = (u.name_input.clone(), u.password.clone());
        name.update(cx, |st, cx| st.set_value(m.user.clone(), window, cx));
        auth_db.update(cx, |st, cx| st.set_value(m.db.clone(), window, cx));
        pw.update(cx, |st, cx| st.set_value("", window, cx));
        if let Some(state) = self.users.as_mut().and_then(|u| u.mongo.as_mut()) {
            state.scope = m.first_scope();
            state.draft = m;
        }
        cx.notify();
    }

    fn select_mongo_user(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.users.as_mut() else { return };
        let Some(m) = u.mongo.as_ref().and_then(|m| m.users.get(ix).cloned()) else {
            return;
        };
        u.selected = Some(ix);
        self.fill_mongo_form(m, false, window, cx);
    }

    fn new_mongo_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = MongoUser {
            user: "new_user".into(),
            db: mongo_users::ADMIN.into(),
            ..Default::default()
        };
        if let Some(u) = self.users.as_mut() {
            u.selected = None;
        }
        self.fill_mongo_form(m, true, window, cx);
    }

    /// The form as commands (createUser, or updateUser for the password and
    /// revoke / grant for the roles), run one by one; a failure stops there
    /// and the list reloads if anything was applied.
    fn save_mongo_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let Some(state) = u.mongo.as_ref() else {
            return;
        };
        let orig = if u.creating {
            None
        } else {
            match u.selected.and_then(|i| state.users.get(i)) {
                Some(o) => Some(o.clone()),
                None => return,
            }
        };
        // Name and database only count for a new user.
        let draft = match &orig {
            Some(o) => MongoUser {
                user: o.user.clone(),
                db: o.db.clone(),
                ..state.draft.clone()
            },
            None => MongoUser {
                user: u.name_input.read(cx).value().trim().to_string(),
                db: state.auth_db.read(cx).value().trim().to_string(),
                ..state.draft.clone()
            },
        };
        let password = u.password.read(cx).value().to_string();
        let cmds = match mongo_users::save_commands(orig.as_ref(), &draft, &password) {
            Ok(c) => c,
            Err(e) => {
                self.toast(false, e);
                cx.notify();
                return;
            }
        };
        if cmds.is_empty() {
            self.toast(true, "Nothing to save");
            cx.notify();
            return;
        }
        let label = format!("{} ({})", draft.user, draft.db);
        let reselect = vec![(draft.user.clone(), draft.db.clone())];
        let creating = u.creating;
        cx.spawn_in(window, async move |this, cx| {
            let mut applied = 0;
            let mut failed = None;
            for cmd in &cmds {
                match db::run_exec(&pool, cmd).await {
                    Ok(_) => applied += 1,
                    Err(e) => {
                        failed = Some(crate::console::redact_secrets(&e));
                        break;
                    }
                }
            }
            let _ = this.update_main(cx, |this, window, cx| {
                match failed {
                    None => {
                        let verb = if creating { "Created" } else { "Saved" };
                        this.toast(true, format!("{verb} user {label}"));
                        this.load_mongo_users(reselect, window, cx);
                    }
                    Some(e) if applied == 0 => {
                        this.toast(false, format!("User not saved: {e}"));
                    }
                    Some(e) => {
                        this.toast(
                            false,
                            format!(
                                "User {label} partly saved ({applied} of {} changes): {e}",
                                cmds.len()
                            ),
                        );
                        this.load_mongo_users(reselect, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_mongo_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let Some(m) = u
            .mongo
            .as_ref()
            .and_then(|state| u.selected.and_then(|i| state.users.get(i)))
            .cloned()
        else {
            return;
        };
        let label = format!("{} ({})", m.user, m.db);
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Drop user “{label}”?"),
            Some("It can no longer log in; its roles go with it."),
            "Drop",
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if !answer.await {
                return;
            }
            let r = db::run_exec(&pool, &mongo_users::drop_command(&m)).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match r {
                    Ok(_) => {
                        this.toast(true, format!("Dropped user {label}"));
                        this.load_mongo_users(Vec::new(), window, cx);
                    }
                    Err(e) => this.toast(false, format!("Drop user {label}: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- MySQL / MariaDB ----

    /// Load the accounts and select the first of `select` (user, host) that
    /// exists, else the first account.
    fn load_mysql_users(
        &mut self,
        select: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let loaded = async {
                let users = db::run_query_rows(&pool, "SELECT * FROM mysql.user", 10_000).await?;
                let grants = db::run_query_rows(&pool, "SELECT * FROM mysql.db", 100_000).await?;
                let databases = db::fetch_databases(&pool).await.unwrap_or_default();
                Ok::<_, String>((mysql_users::accounts_from(&users, &grants), databases))
            }
            .await;
            let _ = this.update_main(cx, |this, window, cx| {
                match loaded {
                    Ok((accounts, databases)) => {
                        let ix = select
                            .iter()
                            .find_map(|(user, host)| {
                                accounts
                                    .iter()
                                    .position(|a| a.user == *user && a.host == *host)
                            })
                            .or(if accounts.is_empty() { None } else { Some(0) });
                        if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                            my.accounts = accounts;
                            my.databases = databases;
                        }
                        if let Some(ix) = ix {
                            this.select_mysql_user(ix, window, cx);
                        }
                    }
                    Err(e) => this.toast(false, format!("Users: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fill_mysql_form(
        &mut self,
        a: Account,
        creating: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(u) = self.users.as_mut() else { return };
        let Some(host) = u.my.as_ref().map(|m| m.host.clone()) else {
            return;
        };
        u.creating = creating;
        let (name, pw, limit) = (u.name_input.clone(), u.password.clone(), u.limit.clone());
        name.update(cx, |st, cx| st.set_value(a.user.clone(), window, cx));
        host.update(cx, |st, cx| st.set_value(a.host.clone(), window, cx));
        pw.update(cx, |st, cx| st.set_value("", window, cx));
        limit.update(cx, |st, cx| {
            st.set_value(a.max_connections.to_string(), window, cx)
        });
        // (The open tab and database stay, to compare one user with the next.)
        if let Some(my) = self.users.as_mut().and_then(|u| u.my.as_mut()) {
            my.draft = a;
        }
        cx.notify();
    }

    fn select_mysql_user(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.users.as_mut() else { return };
        let Some(a) = u.my.as_ref().and_then(|m| m.accounts.get(ix).cloned()) else {
            return;
        };
        u.selected = Some(ix);
        self.fill_mysql_form(a, false, window, cx);
    }

    fn new_mysql_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let a = Account {
            user: "new_user".into(),
            host: "%".into(),
            ..Default::default()
        };
        if let Some(u) = self.users.as_mut() {
            u.selected = None;
        }
        self.fill_mysql_form(a, true, window, cx);
    }

    /// The form as statements (CREATE / RENAME / ALTER USER, GRANT, REVOKE),
    /// run one by one: MySQL commits each on its own, so a failure stops
    /// there and the list reloads to show what was applied.
    fn save_mysql_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let Some(my) = u.my.as_ref() else { return };
        let user = u.name_input.read(cx).value().trim().to_string();
        if user.is_empty() {
            self.toast(false, "Name the user first");
            cx.notify();
            return;
        }
        let host = my.host.read(cx).value().trim().to_string();
        let host = if host.is_empty() {
            "%".to_string()
        } else {
            host
        };
        let password = u.password.read(cx).value().to_string();
        let limit = u.limit.read(cx).value().trim().to_string();
        let max_connections = match limit.parse::<i64>() {
            _ if limit.is_empty() => 0,
            Ok(n) if n >= 0 => n,
            _ => {
                self.toast(
                    false,
                    "Max connections must be a whole number (0 = no limit).",
                );
                cx.notify();
                return;
            }
        };
        let orig = if u.creating {
            None
        } else {
            match u.selected.and_then(|i| my.accounts.get(i)) {
                Some(o) => Some(o.clone()),
                None => return,
            }
        };
        let draft = Account {
            user,
            host,
            max_connections,
            ..my.draft.clone()
        };
        let stmts = mysql_users::save_statements(orig.as_ref(), &draft, &password);
        if stmts.is_empty() {
            self.toast(true, "Nothing to save");
            cx.notify();
            return;
        }
        let label = draft.label();
        let mut reselect = vec![(draft.user.clone(), draft.host.clone())];
        reselect.extend(orig.map(|o| (o.user, o.host)));
        let creating = u.creating;
        cx.spawn_in(window, async move |this, cx| {
            let mut applied = 0;
            let mut failed = None;
            for sql in &stmts {
                match db::run_exec(&pool, sql).await {
                    Ok(_) => applied += 1,
                    Err(e) => {
                        failed = Some(crate::console::redact_secrets(&e));
                        break;
                    }
                }
            }
            let _ = this.update_main(cx, |this, window, cx| {
                match failed {
                    None => {
                        let verb = if creating { "Created" } else { "Saved" };
                        this.toast(true, format!("{verb} user {label}"));
                        this.load_mysql_users(reselect, window, cx);
                    }
                    // Nothing applied: keep the form as typed.
                    Some(e) if applied == 0 => {
                        this.toast(false, format!("User not saved: {e}"));
                    }
                    Some(e) => {
                        this.toast(
                            false,
                            format!(
                                "User {label} partly saved ({applied} of {} changes): {e}",
                                stmts.len()
                            ),
                        );
                        this.load_mysql_users(reselect, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_mysql_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let Some(a) =
            u.my.as_ref()
                .and_then(|m| u.selected.and_then(|i| m.accounts.get(i)))
                .cloned()
        else {
            return;
        };
        let label = a.label();
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Drop user “{label}”?"),
            Some(
                "Its privileges go with it. Views and routines it defined keep it as their definer.",
            ),
            "Drop",
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if !answer.await {
                return;
            }
            let r = db::run_exec(&pool, &mysql_users::drop_statement(&a)).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match r {
                    Ok(_) => {
                        this.toast(true, format!("Dropped user {label}"));
                        this.load_mysql_users(Vec::new(), window, cx);
                    }
                    Err(e) => this.toast(false, format!("Drop user {label}: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- Postgres ----

    fn load_roles(&mut self, select: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let rows = db::run_query_rows(&pool, SQL_ROLES, 5_000).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match rows {
                    Ok(rows) => {
                        let roles: Vec<RoleAttrs> = rows.iter().map(RoleAttrs::from_json).collect();
                        let ix = select
                            .and_then(|n| roles.iter().position(|r| r.name == n))
                            .or(if roles.is_empty() { None } else { Some(0) });
                        if let Some(u) = this.users.as_mut() {
                            u.roles = roles;
                        }
                        if let Some(ix) = ix {
                            this.select_role(ix, window, cx);
                        }
                    }
                    Err(e) => this.toast(false, format!("Roles: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fill_role_form(
        &mut self,
        r: RoleAttrs,
        creating: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(u) = self.users.as_mut() else { return };
        u.creating = creating;
        let (name, pw, limit, valid) = (
            u.name_input.clone(),
            u.password.clone(),
            u.limit.clone(),
            u.valid.clone(),
        );
        name.update(cx, |st, cx| st.set_value(r.name.clone(), window, cx));
        pw.update(cx, |st, cx| st.set_value("", window, cx));
        limit.update(cx, |st, cx| {
            st.set_value(r.conn_limit.to_string(), window, cx)
        });
        valid.update(cx, |st, cx| {
            st.set_value(r.valid_until.clone().unwrap_or_default(), window, cx)
        });
        if let Some(u) = self.users.as_mut() {
            u.draft = r;
        }
        cx.notify();
    }

    fn select_role(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.users.as_ref().and_then(|u| u.roles.get(ix).cloned()) else {
            return;
        };
        if let Some(u) = self.users.as_mut() {
            u.selected = Some(ix);
        }
        self.fill_role_form(r, false, window, cx);
    }

    fn new_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = RoleAttrs {
            name: "new_role".into(),
            login: true,
            inherit: true,
            conn_limit: -1,
            ..Default::default()
        };
        if let Some(u) = self.users.as_mut() {
            u.selected = None;
        }
        self.fill_role_form(r, true, window, cx);
    }

    /// CREATE ROLE / ALTER ROLE (+ RENAME, PASSWORD) for the form.
    fn save_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let name = u.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.toast(false, "Name the role first");
            cx.notify();
            return;
        }
        let password = u.password.read(cx).value().to_string();
        let q = |n: &str| pool.quote(n);
        let mut stmts = Vec::new();
        let opts = u.draft.options();
        let pw = (!password.is_empty())
            .then(|| format!(" PASSWORD {}", pool.dialect().literal(&password)));
        if u.creating {
            stmts.push(Stmt::plain(format!(
                "CREATE ROLE {} {opts}{}",
                q(&name),
                pw.unwrap_or_default()
            )));
        } else {
            let Some(orig) = u.selected.and_then(|i| u.roles.get(i)) else {
                return;
            };
            if orig.name != name {
                stmts.push(Stmt::plain(format!(
                    "ALTER ROLE {} RENAME TO {}",
                    q(&orig.name),
                    q(&name)
                )));
            }
            stmts.push(Stmt::plain(format!(
                "ALTER ROLE {} {opts}{}",
                q(&name),
                pw.unwrap_or_default()
            )));
        }
        cx.spawn_in(window, async move |this, cx| {
            let r = db::execute_batch(&pool, stmts).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match r {
                    Ok(_) => {
                        this.toast(true, format!("Saved role {name}"));
                        this.load_roles(Some(name), window, cx);
                    }
                    Err(e) => this.toast(
                        false,
                        format!("Role not saved: {}", crate::console::redact_secrets(&e)),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(u)) = (self.pool.clone(), self.users.as_ref()) else {
            return;
        };
        let Some(name) = u
            .selected
            .and_then(|i| u.roles.get(i))
            .map(|r| r.name.clone())
        else {
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Drop role “{name}”?"),
            Some("Objects it owns must be reassigned or dropped first."),
            "Drop",
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if !answer.await {
                return;
            }
            let r = db::run_exec(&pool, &format!("DROP ROLE {}", pool.quote(&name))).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match r {
                    Ok(_) => {
                        this.toast(true, format!("Dropped role {name}"));
                        this.load_roles(None, window, cx);
                    }
                    Err(e) => this.toast(false, format!("Drop role {name}: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_user_mgmt(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(u) = &self.users else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (border, muted, warning) = (t.border, t.muted_foreground, t.warning);
        let tint = self.tint();
        let mysql = u.my.is_some();
        let mongo = u.mongo.is_some();
        // What Save would do, said in the footer (MySQL can tell before saving).
        let pending = if mysql { self.mysql_pending(cx) } else { 0 };
        let status: SharedString = match (u.creating, pending) {
            (true, _) if mysql || mongo => {
                "A new user. Nothing is created until you press Create User.".into()
            }
            (true, _) => "A new role. Nothing is created until you press Create Role.".into(),
            (_, 0) if mysql => "No changes to save.".into(),
            (_, 0) => "Changes apply when you press Save Changes.".into(),
            (_, 1) => "1 change not saved yet.".into(),
            (_, n) => format!("{n} changes not saved yet.").into(),
        };
        let (list, form) = match (&u.my, &u.mongo) {
            (Some(my), _) => self.mysql_panes(u, my, cx),
            (_, Some(m)) => self.mongo_panes(u, m, cx),
            _ => self.role_panes(u, cx),
        };
        crate::ui::sheet_backdrop(cx)
            .id("users-backdrop")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.users = None;
                    cx.notify();
                }),
            )
            .child(
                crate::ui::sheet_card(cx)
                    .id("users-card")
                    // MySQL: room for three columns of privileges.
                    .w(px(if mysql || mongo { 900. } else { 760. }))
                    .h(px(if mysql {
                        680.
                    } else if mongo {
                        520.
                    } else {
                        460.
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        crate::ui::sheet_header(
                            crate::ui::icon_tile(IconName::User, None, cx),
                            "User Management",
                            if mysql || mongo {
                                "Who can sign in to this server, and what each user may do."
                            } else {
                                "The server's roles: who can sign in, and what each may do."
                            },
                            tint,
                            cx,
                        )
                        .child(
                            crate::ui::close_button("role-close").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.users = None;
                                    cx.notify();
                                },
                            )),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            // The users, with + and − under them.
                            .child(
                                div()
                                    .flex_none()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(div().flex_1().min_h_0().child(list))
                                    .child(
                                        div()
                                            .flex_none()
                                            .h(px(36.))
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .border_t_1()
                                            .border_r_1()
                                            .border_color(border)
                                            .child(
                                                Button::new("role-new")
                                                    .icon(Icon::new(IconName::Plus).size(px(14.)))
                                                    .small()
                                                    .ghost()
                                                    .tooltip(if mysql || mongo {
                                                        "New user"
                                                    } else {
                                                        "New role"
                                                    })
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.new_account(window, cx)
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("role-drop")
                                                    .icon(Icon::new(IconName::Minus).size(px(14.)))
                                                    .small()
                                                    .ghost()
                                                    .tooltip(if mysql || mongo {
                                                        "Drop the selected user…"
                                                    } else {
                                                        "Drop the selected role…"
                                                    })
                                                    .disabled(u.creating || u.selected.is_none())
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.drop_account(window, cx)
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .child(form),
                    )
                    .child(
                        crate::ui::footer(
                            div()
                                .truncate()
                                .text_color(if pending > 0 { warning } else { muted })
                                .child(status),
                            cx,
                        )
                        .child(
                            Button::new("role-reload")
                                .label("Reload")
                                .footer()
                                .outline()
                                .tooltip("Read the users from the server again")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reload_accounts(window, cx)
                                })),
                        )
                        .child(
                            Button::new("role-discard")
                                .label("Discard")
                                .footer()
                                .outline()
                                .disabled(mysql && pending == 0 && !u.creating)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.discard_account(window, cx)
                                })),
                        )
                        .child(
                            Button::new("role-save")
                                .label(match (u.creating, mysql || mongo) {
                                    (true, true) => "Create User",
                                    (true, false) => "Create Role",
                                    _ => "Save Changes",
                                })
                                .footer()
                                .primary()
                                .disabled(mysql && pending == 0)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.save_account(window, cx)
                                    }),
                                ),
                        ),
                    ),
            )
            .sheet_in("users-backdrop-in")
            .into_any_element()
    }
    /// Postgres: the role list and the selected role's form.
    fn role_panes(&self, u: &UserMgmt, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let t = cx.theme();
        let (border, fg, muted) = (t.border, t.foreground, t.muted_foreground);
        let d = u.draft.clone();
        let flag =
            |id: &'static str, label: &'static str, on: bool, set: fn(&mut RoleAttrs, bool)| {
                Checkbox::new(id)
                    .label(label)
                    .checked(on)
                    .on_click(cx.listener(move |this, v: &bool, _, cx| {
                        if let Some(u) = this.users.as_mut() {
                            set(&mut u.draft, *v);
                        }
                        cx.notify();
                    }))
            };
        // A field as in the MySQL pane: its name above, the box under it.
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(crate::ui::caption_in(label, muted))
                .child(Input::new(input))
        };
        let list = div()
            .id("roles-list")
            .w(px(220.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(border)
            .py_2()
            .children(u.roles.iter().enumerate().map(|(i, r)| {
                let on = u.selected == Some(i) && !u.creating;
                div()
                    .id(("role-row", i))
                    .mx_2()
                    .px_2()
                    .h(px(crate::settings::row_h()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(crate::theme::RADIUS_SM)
                    .text_size(px(crate::settings::ui_text()))
                    .text_color(fg)
                    .when(on, |d| d.bg(muted.opacity(0.18)))
                    .hover(|d| d.bg(muted.opacity(0.1)))
                    .child(Icon::new(IconName::User).size(px(13.)).text_color(muted))
                    .child(div().flex_1().truncate().child(r.name.clone()))
                    .when(r.superuser, |d| {
                        d.child(div().text_caption().text_color(muted).child("super"))
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select_role(i, window, cx)),
                    )
            }));
        let form = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            // Two to a row, as in the MySQL pane.
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field("Role name", &u.name_input))
                    .child(field("Password", &u.password)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field("Max connections", &u.limit))
                    .child(field("Valid until", &u.valid)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_2()
                    .pt_1()
                    .child(flag("r-login", "Can log in", d.login, |r, v| r.login = v))
                    .child(flag("r-super", "Superuser", d.superuser, |r, v| {
                        r.superuser = v
                    }))
                    .child(flag(
                        "r-createdb",
                        "Create databases",
                        d.create_db,
                        |r, v| r.create_db = v,
                    ))
                    .child(flag(
                        "r-createrole",
                        "Create roles",
                        d.create_role,
                        |r, v| r.create_role = v,
                    ))
                    .child(flag(
                        "r-inherit",
                        "Inherit privileges",
                        d.inherit,
                        |r, v| r.inherit = v,
                    ))
                    .child(flag("r-repl", "Replication", d.replication, |r, v| {
                        r.replication = v
                    }))
                    .child(flag("r-rls", "Bypass RLS", d.bypass_rls, |r, v| {
                        r.bypass_rls = v
                    })),
            )
            .when(!d.member_of.is_empty(), |f| {
                f.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(crate::ui::caption_in("Member of", muted))
                        .child(div().text_sm().text_color(fg).child(d.member_of.clone())),
                )
            });
        (list.into_any_element(), form.into_any_element())
    }

    /// MongoDB: the user list and the selected user's form: name and
    /// database (fixed once created), password, then its roles on one
    /// database as checkboxes.
    fn mongo_panes(
        &self,
        u: &UserMgmt,
        m: &MongoUsers,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let t = cx.theme();
        let (border, fg, muted) = (t.border, t.foreground, t.muted_foreground);
        // A field as in the MySQL pane: its name above, the box under it.
        let field = |label: &'static str, input: &Entity<InputState>, enabled: bool| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(crate::ui::caption_in(label, muted))
                .child(Input::new(input).disabled(!enabled))
        };
        let list =
            div()
                .id("roles-list")
                .w(px(220.))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .border_r_1()
                .border_color(border)
                .py_2()
                .children(m.users.iter().enumerate().map(|(i, user)| {
                    let on = u.selected == Some(i) && !u.creating;
                    div()
                        .id(("role-row", i))
                        .mx_2()
                        .px_2()
                        .h(px(crate::settings::row_h()))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(crate::theme::RADIUS_SM)
                        .text_size(px(crate::settings::ui_text()))
                        .text_color(fg)
                        .when(on, |d| d.bg(muted.opacity(0.18)))
                        .hover(|d| d.bg(muted.opacity(0.1)))
                        .child(Icon::new(IconName::User).size(px(13.)).text_color(muted))
                        .child(div().flex_1().truncate().child(user.user.clone()))
                        .child(
                            div()
                                .text_caption()
                                .text_color(muted)
                                .child(user.db.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_mongo_user(i, window, cx)
                        }))
                }));
        let d = &m.draft;
        let scope = m.scope.clone();
        // admin first (its roles reach every database), then the rest, with
        // how many roles the user holds on each.
        let mut names: Vec<String> = d
            .roles
            .keys()
            .cloned()
            .chain(m.databases.iter().cloned())
            .chain([d.db.clone()])
            .filter(|n| !n.is_empty() && n != mongo_users::ADMIN)
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let scopes: Vec<(String, String)> = std::iter::once(mongo_users::ADMIN.to_string())
            .chain(names)
            .map(|n| {
                let base = if n == mongo_users::ADMIN {
                    "admin (cluster-wide roles)".to_string()
                } else {
                    n.clone()
                };
                let label = match d.count(&n) {
                    0 => base,
                    c => format!("{base}  ({c})"),
                };
                (n, label)
            })
            .collect();
        let (view, current) = (cx.entity(), scope.clone());
        let scope_menu = Button::new("mg-scope")
            .label(scope.clone())
            .small()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (i, (name, label)) in scopes.iter().enumerate() {
                    let (v, name) = (view.clone(), name.clone());
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(current == name)
                            .on_click(move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    if let Some(m) =
                                        this.users.as_mut().and_then(|u| u.mongo.as_mut())
                                    {
                                        m.scope = name.clone();
                                    }
                                    cx.notify();
                                });
                            }),
                    );
                    if i == 0 && scopes.len() > 1 {
                        menu = menu.separator();
                    }
                }
                menu
            });
        let roles = div().flex().flex_wrap().gap_y_1p5().children(
            mongo_users::roles_for(&scope, d).into_iter().map(|role| {
                let (s, r) = (scope.clone(), role.clone());
                div().w(px(205.)).child(
                    Checkbox::new(SharedString::from(format!("mg-role-{role}")))
                        .label(role.clone())
                        .checked(d.has(&scope, &role))
                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                            if let Some(m) = this.users.as_mut().and_then(|u| u.mongo.as_mut()) {
                                m.draft.set(&s, &r, *v);
                            }
                            cx.notify();
                        })),
                )
            }),
        );
        let form = div()
            .id("mg-form")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            // Two to a row, as in the MySQL pane.
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field("User name", &u.name_input, u.creating))
                    .child(field("Database", &m.auth_db, u.creating)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field(
                        if u.creating {
                            "Password"
                        } else {
                            "New password"
                        },
                        &u.password,
                        true,
                    ))
                    .child(div().flex_1()),
            )
            .when(!d.mechanisms.is_empty(), |f| {
                f.child(
                    div()
                        .text_caption()
                        .text_color(muted)
                        .child(d.mechanisms.join(", ")),
                )
            })
            .child(div().h(px(1.)).bg(border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().text_color(muted).child("Roles on"))
                    .child(scope_menu),
            )
            .child(roles);
        (list.into_any_element(), form.into_any_element())
    }

    /// MySQL / MariaDB: the account list and the selected account's form:
    /// login settings, then the privileges of one scope (global or a
    /// database) as checkboxes.
    fn mysql_panes(
        &self,
        u: &UserMgmt,
        my: &MyUsers,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let t = cx.theme();
        let (border, fg, muted) = (t.border, t.foreground, t.muted_foreground);
        let caption = move |text: &'static str| crate::ui::caption_in(text, muted);
        // A field: its name above, one line under it saying what to type.
        let field = |label: &'static str, input: &Entity<InputState>, hint: &'static str| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(caption(label))
                .child(Input::new(input))
                .child(div().text_size(zrem(11.)).text_color(muted).child(hint))
        };
        let list =
            div()
                .id("roles-list")
                .w(px(220.))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .border_r_1()
                .border_color(border)
                .py_2()
                .child(
                    div()
                        .px_4()
                        .pb_1()
                        .child(caption(if my.accounts.len() == 1 {
                            "1 USER"
                        } else {
                            "USERS"
                        })),
                )
                // The user being made, until it is created.
                .when(u.creating, |d| {
                    d.child(
                        div()
                            .mx_2()
                            .px_2()
                            .h(px(crate::settings::row_h()))
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_size(px(crate::settings::ui_text()))
                            .text_color(fg)
                            .bg(crate::theme::selection(t))
                            .child(Icon::new(IconName::Plus).size(px(13.)).text_color(muted))
                            .child(div().flex_1().truncate().child("New user"))
                            .child(div().text_caption().text_color(muted).child("not saved")),
                    )
                })
                .children(my.accounts.iter().enumerate().map(|(i, a)| {
                    let on = u.selected == Some(i) && !u.creating;
                    div()
                        .id(("role-row", i))
                        .mx_2()
                        .px_2()
                        .h(px(crate::settings::row_h()))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(crate::theme::RADIUS_SM)
                        .text_size(px(crate::settings::ui_text()))
                        .text_color(fg)
                        .when(on, |d| d.bg(crate::theme::selection(t)))
                        .when(!on, |d| d.hover(|d| d.bg(muted.opacity(0.1))))
                        .child(Icon::new(IconName::User).size(px(13.)).text_color(muted))
                        .child(div().flex_1().truncate().child(a.label()))
                        .when(a.locked, |d| {
                            d.child(div().text_caption().text_color(muted).child("locked"))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_mysql_user(i, window, cx)
                        }))
                }));
        let d = &my.draft;
        let scope = my.scope.clone();
        let was_expired = !u.creating
            && u.selected
                .and_then(|i| my.accounts.get(i))
                .is_some_and(|a| a.expired);
        let flags = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_4()
            .gap_y_2()
            .child(
                Checkbox::new("mu-locked")
                    .label("Account locked")
                    .checked(d.locked)
                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                        if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                            my.draft.locked = *v;
                        }
                        cx.notify();
                    })),
            )
            .child(
                // Expiring is one-way: only a new password clears it.
                Checkbox::new("mu-expired")
                    .label(if was_expired {
                        "Password expired (set a new one to clear)"
                    } else {
                        "Expire password (change at next login)"
                    })
                    .checked(d.expired)
                    .disabled(was_expired)
                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                        if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                            my.draft.expired = *v;
                        }
                        cx.notify();
                    })),
            )
            .when(!d.plugin.is_empty(), |f| {
                f.child(
                    div()
                        .text_caption()
                        .text_color(muted)
                        .child(format!("Signs in with {}", d.plugin)),
                )
            });
        // Two tabs, as TablePlus has them: what the user may do everywhere,
        // and what it may do in one database.
        let by_db = my.by_database;
        // Every database by name (a row never moves as boxes are ticked).
        let mut names: Vec<String> = d
            .grants
            .keys()
            .filter(|k| !k.is_empty())
            .cloned()
            .chain(my.databases.iter().cloned())
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let granted_dbs = names.iter().filter(|n| d.count(n) > 0).count();
        // The tab opens on a database the user has privileges in, if any.
        let first_db = names
            .iter()
            .find(|n| d.count(n) > 0)
            .or(names.first())
            .cloned()
            .unwrap_or_default();
        let sel_bg = crate::theme::selection(t);
        let tab = |id: &'static str, label: String, on: bool, to_db: bool| {
            let first_db = first_db.clone();
            crate::ui::segment(id, label, on, cx).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                    my.by_database = to_db;
                    my.scope = if to_db {
                        first_db.clone()
                    } else {
                        mysql_users::GLOBAL.to_string()
                    };
                }
                cx.notify();
            }))
        };
        let tabs = crate::ui::segmented(cx)
            .child(tab(
                "mu-tab-global",
                match d.count(mysql_users::GLOBAL) {
                    0 => "Global Privileges".to_string(),
                    n => format!("Global Privileges · {n}"),
                },
                !by_db,
                false,
            ))
            .child(tab(
                "mu-tab-db",
                match granted_dbs {
                    0 => "Database Privileges".to_string(),
                    1 => "Database Privileges · 1 database".to_string(),
                    n => format!("Database Privileges · {n} databases"),
                },
                by_db,
                true,
            ));
        let all = |id: &'static str, label: &'static str, on: bool| {
            Button::new(id)
                .label(label)
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                        let s = my.scope.clone();
                        my.draft.set_all(&s, on);
                    }
                    cx.notify();
                }))
        };
        // The scope's privileges under plain headings.
        let col = if by_db { 216. } else { 205. };
        let mut privileges = div().flex_1().min_w_0().flex().flex_col().gap_2();
        for (heading, list) in mysql_users::groups(&scope) {
            privileges = privileges.child(caption(heading)).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_y_1p5()
                    .pb_2()
                    .children(list.into_iter().map(|p| {
                        let s = scope.clone();
                        div().w(px(col)).child(
                            Checkbox::new(SharedString::from(format!("mu-priv-{p}")))
                                .label(p)
                                .checked(d.has(&scope, p))
                                .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                    if let Some(my) =
                                        this.users.as_mut().and_then(|u| u.my.as_mut())
                                    {
                                        my.draft.set(&s, p, *v);
                                    }
                                    cx.notify();
                                })),
                        )
                    })),
            );
        }
        let explain = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(muted)
                    .child(if !by_db {
                        "These apply to every database on the server.".to_string()
                    } else if scope.is_empty() {
                        "This server has no databases to give privileges in.".to_string()
                    } else {
                        format!(
                            "These apply only inside “{scope}”. Pick another database on the left."
                        )
                    }),
            )
            .when(!by_db || !scope.is_empty(), |d| {
                d.child(all("mu-all", "Check All", true)).child(all(
                    "mu-none",
                    "Uncheck All",
                    false,
                ))
            });
        let body: AnyElement = if !by_db {
            privileges.into_any_element()
        } else if scope.is_empty() {
            div().into_any_element()
        } else {
            // The databases on the left, the chosen one's privileges beside.
            let dbs = div()
                .id("mu-dbs")
                .w(px(180.))
                .flex_none()
                .max_h(px(300.))
                .overflow_y_scroll()
                .p_1()
                .rounded(crate::theme::RADIUS_MD)
                .border_1()
                .border_color(border)
                .children(names.iter().enumerate().map(|(i, name)| {
                    let on = *name == scope;
                    let pick = name.clone();
                    div()
                        .id(("mu-db", i))
                        .h(px(26.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(crate::theme::RADIUS_SM)
                        .text_sm()
                        .text_color(fg)
                        .when(on, |d| d.bg(sel_bg))
                        .when(!on, |d| d.hover(|d| d.bg(muted.opacity(0.1))))
                        .child(
                            Icon::new(IconName::Database)
                                .size(px(13.))
                                .text_color(muted),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        // How many privileges the user holds in it.
                        .when(d.count(name) > 0, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .rounded_full()
                                    .bg(muted.opacity(0.14))
                                    .text_size(zrem(11.))
                                    .text_color(muted)
                                    .child(d.count(name).to_string()),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(my) = this.users.as_mut().and_then(|u| u.my.as_mut()) {
                                my.scope = pick.clone();
                            }
                            cx.notify();
                        }))
                }));
            div()
                .flex()
                .items_start()
                .gap_4()
                .child(dbs)
                .child(privileges)
                .into_any_element()
        };
        let form = div()
            .id("mu-form")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field(
                        "USER NAME",
                        &u.name_input,
                        "The name the user signs in with.",
                    ))
                    .child(field(
                        "HOST",
                        &my.host,
                        "Where the user may connect from. % means anywhere.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(field(
                        if u.creating {
                            "PASSWORD"
                        } else {
                            "NEW PASSWORD"
                        },
                        &u.password,
                        if u.creating {
                            "Leave empty to create the user without a password."
                        } else {
                            "Leave empty to keep the current password."
                        },
                    ))
                    .child(field(
                        "MAX CONNECTIONS",
                        &u.limit,
                        "Open at the same time. 0 means no limit.",
                    )),
            )
            .child(flags)
            .child(div().flex_none().h(px(1.)).bg(border))
            .child(tabs)
            .child(explain)
            .child(body);
        (list.into_any_element(), form.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::RoleAttrs;

    #[test]
    fn role_options_clause() {
        let r = RoleAttrs {
            name: "app".into(),
            login: true,
            inherit: true,
            conn_limit: 10,
            valid_until: Some("2030-01-01".into()),
            ..Default::default()
        };
        assert_eq!(
            r.options(),
            "NOSUPERUSER INHERIT NOCREATEROLE NOCREATEDB LOGIN NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 10 VALID UNTIL '2030-01-01'"
        );
    }
}
