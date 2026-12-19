//! PostgreSQL: the full catalog queries (`pg_class`, `pg_attribute`, …) and
//! the functions the grid relies on (`row_to_json`, `format_type`).

use serde_json::Value;

use super::{Db, Driver, Fut, WindowReq};
use crate::db::{
    self, DbResult, EditSource, GridColumnMeta, IndexDef, ObjectTree, Stmt, WhereClause,
};
use crate::engine::Engine;
use crate::objects::{ObjKind, Script};

pub struct Pg {
    pub engine: Engine,
    pub pool: sqlx::PgPool,
    pub own: super::OwnSessions,
}

pub async fn connect(
    conn: &db::SavedConnection,
    host: String,
    port: u16,
    password: String,
) -> DbResult<Db> {
    let opts = db::connect_options(&host, port, &conn.database, &conn.user, &password, conn.ssl);
    let own = super::OwnSessions::default();
    let pool = db::connect_pool(opts, own.clone()).await?;
    Ok(Db::new(Pg {
        engine: conn.engine,
        pool,
        own,
    }))
}

fn fut<T: Send + 'static>(
    f: impl std::future::Future<Output = DbResult<T>> + Send + 'static,
) -> Fut<T> {
    Box::pin(f)
}

impl Driver for Pg {
    fn engine(&self) -> Engine {
        self.engine
    }

    fn own_sessions(&self) -> Option<&super::OwnSessions> {
        Some(&self.own)
    }

    fn pg(&self) -> Option<&sqlx::PgPool> {
        Some(&self.pool)
    }

    fn row_key(&self) -> bool {
        true
    }

    fn version(&self) -> Fut<String> {
        let pool = self.pool.clone();
        fut(async move {
            db::run_db(async move {
                sqlx::query_scalar::<_, String>("SELECT version()")
                    .fetch_one(&pool)
                    .await
                    .map_err(db::pg_error_message)
            })
            .await
        })
    }

    fn databases(&self) -> Fut<Vec<String>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_databases(&pool).await })
    }

    fn schemas(&self) -> Fut<Vec<String>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_schemas(&pool).await })
    }

    fn objects(&self, schema: String) -> Fut<ObjectTree> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_objects(&pool, &schema).await })
    }

    fn columns(&self, schema: String, table: String) -> Fut<Vec<GridColumnMeta>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_columns(&pool, &schema, &table).await })
    }

    fn count(&self, schema: String, table: String, filter: Option<WhereClause>) -> Fut<i64> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_count(&pool, &schema, &table, filter.as_ref()).await })
    }

    fn window(&self, req: WindowReq) -> Fut<Vec<Value>> {
        let pool = self.pool.clone();
        fut(async move {
            db::pg_fetch_window(
                &pool,
                &req.schema,
                &req.table,
                req.filter.as_ref(),
                req.order_by.as_deref(),
                req.with_key,
                req.limit,
                req.offset,
            )
            .await
        })
    }

    fn query_rows(&self, sql: String, limit: i64) -> Fut<Vec<Value>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_run_query_rows(&pool, &sql, limit).await })
    }

    fn query_columns(&self, sql: String) -> Fut<Vec<String>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_run_query_columns(&pool, &sql).await })
    }

    fn exec(&self, sql: String) -> Fut<u64> {
        let pool = self.pool.clone();
        fut(async move { db::pg_run_exec(&pool, &sql).await })
    }

    fn batch(&self, stmts: Vec<Stmt>) -> Fut<u64> {
        let pool = self.pool.clone();
        fut(async move { db::pg_execute_batch(&pool, stmts).await })
    }

    fn audit_last_script(
        &self,
        schema: String,
        table: String,
        audit: Vec<String>,
    ) -> Fut<Option<String>> {
        let pool = self.pool.clone();
        fut(async move {
            let columns = db::pg_audit_columns(&pool, &schema, &table).await?;
            let target = crate::engine::Dialect::Postgres.qualified(&schema, &table, true);
            Ok(crate::audit::pg_script(&target, &columns, &audit))
        })
    }

    fn script(&self, kind: ObjKind, schema: String, name: String, which: Script) -> Fut<String> {
        let pool = self.pool.clone();
        fut(async move { crate::objects::pg_script(&pool, kind, &schema, &name, which).await })
    }

    fn edit_source(
        &self,
        sql: String,
        _schema: String,
        _result: Vec<String>,
    ) -> Fut<Result<EditSource, String>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_result_edit_source(&pool, &sql).await })
    }

    fn user_types(&self, schema: String) -> Fut<Vec<String>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_user_types(&pool, &schema).await })
    }

    fn triggers(&self, schema: String, table: String) -> Fut<Vec<Value>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_triggers(&pool, &schema, &table).await })
    }

    fn indexes(&self, schema: String, table: String) -> Fut<Vec<IndexDef>> {
        let pool = self.pool.clone();
        fut(async move { db::pg_fetch_indexes(&pool, &schema, &table).await })
    }
}

#[cfg(test)]
mod tests {
    use crate::drivers::live;
    use crate::engine::Engine;

    #[test]
    fn live_postgres_scratch() {
        if live::reachable(55432) {
            // database_scratch is the table tests may write to (seed data stays untouched).
            live::exercise(
                live::conn(Engine::Postgres, 55432, "database", "database_dev"),
                "database",
                "database_scratch",
                "status",
            );
        }
    }
}
