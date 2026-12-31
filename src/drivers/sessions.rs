//! Server sessions for the process list: each engine's catalog query (the
//! first column is the id [`signal_sql`] takes) and how it cancels a
//! session's statement or ends the session.

use crate::engine::Engine;

const POSTGRES: &str = "SELECT pid AS id,
        usename AS user,
        datname AS database,
        COALESCE(client_addr::text, 'local') AS client,
        application_name AS application,
        state,
        CASE WHEN state = 'active' THEN to_char(now() - query_start, 'HH24:MI:SS') END AS running_for,
        wait_event_type AS waiting_on,
        query
   FROM pg_stat_activity
  WHERE backend_type = 'client backend'
  ORDER BY state = 'active' DESC, query_start DESC NULLS LAST";

const MYSQL: &str =
    "SELECT ID AS id, USER AS user, DB AS `database`, HOST AS client, COMMAND AS command,
        TIME AS seconds, STATE AS state, INFO AS query
   FROM information_schema.PROCESSLIST
  ORDER BY COMMAND = 'Sleep', TIME DESC";

/// The engine's session list statement (Redis / MongoDB list theirs in
/// their drivers); `None` for embedded engines and those without one.
pub fn list_sql(e: Engine) -> Option<&'static str> {
    Some(match e {
        Engine::Postgres => POSTGRES,
        Engine::MySql | Engine::MariaDb => MYSQL,
        Engine::Redis
        | Engine::MongoDb
        | Engine::Firestore
        | Engine::Ssh
        | Engine::Kube
        | Engine::S3
        | Engine::Sqlite => return None,
    })
}

/// The statement that cancels session `id`'s running statement (`kill`:
/// ends the session). Ids come from the list, so only their own
/// characters are allowed in.
pub fn signal_sql(e: Engine, id: &str, kill: bool) -> Result<String, String> {
    let id = id.trim();
    let numeric = || {
        id.parse::<i64>()
            .map_err(|_| format!("'{id}' isn't a session id"))
    };
    Ok(match (e, kill) {
        (Engine::Postgres, false) => format!("SELECT pg_cancel_backend({})", numeric()?),
        (Engine::Postgres, true) => format!("SELECT pg_terminate_backend({})", numeric()?),
        (Engine::MySql | Engine::MariaDb, false) => format!("KILL QUERY {}", numeric()?),
        (Engine::MySql | Engine::MariaDb, true) => format!("KILL {}", numeric()?),
        _ => return Err(format!("{} has no sessions to signal.", e.label())),
    })
}

#[cfg(test)]
mod tests {
    use crate::engine::Engine;

    #[test]
    fn signals() {
        assert_eq!(
            super::signal_sql(Engine::MySql, "12", false).unwrap(),
            "KILL QUERY 12"
        );
        assert_eq!(
            super::signal_sql(Engine::MariaDb, "53", true).unwrap(),
            "KILL 53"
        );
        assert_eq!(
            super::signal_sql(Engine::Postgres, "7", false).unwrap(),
            "SELECT pg_cancel_backend(7)"
        );
        assert!(super::signal_sql(Engine::MySql, "1; DROP", true).is_err());
        assert!(super::signal_sql(Engine::Redis, "1", true).is_err());
    }
}

/// Session lists on the local containers; MySQL and Redis also end a second
/// connection of the test's own.
#[cfg(test)]
mod live_tests {
    use crate::drivers::live;
    use crate::engine::Engine as E;

    #[test]
    fn live_session_lists() {
        let rt = crate::db::runtime();
        for (engine, port, user, db, pass) in [
            (E::MySql, 33306, "root", "shop", "database"),
            (E::MariaDb, 33307, "root", "shop", "database"),
            (E::Redis, 36379, "", "0", ""),
            (E::MongoDb, 37017, "", "admin", ""),
        ] {
            if !live::reachable(port) {
                continue;
            }
            let c = live::conn(engine, port, user, db);
            let a = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    pass.into(),
                ))
                .unwrap();
            let rows = rt
                .block_on(a.driver().sessions())
                .unwrap_or_else(|e| panic!("{}: {e}", engine.label()));
            assert!(
                !rows.is_empty() || engine == E::MongoDb,
                "{}: no sessions",
                engine.label()
            );
            if let Some(first) = rows.first() {
                assert_eq!(
                    first.as_object().unwrap().keys().next().map(String::as_str),
                    Some("id"),
                    "{}",
                    engine.label()
                );
            }
        }
        // Kill a second connection.
        if live::reachable(33306) {
            let c = live::conn(E::MySql, 33306, "root", "shop");
            let a = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    "database".into(),
                ))
                .unwrap();
            let b = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    "database".into(),
                ))
                .unwrap();
            let id = rt
                .block_on(
                    b.driver()
                        .query_rows("SELECT CONNECTION_ID() AS id".into(), 1),
                )
                .unwrap()[0]["id"]
                .as_i64()
                .unwrap();
            let listed = rt.block_on(a.driver().sessions()).unwrap();
            assert!(listed.iter().any(|r| r["id"].as_i64() == Some(id)));
            rt.block_on(a.driver().signal_session(id.to_string(), true))
                .unwrap();
            let after = rt.block_on(a.driver().sessions()).unwrap();
            assert!(
                !after.iter().any(|r| r["id"].as_i64() == Some(id)),
                "MySQL session {id} still there"
            );
        }
        if live::reachable(36379) {
            let c = live::conn(E::Redis, 36379, "", "0");
            let a = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    String::new(),
                ))
                .unwrap();
            let b = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    String::new(),
                ))
                .unwrap();
            let r = rt
                .block_on(b.driver().query_rows("CLIENT ID".into(), 1))
                .unwrap();
            let id = r[0]["result"].as_i64().unwrap();
            rt.block_on(a.driver().signal_session(id.to_string(), true))
                .unwrap();
            let after = rt.block_on(a.driver().sessions()).unwrap();
            assert!(
                !after.iter().any(|r| r["id"].as_i64() == Some(id)),
                "Redis client {id} still there"
            );
            assert!(
                rt.block_on(a.driver().signal_session(id.to_string(), false))
                    .is_err()
            );
        }
    }

    #[test]
    fn only_a_pools_own_sessions_are_its() {
        use crate::drivers::OwnSessions;
        use serde_json::json;
        let (one, two) = (OwnSessions::default(), OwnSessions::default());
        one.add("thumbi-a".into());
        two.add("12".into());
        // Postgres: by the name it goes by; MySQL: by the id.
        let postgres = json!({"id": 12, "application": "thumbi-a"});
        let mysql = json!({"id": 12});
        assert!(one.has(&postgres) && !one.has(&mysql));
        assert!(two.has(&mysql));
        assert!(!one.has(&json!({"id": 7, "application": null})));
        // Reconnected: what still runs on the old connection stays its own.
        let new = OwnSessions::default();
        new.adopt(&one);
        assert!(new.has(&postgres));
    }
}
