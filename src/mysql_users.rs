//! MySQL / MariaDB accounts for Tools ▸ User Management: reading them, with
//! their global and per-database privileges, from the grant tables, and the
//! CREATE / RENAME / ALTER USER, GRANT and REVOKE statements that turn an
//! account's form into the server's state.
//!
//! Only the static privileges listed here are shown and changed; anything
//! else an account holds (MySQL 8's dynamic privileges, table / column
//! grants, roles) is left as it is.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::engine::Dialect;

/// The privileges a database-level grant can hold: SQL name, grant-table
/// column (the same in `mysql.user` and `mysql.db`, MySQL and MariaDB).
pub const DB_PRIVILEGES: [(&str, &str); 19] = [
    ("SELECT", "Select_priv"),
    ("INSERT", "Insert_priv"),
    ("UPDATE", "Update_priv"),
    ("DELETE", "Delete_priv"),
    ("CREATE", "Create_priv"),
    ("DROP", "Drop_priv"),
    ("ALTER", "Alter_priv"),
    ("INDEX", "Index_priv"),
    ("REFERENCES", "References_priv"),
    ("CREATE VIEW", "Create_view_priv"),
    ("SHOW VIEW", "Show_view_priv"),
    ("CREATE ROUTINE", "Create_routine_priv"),
    ("ALTER ROUTINE", "Alter_routine_priv"),
    ("EXECUTE", "Execute_priv"),
    ("TRIGGER", "Trigger_priv"),
    ("EVENT", "Event_priv"),
    ("CREATE TEMPORARY TABLES", "Create_tmp_table_priv"),
    ("LOCK TABLES", "Lock_tables_priv"),
    (GRANT_OPTION, "Grant_priv"),
];

/// The privileges only a global (`*.*`) grant can hold.
pub const GLOBAL_PRIVILEGES: [(&str, &str); 10] = [
    ("SHOW DATABASES", "Show_db_priv"),
    ("PROCESS", "Process_priv"),
    ("RELOAD", "Reload_priv"),
    ("SHUTDOWN", "Shutdown_priv"),
    ("FILE", "File_priv"),
    ("CREATE USER", "Create_user_priv"),
    ("CREATE TABLESPACE", "Create_tablespace_priv"),
    ("REPLICATION SLAVE", "Repl_slave_priv"),
    ("REPLICATION CLIENT", "Repl_client_priv"),
    ("SUPER", "Super_priv"),
];

/// Granted with `WITH GRANT OPTION`, revoked on its own.
pub const GRANT_OPTION: &str = "GRANT OPTION";

/// The scope key of global (`*.*`) privileges; any other key is a database.
pub const GLOBAL: &str = "";

/// The privileges shown for `scope`, in display order.
pub fn privileges(scope: &str) -> Vec<&'static str> {
    let global: &[(&str, &str)] = if scope == GLOBAL {
        &GLOBAL_PRIVILEGES
    } else {
        &[]
    };
    DB_PRIVILEGES
        .iter()
        .chain(global)
        .map(|(name, _)| *name)
        .collect()
}

/// The privileges of `scope` under plain headings, for the form: what a
/// user may do with the data, with the structure, and with the server.
pub fn groups(scope: &str) -> Vec<(&'static str, Vec<&'static str>)> {
    let data = vec![
        "SELECT",
        "INSERT",
        "UPDATE",
        "DELETE",
        "EXECUTE",
        "LOCK TABLES",
        "CREATE TEMPORARY TABLES",
    ];
    let structure = vec![
        "CREATE",
        "ALTER",
        "DROP",
        "INDEX",
        "REFERENCES",
        "CREATE VIEW",
        "SHOW VIEW",
        "CREATE ROUTINE",
        "ALTER ROUTINE",
        "TRIGGER",
        "EVENT",
    ];
    let mut admin = vec![GRANT_OPTION];
    if scope == GLOBAL {
        admin.extend(GLOBAL_PRIVILEGES.iter().map(|(name, _)| *name));
    }
    vec![
        ("DATA", data),
        ("STRUCTURE", structure),
        ("ADMINISTRATION", admin),
    ]
}

/// One account as loaded / edited.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Account {
    pub user: String,
    pub host: String,
    /// Authentication plugin (`caching_sha2_password`, …), shown only.
    pub plugin: String,
    pub locked: bool,
    pub expired: bool,
    /// MAX_USER_CONNECTIONS; 0 = no limit.
    pub max_connections: i64,
    /// Privileges by scope: [`GLOBAL`] or a database name as the grant
    /// tables store it (it may hold `_` / `%` wildcards).
    pub grants: BTreeMap<String, BTreeSet<&'static str>>,
}

impl Account {
    /// `user@host`, as the list shows it.
    pub fn label(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    pub fn has(&self, scope: &str, privilege: &str) -> bool {
        self.grants
            .get(scope)
            .is_some_and(|set| set.contains(privilege))
    }

    pub fn set(&mut self, scope: &str, privilege: &'static str, on: bool) {
        if on {
            self.grants
                .entry(scope.to_string())
                .or_default()
                .insert(privilege);
        } else if let Some(set) = self.grants.get_mut(scope) {
            set.remove(privilege);
            if set.is_empty() {
                self.grants.remove(scope);
            }
        }
    }

    /// Every privilege of `scope` on or off.
    pub fn set_all(&mut self, scope: &str, on: bool) {
        for p in privileges(scope) {
            self.set(scope, p, on);
        }
    }

    /// How many privileges `scope` holds.
    pub fn count(&self, scope: &str) -> usize {
        self.grants.get(scope).map_or(0, BTreeSet::len)
    }
}

/// The accounts of `mysql.user` (`SELECT *` rows) with the per-database
/// grants of `mysql.db` (`SELECT *` rows). MariaDB roles (`is_role`) and the
/// servers' own system accounts (`mysql.sys`, `mariadb.sys`, …) are left out.
pub fn accounts_from(users: &[Value], dbs: &[Value]) -> Vec<Account> {
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let yes = |v: &Value, k: &str| v.get(k).and_then(Value::as_str) == Some("Y");
    let int = |v: &Value, k: &str| match v.get(k) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    };
    let mut out: Vec<Account> = users
        .iter()
        .filter(|u| !yes(u, "is_role"))
        .filter_map(|u| {
            let user = text(u, "User");
            if user.starts_with("mysql.") || user == "mariadb.sys" {
                return None;
            }
            let mut a = Account {
                user,
                host: text(u, "Host"),
                plugin: text(u, "plugin"),
                locked: yes(u, "account_locked"),
                expired: yes(u, "password_expired"),
                max_connections: int(u, "max_user_connections").max(0),
                grants: BTreeMap::new(),
            };
            for &(name, col) in DB_PRIVILEGES.iter().chain(&GLOBAL_PRIVILEGES) {
                if yes(u, col) {
                    a.set(GLOBAL, name, true);
                }
            }
            Some(a)
        })
        .collect();
    for d in dbs {
        let (user, host, db) = (text(d, "User"), text(d, "Host"), text(d, "Db"));
        if db.is_empty() {
            continue;
        }
        if let Some(a) = out.iter_mut().find(|a| a.user == user && a.host == host) {
            for (name, col) in DB_PRIVILEGES {
                if yes(d, col) {
                    a.set(&db, name, true);
                }
            }
        }
    }
    out.sort_by(|a, b| (a.user.to_lowercase(), &a.host).cmp(&(b.user.to_lowercase(), &b.host)));
    out
}

/// `` `user`@`host` ``: backtick-quoted, so no backslash escaping applies.
fn account_sql(user: &str, host: &str) -> String {
    format!(
        "{}@{}",
        Dialect::MySql.quote(user),
        Dialect::MySql.quote(host)
    )
}

/// `*.*` or `` `db`.* ``.
fn scope_sql(scope: &str) -> String {
    if scope == GLOBAL {
        "*.*".into()
    } else {
        format!("{}.*", Dialect::MySql.quote(scope))
    }
}

/// The statements that turn `orig` (`None`: a new account) into `draft`.
/// `password` empty = unchanged (a new account gets none). Revokes come
/// before grants, and everything after a rename uses the new name.
pub fn save_statements(orig: Option<&Account>, draft: &Account, password: &str) -> Vec<String> {
    let me = account_sql(&draft.user, &draft.host);
    let identified = (!password.is_empty())
        .then(|| format!(" IDENTIFIED BY {}", Dialect::MySql.literal(password)));
    let mut out = Vec::new();
    let none = Account::default();
    let before = match orig {
        None => {
            let mut create = format!("CREATE USER {me}{}", identified.unwrap_or_default());
            if draft.max_connections > 0 {
                create += &format!(" WITH MAX_USER_CONNECTIONS {}", draft.max_connections);
            }
            if draft.locked {
                create += " ACCOUNT LOCK";
            }
            out.push(create);
            &none
        }
        Some(o) => {
            if o.user != draft.user || o.host != draft.host {
                out.push(format!(
                    "RENAME USER {} TO {me}",
                    account_sql(&o.user, &o.host)
                ));
            }
            if let Some(identified) = identified {
                out.push(format!("ALTER USER {me}{identified}"));
            }
            if o.max_connections != draft.max_connections {
                out.push(format!(
                    "ALTER USER {me} WITH MAX_USER_CONNECTIONS {}",
                    draft.max_connections.max(0)
                ));
            }
            if o.locked != draft.locked {
                let lock = if draft.locked { "LOCK" } else { "UNLOCK" };
                out.push(format!("ALTER USER {me} ACCOUNT {lock}"));
            }
            o
        }
    };
    // Only a new password clears an expired one, so expiring is one-way.
    if draft.expired && !before.expired {
        out.push(format!("ALTER USER {me} PASSWORD EXPIRE"));
    }
    let scopes: BTreeSet<&String> = before.grants.keys().chain(draft.grants.keys()).collect();
    for scope in scopes {
        let on = scope_sql(scope);
        let changed = |from: &Account, to: &Account| -> Vec<&'static str> {
            privileges(scope)
                .into_iter()
                .filter(|p| *p != GRANT_OPTION && to.has(scope, p) && !from.has(scope, p))
                .collect()
        };
        let (added, removed) = (changed(before, draft), changed(draft, before));
        let option_added = draft.has(scope, GRANT_OPTION) && !before.has(scope, GRANT_OPTION);
        let option_removed = before.has(scope, GRANT_OPTION) && !draft.has(scope, GRANT_OPTION);
        if !removed.is_empty() {
            out.push(format!("REVOKE {} ON {on} FROM {me}", removed.join(", ")));
        }
        if option_removed {
            out.push(format!("REVOKE GRANT OPTION ON {on} FROM {me}"));
        }
        if !added.is_empty() || option_added {
            let what = if added.is_empty() {
                "USAGE".to_string()
            } else {
                added.join(", ")
            };
            let option = if option_added {
                " WITH GRANT OPTION"
            } else {
                ""
            };
            out.push(format!("GRANT {what} ON {on} TO {me}{option}"));
        }
    }
    out
}

/// `DROP USER` for `a`.
pub fn drop_statement(a: &Account) -> String {
    format!("DROP USER {}", account_sql(&a.user, &a.host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn account(user: &str, host: &str) -> Account {
        Account {
            user: user.into(),
            host: host.into(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_the_grant_tables() {
        let users = vec![
            json!({"User": "app", "Host": "%", "plugin": "caching_sha2_password",
                   "account_locked": "N", "password_expired": "N",
                   "max_user_connections": 5, "Select_priv": "Y", "Process_priv": "Y",
                   "Grant_priv": "N"}),
            json!({"User": "mysql.sys", "Host": "localhost", "Select_priv": "N"}),
            json!({"User": "reporting", "Host": "localhost", "is_role": "Y"}),
            json!({"User": "Old", "Host": "10.0.0.%", "account_locked": "Y",
                   "max_user_connections": "0"}),
        ];
        let dbs = vec![
            json!({"User": "app", "Host": "%", "Db": "shop",
                   "Select_priv": "Y", "Insert_priv": "Y", "Grant_priv": "Y"}),
            json!({"User": "ghost", "Host": "%", "Db": "shop", "Select_priv": "Y"}),
        ];
        let a = accounts_from(&users, &dbs);
        assert_eq!(
            a.iter().map(Account::label).collect::<Vec<_>>(),
            ["app@%", "Old@10.0.0.%"],
            "system accounts and roles are hidden; sorted case-insensitively"
        );
        let app = &a[0];
        assert_eq!(app.max_connections, 5);
        assert!(app.has(GLOBAL, "SELECT") && app.has(GLOBAL, "PROCESS"));
        assert!(!app.has(GLOBAL, GRANT_OPTION));
        assert_eq!(app.count("shop"), 3);
        assert!(app.has("shop", GRANT_OPTION));
        assert!(a[1].locked && a[1].grants.is_empty());
    }

    #[test]
    fn creates_an_account() {
        let mut d = account("app", "%");
        d.max_connections = 10;
        d.locked = true;
        d.expired = true;
        d.set(GLOBAL, "PROCESS", true);
        d.set("shop", "SELECT", true);
        d.set("shop", "INSERT", true);
        d.set("shop", GRANT_OPTION, true);
        assert_eq!(
            save_statements(None, &d, "it's\\secret"),
            [
                "CREATE USER `app`@`%` IDENTIFIED BY 'it''s\\\\secret' WITH MAX_USER_CONNECTIONS 10 ACCOUNT LOCK",
                "ALTER USER `app`@`%` PASSWORD EXPIRE",
                "GRANT PROCESS ON *.* TO `app`@`%`",
                "GRANT SELECT, INSERT ON `shop`.* TO `app`@`%` WITH GRANT OPTION",
            ]
        );
        assert_eq!(
            save_statements(None, &account("x", "localhost"), ""),
            ["CREATE USER `x`@`localhost`"]
        );
    }

    #[test]
    fn alters_an_account() {
        let mut o = account("app", "%");
        o.max_connections = 3;
        o.set(GLOBAL, "SELECT", true);
        o.set("shop", "SELECT", true);
        o.set("shop", "DELETE", true);
        o.set("shop", GRANT_OPTION, true);
        o.set("old_db", "SELECT", true);
        let mut d = o.clone();
        d.host = "localhost".into();
        d.max_connections = 0;
        d.locked = true;
        d.set("shop", "DELETE", false);
        d.set("shop", GRANT_OPTION, false);
        d.set("shop", "UPDATE", true);
        d.set_all("old_db", false);
        d.set("new`db", GRANT_OPTION, true);
        assert_eq!(
            save_statements(Some(&o), &d, "pw"),
            [
                "RENAME USER `app`@`%` TO `app`@`localhost`",
                "ALTER USER `app`@`localhost` IDENTIFIED BY 'pw'",
                "ALTER USER `app`@`localhost` WITH MAX_USER_CONNECTIONS 0",
                "ALTER USER `app`@`localhost` ACCOUNT LOCK",
                "GRANT USAGE ON `new``db`.* TO `app`@`localhost` WITH GRANT OPTION",
                "REVOKE SELECT ON `old_db`.* FROM `app`@`localhost`",
                "REVOKE DELETE ON `shop`.* FROM `app`@`localhost`",
                "REVOKE GRANT OPTION ON `shop`.* FROM `app`@`localhost`",
                "GRANT UPDATE ON `shop`.* TO `app`@`localhost`",
            ]
        );
        assert!(save_statements(Some(&o), &o, "").is_empty(), "no changes");
        assert_eq!(drop_statement(&o), "DROP USER `app`@`%`");
    }

    #[test]
    fn the_headings_hold_every_privilege_once() {
        for scope in [GLOBAL, "shop"] {
            let mut grouped: Vec<&str> = groups(scope).into_iter().flat_map(|(_, p)| p).collect();
            let mut all = privileges(scope);
            grouped.sort();
            all.sort();
            assert_eq!(grouped, all, "scope {scope:?}");
        }
    }

    #[test]
    fn global_scope_offers_server_privileges() {
        assert_eq!(privileges(GLOBAL).len(), 29);
        assert_eq!(privileges("shop").len(), 19);
        assert!(!privileges("shop").contains(&"SUPER"));
        let mut a = account("a", "%");
        a.set_all(GLOBAL, true);
        assert_eq!(a.count(GLOBAL), 29);
        a.set_all(GLOBAL, false);
        assert!(a.grants.is_empty(), "an emptied scope disappears");
    }
}

/// Against the MySQL (33306) / MariaDB (33307) test containers, root
/// password `database`: create an account with privileges, log in as it,
/// change it (rename, revoke, lock, limit), drop it, reading the grant
/// tables back after each step. Skipped without a server.
#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::drivers::live;
    use crate::engine::Engine;

    #[test]
    fn live_account_round_trip() {
        let rt = crate::db::runtime();
        for (engine, port) in [(Engine::MySql, 33306), (Engine::MariaDb, 33307)] {
            if !live::reachable(port) {
                continue;
            }
            let c = live::conn(engine, port, "root", "");
            let root = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    "database".into(),
                ))
                .unwrap();
            let d = root.driver();
            let run = |sql: String| {
                rt.block_on(d.exec(sql.clone()))
                    .unwrap_or_else(|e| panic!("{}: {sql}: {e}", engine.label()));
            };
            let load = || {
                let users = rt
                    .block_on(d.query_rows("SELECT * FROM mysql.user".into(), 10_000))
                    .unwrap();
                let dbs = rt
                    .block_on(d.query_rows("SELECT * FROM mysql.db".into(), 10_000))
                    .unwrap();
                accounts_from(&users, &dbs)
            };
            let find = |accounts: &[Account], host: &str| {
                accounts
                    .iter()
                    .find(|a| a.user == "database_mu" && a.host == host)
                    .cloned()
            };
            let _ = rt.block_on(d.exec("DROP USER IF EXISTS `database_mu`@`%`".into()));
            let _ = rt.block_on(d.exec("DROP USER IF EXISTS `database_mu`@`localhost`".into()));
            run("CREATE DATABASE IF NOT EXISTS database_mu_db".into());

            // Create: global PROCESS, SELECT / INSERT + GRANT OPTION on one database.
            let mut draft = Account {
                user: "database_mu".into(),
                host: "%".into(),
                ..Default::default()
            };
            draft.set(GLOBAL, "PROCESS", true);
            for p in ["SELECT", "INSERT", GRANT_OPTION] {
                draft.set("database_mu_db", p, true);
            }
            let password = "it's \"q\" \\ #1";
            for sql in save_statements(None, &draft, password) {
                run(sql);
            }
            let created = find(&load(), "%").expect("created");
            assert!(created.has(GLOBAL, "PROCESS"), "{}", engine.label());
            assert_eq!(created.count("database_mu_db"), 3, "{}", engine.label());

            // The password survived quoting: log in with it.
            let mut me = live::conn(engine, port, "database_mu", "database_mu_db");
            me.name = "database_mu".into();
            let login = rt.block_on(crate::drivers::connect(
                &me,
                me.host.clone(),
                me.port,
                password.into(),
            ));
            assert!(login.is_ok(), "{} login: {:?}", engine.label(), login.err());
            drop(login);

            // Change: host, a revoke, the grant option, lock, a limit.
            let mut next = created.clone();
            next.host = "localhost".into();
            next.set("database_mu_db", "INSERT", false);
            next.set("database_mu_db", GRANT_OPTION, false);
            next.set("database_mu_db", "UPDATE", true);
            next.locked = true;
            next.max_connections = 7;
            for sql in save_statements(Some(&created), &next, "") {
                run(sql);
            }
            let after = load();
            assert!(find(&after, "%").is_none(), "{} renamed", engine.label());
            let changed = find(&after, "localhost").expect("renamed");
            assert!(changed.has("database_mu_db", "SELECT"));
            assert!(changed.has("database_mu_db", "UPDATE"));
            assert!(!changed.has("database_mu_db", "INSERT"));
            assert!(!changed.has("database_mu_db", GRANT_OPTION));
            assert!(changed.locked, "{} locked", engine.label());
            assert_eq!(changed.max_connections, 7);
            assert!(
                save_statements(Some(&changed), &next, "").is_empty(),
                "{}: what was saved is what loads back",
                engine.label()
            );

            run(drop_statement(&changed));
            run("DROP DATABASE IF EXISTS database_mu_db".into());
            assert!(
                find(&load(), "localhost").is_none(),
                "{} dropped",
                engine.label()
            );
        }
    }
}
