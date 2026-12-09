//! MongoDB users for Tools ▸ User Management: reading them (`usersInfo`
//! across every database) and the `createUser` / `updateUser` /
//! `grantRolesToUser` / `revokeRolesFromUser` / `dropUser` commands that
//! turn a user's form into the server's state.
//!
//! Commands go through the driver's shell-call syntax
//! (`db.getSiblingDB("admin").runCommand({…})`), so they run, log and fail
//! like anything typed in the editor. MongoDB can't rename a user or move
//! it to another database: those are fixed once it exists.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// Built-in roles that apply to one database.
pub const DB_ROLES: [&str; 5] = ["read", "readWrite", "dbAdmin", "dbOwner", "userAdmin"];

/// Built-in roles that exist only in `admin` (cluster and all-database).
pub const ADMIN_ROLES: [&str; 11] = [
    "readAnyDatabase",
    "readWriteAnyDatabase",
    "dbAdminAnyDatabase",
    "userAdminAnyDatabase",
    "clusterMonitor",
    "clusterManager",
    "hostManager",
    "clusterAdmin",
    "backup",
    "restore",
    "root",
];

/// The database whose roles reach the whole deployment.
pub const ADMIN: &str = "admin";

/// One user as loaded / edited.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MongoUser {
    pub user: String,
    /// The database the user is defined in (and authenticates against).
    pub db: String,
    /// SCRAM mechanisms, shown only.
    pub mechanisms: Vec<String>,
    /// Role names by the database they apply to.
    pub roles: BTreeMap<String, BTreeSet<String>>,
}

impl MongoUser {
    pub fn has(&self, db: &str, role: &str) -> bool {
        self.roles.get(db).is_some_and(|r| r.contains(role))
    }

    pub fn set(&mut self, db: &str, role: &str, on: bool) {
        if on {
            self.roles
                .entry(db.to_string())
                .or_default()
                .insert(role.to_string());
        } else if let Some(r) = self.roles.get_mut(db) {
            r.remove(role);
            if r.is_empty() {
                self.roles.remove(db);
            }
        }
    }

    /// How many roles the user holds on `db`.
    pub fn count(&self, db: &str) -> usize {
        self.roles.get(db).map_or(0, BTreeSet::len)
    }

    /// The database the form opens on: `admin` if the user has roles
    /// there, else the first database with roles, else its own.
    pub fn first_scope(&self) -> String {
        if self.count(ADMIN) > 0 {
            return ADMIN.into();
        }
        self.roles
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| self.db.clone())
    }
}

/// The roles offered for `db`: the built-in ones (plus the cluster-wide
/// ones on `admin`), then any other role `user` holds there (custom roles),
/// so it can be taken away.
pub fn roles_for(db: &str, user: &MongoUser) -> Vec<String> {
    let admin: &[&str] = if db == ADMIN { &ADMIN_ROLES } else { &[] };
    let mut out: Vec<String> = DB_ROLES
        .iter()
        .chain(admin)
        .map(|r| r.to_string())
        .collect();
    if let Some(held) = user.roles.get(db) {
        out.extend(
            held.iter()
                .filter(|r| !out.contains(r))
                .cloned()
                .collect::<Vec<_>>(),
        );
    }
    out
}

/// Every user, from the reply to [`LIST_COMMAND`], by database then name.
pub fn users_from(reply: &Value) -> Vec<MongoUser> {
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut out: Vec<MongoUser> = reply
        .get("users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|u| {
            let mut m = MongoUser {
                user: text(u, "user"),
                db: text(u, "db"),
                mechanisms: u
                    .get("mechanisms")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect(),
                roles: BTreeMap::new(),
            };
            for r in u
                .get("roles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (role, db) = (text(r, "role"), text(r, "db"));
                if !role.is_empty() && !db.is_empty() {
                    m.set(&db, &role, true);
                }
            }
            m
        })
        .collect();
    out.sort_by(|a, b| (&a.db, a.user.to_lowercase()).cmp(&(&b.db, b.user.to_lowercase())));
    out
}

/// Every user of every database (needs `viewUser` on them all, as `root`
/// or `userAdminAnyDatabase` have).
pub const LIST_COMMAND: &str = r#"db.adminCommand({"usersInfo": {"forAllDBs": true}})"#;

/// A string literal the shell-call parser reads back exactly.
fn js(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `[{"role": "read", "db": "shop"}, …]`.
fn roles_js(roles: &[(&str, &str)]) -> String {
    let items: Vec<String> = roles
        .iter()
        .map(|(db, role)| format!(r#"{{"role": {}, "db": {}}}"#, js(role), js(db)))
        .collect();
    format!("[{}]", items.join(", "))
}

/// Every (db, role) pair of `a` that `b` lacks.
fn missing<'a>(a: &'a MongoUser, b: &MongoUser) -> Vec<(&'a str, &'a str)> {
    a.roles
        .iter()
        .flat_map(|(db, roles)| roles.iter().map(move |r| (db.as_str(), r.as_str())))
        .filter(|(db, r)| !b.has(db, r))
        .collect()
}

fn command(db: &str, body: String) -> String {
    format!("db.getSiblingDB({}).runCommand({{{body}}})", js(db))
}

/// The commands that turn `orig` (`None`: a new user) into `draft`.
/// `password` empty = unchanged; a new user needs one, except in
/// `$external` (x.509 / LDAP users). An existing user keeps its name and
/// database whatever `draft` says.
pub fn save_commands(
    orig: Option<&MongoUser>,
    draft: &MongoUser,
    password: &str,
) -> Result<Vec<String>, String> {
    // SCRAM-SHA-256 runs passwords through SASLprep, which rejects control
    // characters with an opaque "U_STRINGPREP_PROHIBITED_ERROR".
    if password.chars().any(char::is_control) {
        return Err(
            "MongoDB passwords can't contain tabs, line breaks or other control characters.".into(),
        );
    }
    let Some(o) = orig else {
        if draft.user.trim().is_empty() || draft.db.trim().is_empty() {
            return Err("A MongoDB user needs a name and a database.".into());
        }
        let external = draft.db == "$external";
        if password.is_empty() && !external {
            return Err("A new MongoDB user needs a password.".into());
        }
        let pwd = if external {
            String::new()
        } else {
            format!(r#", "pwd": {}"#, js(password))
        };
        let roles = roles_js(&missing(draft, &MongoUser::default()));
        return Ok(vec![command(
            &draft.db,
            format!(
                r#""createUser": {}{pwd}, "roles": {roles}"#,
                js(&draft.user)
            ),
        )]);
    };
    let name = js(&o.user);
    let mut out = Vec::new();
    if !password.is_empty() {
        out.push(command(
            &o.db,
            format!(r#""updateUser": {name}, "pwd": {}"#, js(password)),
        ));
    }
    let removed = missing(o, draft);
    if !removed.is_empty() {
        out.push(command(
            &o.db,
            format!(
                r#""revokeRolesFromUser": {name}, "roles": {}"#,
                roles_js(&removed)
            ),
        ));
    }
    let added = missing(draft, o);
    if !added.is_empty() {
        out.push(command(
            &o.db,
            format!(
                r#""grantRolesToUser": {name}, "roles": {}"#,
                roles_js(&added)
            ),
        ));
    }
    Ok(out)
}

/// `dropUser` for `u`.
pub fn drop_command(u: &MongoUser) -> String {
    command(&u.db, format!(r#""dropUser": {}"#, js(&u.user)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(name: &str, db: &str) -> MongoUser {
        MongoUser {
            user: name.into(),
            db: db.into(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_users_info() {
        let reply = json!({"ok": 1, "users": [
            {"_id": "shop.app", "user": "app", "db": "shop",
             "roles": [{"role": "readWrite", "db": "shop"}, {"role": "read", "db": "logs"}],
             "mechanisms": ["SCRAM-SHA-1", "SCRAM-SHA-256"]},
            {"_id": "admin.Root", "user": "Root", "db": "admin",
             "roles": [{"role": "root", "db": "admin"}]},
            {"_id": "admin.alice", "user": "alice", "db": "admin", "roles": []},
        ]});
        let u = users_from(&reply);
        assert_eq!(
            u.iter()
                .map(|u| format!("{}.{}", u.db, u.user))
                .collect::<Vec<_>>(),
            ["admin.alice", "admin.Root", "shop.app"]
        );
        let app = &u[2];
        assert!(app.has("shop", "readWrite") && app.has("logs", "read"));
        assert_eq!(app.mechanisms, ["SCRAM-SHA-1", "SCRAM-SHA-256"]);
        assert_eq!(app.first_scope(), "logs");
        assert_eq!(u[1].first_scope(), "admin");
        assert_eq!(u[0].first_scope(), "admin", "no roles: its own database");
        assert!(users_from(&json!({"ok": 1})).is_empty());
    }

    #[test]
    fn roles_offered_per_database() {
        let mut u = user("app", "shop");
        assert_eq!(roles_for("shop", &u).len(), 5);
        assert_eq!(roles_for(ADMIN, &u).len(), 16);
        u.set("shop", "inventoryClerk", true);
        assert_eq!(roles_for("shop", &u).last().unwrap(), "inventoryClerk");
        u.set("shop", "inventoryClerk", false);
        assert!(u.roles.is_empty(), "an emptied database disappears");
    }

    #[test]
    fn creates_a_user() {
        let mut d = user("app", "shop");
        d.set("shop", "readWrite", true);
        d.set(ADMIN, "clusterMonitor", true);
        assert_eq!(
            save_commands(None, &d, "p\"a\\ss").unwrap(),
            [
                r#"db.getSiblingDB("shop").runCommand({"createUser": "app", "pwd": "p\"a\\ss", "roles": [{"role": "clusterMonitor", "db": "admin"}, {"role": "readWrite", "db": "shop"}]})"#
            ]
        );
        assert!(
            save_commands(None, &d, "").is_err(),
            "a password is required"
        );
        assert!(
            save_commands(None, &d, "tab\there").is_err(),
            "SASLprep rejects control characters"
        );
        let ext = user("CN=client", "$external");
        assert_eq!(
            save_commands(None, &ext, "").unwrap(),
            [
                r#"db.getSiblingDB("$external").runCommand({"createUser": "CN=client", "roles": []})"#
            ]
        );
    }

    #[test]
    fn updates_a_user() {
        let mut o = user("app", "shop");
        o.set("shop", "read", true);
        o.set("logs", "read", true);
        let mut d = o.clone();
        d.user = "renamed".into(); // ignored: users can't be renamed
        d.set("shop", "read", false);
        d.set("shop", "readWrite", true);
        assert_eq!(
            save_commands(Some(&o), &d, "new").unwrap(),
            [
                r#"db.getSiblingDB("shop").runCommand({"updateUser": "app", "pwd": "new"})"#,
                r#"db.getSiblingDB("shop").runCommand({"revokeRolesFromUser": "app", "roles": [{"role": "read", "db": "shop"}]})"#,
                r#"db.getSiblingDB("shop").runCommand({"grantRolesToUser": "app", "roles": [{"role": "readWrite", "db": "shop"}]})"#,
            ]
        );
        assert!(save_commands(Some(&o), &o, "").unwrap().is_empty());
        assert_eq!(
            drop_command(&o),
            r#"db.getSiblingDB("shop").runCommand({"dropUser": "app"})"#
        );
    }

    #[test]
    fn commands_parse_back() {
        let mut d = user("we\"ird\\name", "shop");
        d.set("shop", "read", true);
        for cmd in save_commands(None, &d, "pw\"\\x")
            .unwrap()
            .into_iter()
            .chain([drop_command(&d)])
        {
            let call = crate::drivers::mongo::parse_call(&cmd).unwrap();
            assert_eq!(call.db.as_deref(), Some("shop"));
            assert_eq!(call.method, "runCommand");
            let body = call.args[0].as_document().unwrap();
            let name = body
                .get_str("createUser")
                .or_else(|_| body.get_str("dropUser"))
                .unwrap();
            assert_eq!(name, "we\"ird\\name");
            if let Ok(pwd) = body.get_str("pwd") {
                assert_eq!(pwd, "pw\"\\x");
            }
        }
    }
}

/// Against the MongoDB test container (37017): create a user with roles,
/// log in as it, change its password and roles, log in again, drop it,
/// reading `usersInfo` back after each step. The app authenticates
/// against `admin`, so the user lives there. Skipped without a server.
#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::drivers::live;
    use crate::engine::Engine;

    #[test]
    fn live_user_round_trip() {
        let port = 37017;
        if !live::reachable(port) {
            return;
        }
        let rt = crate::db::runtime();
        let c = live::conn(Engine::MongoDb, port, "", ADMIN);
        let admin = rt
            .block_on(crate::drivers::connect(
                &c,
                c.host.clone(),
                c.port,
                String::new(),
            ))
            .unwrap();
        let d = admin.driver();
        let run = |cmd: String| {
            rt.block_on(d.exec(cmd.clone()))
                .unwrap_or_else(|e| panic!("{cmd}: {e}"));
        };
        let load = || {
            let rows = rt.block_on(d.query_rows(LIST_COMMAND.into(), 1)).unwrap();
            users_from(&rows[0])
        };
        let find = |users: &[MongoUser]| {
            users
                .iter()
                .find(|u| u.user == "database_mg" && u.db == ADMIN)
                .cloned()
        };
        let login = |password: &str| {
            let me = live::conn(Engine::MongoDb, port, "database_mg", "database_mg_db");
            rt.block_on(crate::drivers::connect(
                &me,
                me.host.clone(),
                me.port,
                password.into(),
            ))
            .map(|_| ())
        };
        let mut draft = MongoUser {
            user: "database_mg".into(),
            db: ADMIN.into(),
            ..Default::default()
        };
        let _ = rt.block_on(d.exec(drop_command(&draft)));
        draft.set("database_mg_db", "readWrite", true);
        draft.set(ADMIN, "clusterMonitor", true);
        let first = "it's \"q\" \\ #1";
        for cmd in save_commands(None, &draft, first).unwrap() {
            run(cmd);
        }
        let created = find(&load()).expect("created");
        assert!(created.has("database_mg_db", "readWrite"));
        assert!(created.has(ADMIN, "clusterMonitor"));
        assert!(!created.mechanisms.is_empty());
        login(first).expect("logs in with the first password");

        let mut next = created.clone();
        next.set(ADMIN, "clusterMonitor", false);
        next.set("database_mg_logs", "read", true);
        let second = "second \\ pass ü";
        for cmd in save_commands(Some(&created), &next, second).unwrap() {
            run(cmd);
        }
        let changed = find(&load()).expect("still there");
        assert!(!changed.has(ADMIN, "clusterMonitor"), "revoked");
        assert!(changed.has("database_mg_logs", "read"), "granted");
        assert!(changed.has("database_mg_db", "readWrite"), "kept");
        assert!(
            save_commands(Some(&changed), &next, "").unwrap().is_empty(),
            "what was saved is what loads back"
        );
        assert!(login(first).is_err(), "the old password no longer works");
        login(second).expect("logs in with the new password");

        run(drop_command(&changed));
        assert!(find(&load()).is_none(), "dropped");
    }
}
