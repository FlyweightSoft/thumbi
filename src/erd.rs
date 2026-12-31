//! The diagram of a schema: its tables, how they point at each other, the
//! round groups tables of one name prefix are gathered in, and where
//! everything goes. No drawing here (see [`crate::erd_view`]).

use std::collections::HashMap;

use serde_json::Value;

use crate::engine::Dialect;

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub ty: String,
    pub pk: bool,
    /// On its own: a link from it is one to one.
    pub unique: bool,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub columns: Vec<Column>,
    /// Lives in another schema: here only because something points at it,
    /// with the columns that are pointed at.
    pub outside: bool,
}

/// A foreign key, from the table that has it to the one it points at.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub from: usize,
    pub from_cols: Vec<String>,
    pub to: usize,
    pub to_cols: Vec<String>,
    /// No constraint says so, only the column's name (`customer_id`).
    pub guessed: bool,
    /// At most one row on the `from` side.
    pub one_to_one: bool,
    /// The columns may be null.
    pub optional: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub tables: Vec<Table>,
    pub links: Vec<Link>,
}

/// The statements that list a schema's columns and its foreign keys (one
/// row per column of each key); None when the engine has no such thing.
pub fn catalog_sql(d: Dialect, schema: &str) -> Option<(String, String)> {
    let s = d.literal(schema);
    match d {
        Dialect::Postgres => Some((
            format!(
                "SELECT c.relname::text AS tbl, a.attname::text AS col,
        format_type(a.atttypid, a.atttypmod) AS ty,
        NOT a.attnotnull AS nullable,
        EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid AND i.indisprimary
                   AND a.attnum = ANY (i.indkey)) AS pk,
        EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid AND i.indisunique
                   AND i.indnkeyatts = 1 AND i.indkey[0] = a.attnum
                   AND i.indpred IS NULL) AS uniq
   FROM pg_class c
   JOIN pg_namespace n ON n.oid = c.relnamespace
   JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
  WHERE n.nspname = {s} AND c.relkind IN ('r', 'p') AND NOT c.relispartition
  ORDER BY c.relname, a.attnum"
            ),
            format!(
                "SELECT con.conname::text AS fk, c.relname::text AS tbl, a.attname::text AS col,
        fn.nspname::text AS ref_schema, fc.relname::text AS ref_tbl,
        fa.attname::text AS ref_col
   FROM pg_constraint con
   JOIN pg_class c ON c.oid = con.conrelid AND NOT c.relispartition
   JOIN pg_namespace n ON n.oid = c.relnamespace
   JOIN pg_class fc ON fc.oid = con.confrelid
   JOIN pg_namespace fn ON fn.oid = fc.relnamespace
  CROSS JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS k(a, f, ord)
   JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.a
   JOIN pg_attribute fa ON fa.attrelid = con.confrelid AND fa.attnum = k.f
  WHERE con.contype = 'f' AND con.conparentid = 0 AND n.nspname = {s}
  ORDER BY c.relname, con.conname, k.ord"
            ),
        )),
        Dialect::MySql => Some((
            format!(
                "SELECT c.TABLE_NAME AS tbl, c.COLUMN_NAME AS col, c.COLUMN_TYPE AS ty,
        c.IS_NULLABLE = 'YES' AS nullable, c.COLUMN_KEY = 'PRI' AS pk,
        c.COLUMN_KEY = 'UNI' AS uniq
   FROM information_schema.COLUMNS c
   JOIN information_schema.TABLES t
     ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME
  WHERE c.TABLE_SCHEMA = {s} AND t.TABLE_TYPE = 'BASE TABLE'
  ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION"
            ),
            format!(
                "SELECT CONSTRAINT_NAME AS fk, TABLE_NAME AS tbl, COLUMN_NAME AS col,
        REFERENCED_TABLE_SCHEMA AS ref_schema, REFERENCED_TABLE_NAME AS ref_tbl,
        REFERENCED_COLUMN_NAME AS ref_col
   FROM information_schema.KEY_COLUMN_USAGE
  WHERE TABLE_SCHEMA = {s} AND REFERENCED_TABLE_NAME IS NOT NULL
  ORDER BY TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION"
            ),
        )),
        Dialect::Sqlite => {
            // (Shadow tables hold a full-text index's data.)
            let tables = format!(
                "(SELECT name FROM pragma_table_list
           WHERE schema = {s} AND type IN ('table', 'virtual') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\')"
            );
            Some((
                format!(
                    "SELECT t.name AS tbl, c.name AS col, c.type AS ty,
        c.\"notnull\" = 0 AND c.pk = 0 AS nullable, c.pk > 0 AS pk,
        EXISTS (SELECT 1 FROM pragma_index_list(t.name, {s}) l
                 WHERE l.\"unique\" = 1 AND l.partial = 0
                   AND (SELECT group_concat(i.name, char(10))
                          FROM pragma_index_info(l.name, {s}) i) = c.name) AS uniq
   FROM {tables} t JOIN pragma_table_info(t.name, {s}) c
  ORDER BY t.name, c.cid"
                ),
                format!(
                    "SELECT CAST(f.id AS TEXT) AS fk, t.name AS tbl, f.\"from\" AS col,
        {s} AS ref_schema,
        COALESCE((SELECT r.name FROM {tables} r WHERE r.name = f.\"table\" COLLATE NOCASE),
                 f.\"table\") AS ref_tbl,
        COALESCE(f.\"to\", (SELECT p.name FROM pragma_table_info(f.\"table\", {s}) p
                           WHERE p.pk = f.seq + 1), '') AS ref_col
   FROM {tables} t JOIN pragma_foreign_key_list(t.name, {s}) f
  ORDER BY t.name, f.id, f.seq"
                ),
            ))
        }
        Dialect::NoSql => None,
    }
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_string()
}

/// (MySQL says 1 and 0.)
fn truth(row: &Value, key: &str) -> bool {
    row[key].as_bool().unwrap_or(false) || row[key].as_i64() == Some(1)
}

/// The diagram's tables and links from the rows of [`catalog_sql`].
pub fn model(schema: &str, columns: &[Value], keys: &[Value]) -> Model {
    let mut m = Model::default();
    let mut at: HashMap<(String, String), usize> = HashMap::new();
    for r in columns {
        let name = text(r, "tbl");
        let ix = *at
            .entry((schema.to_string(), name.clone()))
            .or_insert_with(|| {
                m.tables.push(Table {
                    schema: schema.to_string(),
                    name,
                    columns: Vec::new(),
                    outside: false,
                });
                m.tables.len() - 1
            });
        m.tables[ix].columns.push(Column {
            name: text(r, "col"),
            ty: text(r, "ty"),
            pk: truth(r, "pk"),
            unique: truth(r, "uniq"),
            nullable: truth(r, "nullable"),
        });
    }
    let mut last: Option<(String, String)> = None;
    for r in keys {
        let (fk, tbl) = (text(r, "fk"), text(r, "tbl"));
        let Some(&from) = at.get(&(schema.to_string(), tbl.clone())) else {
            continue;
        };
        let (col, ref_col) = (text(r, "col"), text(r, "ref_col"));
        let (ref_schema, ref_tbl) = (text(r, "ref_schema"), text(r, "ref_tbl"));
        let to = *at
            .entry((ref_schema.clone(), ref_tbl.clone()))
            .or_insert_with(|| {
                m.tables.push(Table {
                    schema: ref_schema,
                    name: ref_tbl,
                    columns: Vec::new(),
                    outside: true,
                });
                m.tables.len() - 1
            });
        let target = &mut m.tables[to];
        if target.outside && !target.columns.iter().any(|c| c.name == ref_col) {
            target.columns.push(Column {
                name: ref_col.clone(),
                ty: String::new(),
                pk: true,
                unique: false,
                nullable: false,
            });
        }
        let key = Some((tbl, fk));
        if key == last
            && let Some(l) = m.links.last_mut()
        {
            l.from_cols.push(col);
            l.to_cols.push(ref_col);
            continue;
        }
        last = key;
        m.links.push(Link {
            from,
            from_cols: vec![col],
            to,
            to_cols: vec![ref_col],
            guessed: false,
            one_to_one: false,
            optional: false,
        });
    }
    guess(&mut m);
    for l in &mut m.links {
        let cols = &m.tables[l.from].columns;
        let of = |c: &Column| l.from_cols.contains(&c.name);
        let pk: Vec<bool> = cols.iter().filter(|c| c.pk).map(of).collect();
        l.one_to_one = (!pk.is_empty() && pk.iter().all(|x| *x))
            || (l.from_cols.len() == 1 && cols.iter().any(|c| of(c) && c.unique));
        l.optional = cols.iter().any(|c| of(c) && c.nullable);
    }
    m
}

/// The names a table of many `word`s may have.
fn plurals(word: &str) -> [String; 4] {
    let ies = word
        .strip_suffix('y')
        .map_or_else(|| format!("{word}s"), |w| format!("{w}ies"));
    [word.into(), format!("{word}s"), format!("{word}es"), ies]
}

/// Many databases have no foreign keys, only columns named for what they
/// point at. `customer_id` links to `customers` (or, within `shop_orders`,
/// to `shop_customers`) when that table has a one-column primary key.
fn guess(m: &mut Model) {
    let by_name: HashMap<String, usize> = m
        .tables
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.outside && t.columns.iter().filter(|c| c.pk).count() == 1)
        .map(|(i, t)| (t.name.to_lowercase(), i))
        .collect();
    let mut found = Vec::new();
    for (from, t) in m.tables.iter().enumerate().filter(|(_, t)| !t.outside) {
        let prefix = crate::objects::prefix_key(&t.name, &[]);
        for c in &t.columns {
            let lower = c.name.to_lowercase();
            let Some(word) = lower.strip_suffix("_id").filter(|w| !w.is_empty()) else {
                continue;
            };
            let known = m
                .links
                .iter()
                .any(|l| l.from == from && l.from_cols.contains(&c.name));
            if known {
                continue;
            }
            let near = prefix
                .iter()
                .flat_map(|p| plurals(word).map(|w| format!("{p}_{w}")));
            let to = near
                .chain(plurals(word))
                .find_map(|n| by_name.get(&n).copied());
            let Some(to) = to else { continue };
            let Some(key) = m.tables[to].columns.iter().find(|c| c.pk) else {
                continue;
            };
            // (Its own key named for itself: `orders.order_id`.)
            if to == from && c.pk {
                continue;
            }
            found.push(Link {
                from,
                from_cols: vec![c.name.clone()],
                to,
                to_cols: vec![key.name.clone()],
                guessed: true,
                one_to_one: false,
                optional: false,
            });
        }
    }
    m.links.extend(found);
}

/// Tables that share a name prefix, drawn inside one circle.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub label: String,
    pub members: Vec<usize>,
}

/// The groups of the tables, by the sidebar's prefixes. The table a prefix
/// is named after belongs to it as well: `orders` with `order_items`.
pub fn groups(tables: &[Table], prefixes: &[String]) -> Vec<Group> {
    let mut keys: Vec<Option<String>> = tables
        .iter()
        .map(|t| {
            (!t.outside)
                .then(|| crate::objects::prefix_key(&t.name, prefixes))
                .flatten()
        })
        .collect();
    let mut heads: HashMap<String, String> = HashMap::new();
    for k in keys.iter().flatten() {
        for name in plurals(k) {
            heads.entry(name).or_insert_with(|| k.clone());
        }
    }
    for (key, t) in keys.iter_mut().zip(tables) {
        if key.is_none() && !t.outside {
            *key = heads.get(&t.name.to_lowercase()).cloned();
        }
    }
    let mut out: Vec<Group> = Vec::new();
    for (i, k) in keys.into_iter().enumerate() {
        let Some(k) = k else { continue };
        match out.iter_mut().find(|g| g.label == k) {
            Some(g) => g.members.push(i),
            None => out.push(Group {
                label: k,
                members: vec![i],
            }),
        }
    }
    out.retain(|g| g.members.len() > 1);
    out
}

/// A table's name without the prefix of the group it is in; whole when it
/// is the one the prefix is named after.
pub fn inner_name<'a>(name: &'a str, prefix: &str) -> &'a str {
    match name.split_at_checked(prefix.len()) {
        Some((head, rest)) if head.to_lowercase() == prefix => rest
            .strip_prefix('_')
            .filter(|r| !r.is_empty())
            .unwrap_or(name),
        _ => name,
    }
}

// ---- where everything goes ----

/// A box: its top left corner and size, in the diagram's own units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2., self.y + self.h / 2.)
    }
    pub fn hits(&self, o: &Rect, gap: f32) -> bool {
        self.x < o.x + o.w + gap
            && o.x < self.x + self.w + gap
            && self.y < o.y + o.h + gap
            && o.y < self.y + self.h + gap
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Circle {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

impl Circle {
    pub fn rect(&self) -> Rect {
        Rect {
            x: self.x - self.r,
            y: self.y - self.r,
            w: self.r * 2.,
            h: self.r * 2.,
        }
    }
}

/// Between two tables of a group, and between two groups: links need the
/// room to be followed.
const CARD_GAP: f32 = 34.;
const GROUP_GAP: f32 = 64.;
/// Between a group's circle and its tables.
const RIM: f32 = 26.;

/// The circle around a group's tables.
pub fn enclose(rects: impl Iterator<Item = Rect> + Clone) -> Circle {
    let corners: Vec<(f32, f32)> = rects
        .flat_map(|r| {
            [
                (r.x, r.y),
                (r.x + r.w, r.y),
                (r.x, r.y + r.h),
                (r.x + r.w, r.y + r.h),
            ]
        })
        .collect();
    if corners.is_empty() {
        return Circle::default();
    }
    let n = corners.len() as f32;
    let mut x = corners.iter().map(|c| c.0).sum::<f32>() / n;
    let mut y = corners.iter().map(|c| c.1).sum::<f32>() / n;
    let far = |x: f32, y: f32| {
        corners
            .iter()
            .map(|c| (c.0, c.1, (c.0 - x).hypot(c.1 - y)))
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .unwrap_or_default()
    };
    // Step towards the farthest corner, less each time: this closes in on
    // the smallest circle that holds them all.
    for i in 1..160 {
        let (fx, fy, _) = far(x, y);
        let step = 1. / (i as f32 + 1.);
        x += (fx - x) * step;
        y += (fy - y) * step;
    }
    Circle {
        x,
        y,
        r: far(x, y).2 + RIM,
    }
}

/// The order things are put down in: the most linked first, then always
/// the one with most links to what is down already (`size` breaks ties).
fn order(n: usize, links: &[(usize, usize)], size: impl Fn(usize) -> f32) -> Vec<usize> {
    let mut degree = vec![0usize; n];
    for &(a, b) in links {
        degree[a] += 1;
        degree[b] += 1;
    }
    let mut near = vec![0usize; n];
    let mut left: Vec<usize> = (0..n).collect();
    let mut out = Vec::with_capacity(n);
    while let Some(at) = (0..left.len()).max_by(|&a, &b| {
        let (a, b) = (left[a], left[b]);
        (near[a], degree[a])
            .cmp(&(near[b], degree[b]))
            .then(size(a).total_cmp(&size(b)))
            // (The first of equals.)
            .then(b.cmp(&a))
    }) {
        let i = left.swap_remove(at);
        for &(a, b) in links {
            if a == i {
                near[b] += 1;
            }
            if b == i {
                near[a] += 1;
            }
        }
        out.push(i);
    }
    out
}

/// The most tables that go in one ring; more are packed.
const RING: usize = 9;

/// The most linked table in the middle and the others in a ring around it,
/// each next to what it is linked to; turned to where the ring is smallest.
fn ring(size: &[(f32, f32)], links: &[(usize, usize)]) -> Vec<Rect> {
    // (Boxes are wider than tall: so is the ring.)
    const WIDE: f32 = 1.3;
    const TURNS: usize = 24;
    let order = order(size.len(), links, |i| size[i].1);
    let around = order.len().saturating_sub(1).max(1) as f32;
    let put = |r: f32, turn: f32| -> Vec<Rect> {
        let mut out = vec![Rect::default(); size.len()];
        for (k, &i) in order.iter().enumerate() {
            let a = turn + (k as f32 - 1.) / around * std::f32::consts::TAU;
            let (x, y) = match k {
                0 => (0., 0.),
                _ => (r * WIDE * a.cos(), r * a.sin()),
            };
            let (w, h) = size[i];
            out[i] = Rect {
                x: x - w / 2.,
                y: y - h / 2.,
                w,
                h,
            };
        }
        out
    };
    let clear =
        |at: &[Rect]| (0..at.len()).all(|i| at[..i].iter().all(|o| !o.hits(&at[i], CARD_GAP)));
    (0..TURNS)
        .map(|k| {
            let turn = k as f32 / TURNS as f32 * std::f32::consts::TAU;
            let mut r = 40.;
            loop {
                let at = put(r, turn);
                if clear(&at) {
                    break at;
                }
                r += 10.;
            }
        })
        .map(|at| (enclose(at.iter().copied()).r, at))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, at)| at)
        .unwrap_or_default()
}

/// A group's tables around its most linked one, as round as their boxes
/// allow. `size` of each; the places come back in the same order.
fn cluster(size: &[(f32, f32)], links: &[(usize, usize)]) -> Vec<Rect> {
    if size.len() <= RING {
        return ring(size, links);
    }
    const ANGLES: usize = 40;
    let mut out: Vec<Option<Rect>> = vec![None; size.len()];
    let mut placed: Vec<Rect> = Vec::new();
    let mut reached = 0f32;
    for i in order(size.len(), links, |i| size[i].1) {
        let (w, h) = size[i];
        let friends: Vec<(f32, f32)> = links
            .iter()
            .filter_map(|&(a, b)| match (a == i, b == i) {
                (true, false) => out[b],
                (false, true) => out[a],
                _ => None,
            })
            .map(|r| r.center())
            .collect();
        let mut r = if placed.is_empty() {
            0.
        } else {
            (reached - 160.).max(20.)
        };
        let rect = loop {
            let best = (0..ANGLES)
                .map(|k| {
                    let a = k as f32 / ANGLES as f32 * std::f32::consts::TAU;
                    let (x, y) = (r * a.cos(), r * a.sin());
                    let rect = Rect {
                        x: x - w / 2.,
                        y: y - h / 2.,
                        w,
                        h,
                    };
                    let pull: f32 = friends.iter().map(|f| (f.0 - x).hypot(f.1 - y)).sum();
                    // (Its far corner: what makes the circle grow.)
                    let reach = (x.abs() + w / 2.).hypot(y.abs() + h / 2.);
                    (rect, reach + pull * 0.35)
                })
                .filter(|(rect, _)| !placed.iter().any(|p| p.hits(rect, CARD_GAP)))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((rect, _)) = best {
                break rect;
            }
            r += 14.;
        };
        reached = r;
        placed.push(rect);
        out[i] = Some(rect);
    }
    out.into_iter().flatten().collect()
}

/// Circles near those they are linked to and clear of all others; wider
/// than tall, as the window is.
fn spread(radius: &[f32], links: &[(usize, usize)]) -> Vec<(f32, f32)> {
    const ANGLES: usize = 24;
    let mut out: Vec<Option<(f32, f32)>> = vec![None; radius.len()];
    let mut placed: Vec<usize> = Vec::new();
    let far = |dx: f32, dy: f32| dx.hypot(dy * 1.5);
    // The placed circles by square of a grid so coarse that two that touch
    // are never more than one square apart.
    let coarse = radius.iter().copied().fold(0., f32::max) * 2. + GROUP_GAP;
    let square = |x: f32, y: f32| ((x / coarse).floor() as i32, (y / coarse).floor() as i32);
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for i in order(radius.len(), links, |i| radius[i]) {
        let friends: Vec<(f32, f32)> = links
            .iter()
            .filter_map(|&(a, b)| match (a == i, b == i) {
                (true, false) => out[b],
                (false, true) => out[a],
                _ => None,
            })
            .collect();
        let mut best = ((0., 0.), f32::MAX);
        for &p in &placed {
            let Some((px, py)) = out[p] else { continue };
            let away = radius[p] + radius[i] + GROUP_GAP;
            for k in 0..ANGLES {
                let a = k as f32 / ANGLES as f32 * std::f32::consts::TAU;
                let (x, y) = (px + away * a.cos(), py + away * a.sin());
                let pull: f32 = friends.iter().map(|f| far(f.0 - x, f.1 - y)).sum::<f32>()
                    / friends.len().max(1) as f32;
                let cost = pull + 0.6 * far(x, y);
                let clear = || {
                    let (sx, sy) = square(x, y);
                    (sx - 1..=sx + 1)
                        .flat_map(|u| (sy - 1..=sy + 1).map(move |v| (u, v)))
                        .filter_map(|s| grid.get(&s))
                        .flatten()
                        .all(|&q| {
                            out[q].is_none_or(|(qx, qy)| {
                                (qx - x).hypot(qy - y) + 1. >= radius[q] + radius[i] + GROUP_GAP
                            })
                        })
                };
                if cost < best.1 && clear() {
                    best = ((x, y), cost);
                }
            }
        }
        out[i] = Some(best.0);
        placed.push(i);
        grid.entry(square(best.0.0, best.0.1)).or_default().push(i);
    }
    out.into_iter().flatten().collect()
}

/// Where each table goes: groups as circles, the tables of none on their
/// own beside what they are linked to, and those linked to nothing in rows
/// underneath. `size` of each table's box; `links` between tables.
pub fn layout(size: &[(f32, f32)], links: &[(usize, usize)], groups: &[Group]) -> Vec<Rect> {
    let mut linked = vec![false; size.len()];
    for &(a, b) in links.iter().filter(|(a, b)| a != b) {
        linked[a] = true;
        linked[b] = true;
    }
    // What is put down as one piece: a group, or a table of none.
    let mut pieces: Vec<Vec<usize>> = groups.iter().map(|g| g.members.clone()).collect();
    let grouped: std::collections::HashSet<usize> = pieces.iter().flatten().copied().collect();
    let (alone, loose): (Vec<usize>, Vec<usize>) = (0..size.len())
        .filter(|i| !grouped.contains(i))
        .partition(|&i| linked[i]);
    pieces.extend(alone.into_iter().map(|i| vec![i]));

    let mut piece_of = vec![usize::MAX; size.len()];
    let mut slot = vec![0; size.len()];
    for (p, members) in pieces.iter().enumerate() {
        for (s, &i) in members.iter().enumerate() {
            piece_of[i] = p;
            slot[i] = s;
        }
    }
    let mut inside: Vec<Vec<(usize, usize)>> = vec![Vec::new(); pieces.len()];
    let mut between = Vec::new();
    for &(a, b) in links.iter().filter(|(a, b)| a != b) {
        if piece_of[a] == piece_of[b] {
            inside[piece_of[a]].push((slot[a], slot[b]));
        } else {
            between.push((piece_of[a], piece_of[b]));
        }
    }
    let local: Vec<(Vec<Rect>, Circle)> = pieces
        .iter()
        .zip(&inside)
        .map(|(members, links)| {
            let sizes: Vec<(f32, f32)> = members.iter().map(|&i| size[i]).collect();
            let rects = cluster(&sizes, links);
            let around = enclose(rects.iter().copied());
            (rects, around)
        })
        .collect();
    let radius: Vec<f32> = local.iter().map(|(_, c)| c.r).collect();
    let centers = spread(&radius, &between);

    let mut out = vec![Rect::default(); size.len()];
    let mut all: Option<Rect> = None;
    for ((members, (rects, c)), at) in pieces.iter().zip(&local).zip(&centers) {
        for (&i, r) in members.iter().zip(rects) {
            out[i] = Rect {
                x: r.x - c.x + at.0,
                y: r.y - c.y + at.1,
                ..*r
            };
        }
        let round = Circle {
            x: at.0,
            y: at.1,
            r: c.r,
        }
        .rect();
        all = Some(all.map_or(round, |a| a.union(&round)));
    }
    // The rows underneath, as wide as the rest (or about square).
    let area: f32 = loose
        .iter()
        .map(|&i| (size[i].0 + 34.) * (size[i].1 + 34.))
        .sum();
    let width = all.map_or(0., |a| a.w).max((area * 1.8).sqrt());
    let left = all.map_or(0., |a| a.x);
    let (mut x, mut y) = (left, all.map_or(0., |a| a.y + a.h + GROUP_GAP));
    let mut tall = 0f32;
    for i in loose {
        let (w, h) = size[i];
        if x > left && x + w > left + width {
            x = left;
            y += tall + CARD_GAP;
            tall = 0.;
        }
        out[i] = Rect { x, y, w, h };
        x += w + CARD_GAP;
        tall = tall.max(h);
    }
    out
}

/// A link's line: from the side of one box to the side of another, leaving
/// and arriving level. `+1` = a right side, `-1` = a left one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub a: (f32, f32),
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub b: (f32, f32),
    pub a_side: f32,
    pub b_side: f32,
}

impl Curve {
    /// Between two boxes, at the heights `ya` and `yb` of the columns.
    pub fn between(a: &Rect, ya: f32, b: &Rect, yb: f32) -> Curve {
        const CLEAR: f32 = 30.;
        let (a_side, b_side) = if b.x > a.x + a.w + CLEAR {
            (1., -1.)
        } else if b.x + b.w + CLEAR < a.x {
            (-1., 1.)
        } else {
            // One over the other (or a table's link to itself): out and
            // back on the same side.
            (1., 1.)
        };
        let edge = |r: &Rect, side: f32| if side > 0. { r.x + r.w } else { r.x };
        let (xa, xb) = (edge(a, a_side), edge(b, b_side));
        let bend = if a_side == b_side {
            46. + (yb - ya).abs() * 0.12
        } else {
            ((xb - xa).abs() * 0.5).clamp(36., 220.)
        };
        // (Both controls as far out as the box that reaches farther.)
        let out = xa.max(xb) + bend;
        let (xc1, xc2) = if a_side == b_side {
            (out, out)
        } else {
            (xa + a_side * bend, xb + b_side * bend)
        };
        Curve {
            a: (xa, ya),
            c1: (xc1, ya),
            c2: (xc2, yb),
            b: (xb, yb),
            a_side,
            b_side,
        }
    }

    /// The point `t` (0 to 1) of the way along.
    pub fn at(&self, t: f32) -> (f32, f32) {
        let u = 1. - t;
        let mix = |a: f32, b: f32, c: f32, d: f32| {
            u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
        };
        (
            mix(self.a.0, self.c1.0, self.c2.0, self.b.0),
            mix(self.a.1, self.c1.1, self.c2.1, self.b.1),
        )
    }

    /// A box that holds the whole line.
    pub fn bounds(&self) -> Rect {
        let xs = [self.a.0, self.c1.0, self.c2.0, self.b.0];
        let ys = [self.a.1, self.c1.1, self.c2.1, self.b.1];
        let low = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
        let high = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
        Rect {
            x: low(xs),
            y: low(ys),
            w: high(xs) - low(xs),
            h: high(ys) - low(ys),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn col(tbl: &str, col: &str, pk: bool) -> Value {
        json!({"tbl": tbl, "col": col, "ty": "int", "nullable": 0, "pk": i32::from(pk), "uniq": 0})
    }

    fn key(fk: &str, tbl: &str, col: &str, to: (&str, &str, &str)) -> Value {
        json!({"fk": fk, "tbl": tbl, "col": col,
               "ref_schema": to.0, "ref_tbl": to.1, "ref_col": to.2})
    }

    fn named(names: &[&str]) -> Vec<Table> {
        let rows: Vec<Value> = names.iter().map(|n| col(n, "id", true)).collect();
        model("app", &rows, &[]).tables
    }

    fn members(names: &[&str], prefixes: &[&str]) -> Vec<(String, Vec<String>)> {
        let tables = named(names);
        let prefixes: Vec<String> = prefixes.iter().map(|p| p.to_string()).collect();
        groups(&tables, &prefixes)
            .into_iter()
            .map(|g| {
                let of = g.members.iter().map(|&i| tables[i].name.clone()).collect();
                (g.label, of)
            })
            .collect()
    }

    #[test]
    fn inner_names_drop_the_prefix_only() {
        assert_eq!(inner_name("order_items", "order"), "items");
        assert_eq!(inner_name("Order_Items", "order"), "Items");
        assert_eq!(inner_name("orders", "order"), "orders");
        assert_eq!(inner_name("order", "order"), "order");
        assert_eq!(inner_name("order_", "order"), "order_");
        assert_eq!(inner_name("né", "né_x"), "né");
    }

    #[test]
    fn a_composite_key_is_one_link() {
        let cols = [
            col("a", "x", true),
            col("a", "y", true),
            col("b", "ax", false),
            col("b", "ay", false),
        ];
        let keys = [
            key("b_a", "b", "ax", ("app", "a", "x")),
            key("b_a", "b", "ay", ("app", "a", "y")),
        ];
        let m = model("app", &cols, &keys);
        assert_eq!(m.links.len(), 1);
        assert_eq!(m.links[0].from_cols, ["ax", "ay"]);
        assert_eq!(m.links[0].to_cols, ["x", "y"]);
        assert!(!m.links[0].one_to_one);
    }

    #[test]
    fn a_link_from_the_whole_primary_key_is_one_to_one() {
        let cols = [col("a", "id", true), col("b", "a_id", true)];
        let m = model("app", &cols, &[key("k", "b", "a_id", ("app", "a", "id"))]);
        assert!(m.links[0].one_to_one);
        // Half of a primary key is not unique.
        let cols = [
            col("a", "id", true),
            col("b", "a_id", true),
            col("b", "n", true),
        ];
        let m = model("app", &cols, &[key("k", "b", "a_id", ("app", "a", "id"))]);
        assert!(!m.links[0].one_to_one);
    }

    #[test]
    fn a_table_of_another_schema_shows_with_what_is_pointed_at() {
        let cols = [col("orders", "user_ref", false)];
        let keys = [key("k", "orders", "user_ref", ("auth", "users", "id"))];
        let m = model("app", &cols, &keys);
        assert_eq!(m.tables.len(), 2);
        assert!(m.tables[1].outside);
        assert_eq!(m.tables[1].schema, "auth");
        assert_eq!(m.tables[1].columns[0].name, "id");
    }

    #[test]
    fn links_are_guessed_from_names_only_where_no_key_says() {
        let cols = [
            col("customers", "id", true),
            col("shop_customers", "id", true),
            col("shop_orders", "id", true),
            col("shop_orders", "customer_id", false),
            col("visits", "customer_id", false),
            col("visits", "device_id", false),
        ];
        let m = model("app", &cols, &[]);
        let pairs: Vec<(&str, &str)> = m
            .links
            .iter()
            .map(|l| (m.tables[l.from].name.as_str(), m.tables[l.to].name.as_str()))
            .collect();
        // Its own prefix first; nothing for `device_id`.
        assert_eq!(
            pairs,
            [("shop_orders", "shop_customers"), ("visits", "customers")]
        );
        assert!(m.links.iter().all(|l| l.guessed));

        let real = [key(
            "k",
            "visits",
            "customer_id",
            ("app", "customers", "id"),
        )];
        let m = model("app", &cols, &real);
        let visits: Vec<bool> = m
            .links
            .iter()
            .filter(|l| m.tables[l.from].name == "visits")
            .map(|l| l.guessed)
            .collect();
        assert_eq!(visits, [false]);
    }

    #[test]
    fn a_group_takes_in_the_table_it_is_named_after() {
        assert_eq!(
            members(
                &["ai_chats", "ai_messages", "order_items", "orders", "tags"],
                &[]
            ),
            [
                ("ai".into(), vec!["ai_chats".into(), "ai_messages".into()]),
                ("order".into(), vec!["order_items".into(), "orders".into()]),
            ]
        );
    }

    #[test]
    fn the_prefixes_of_the_settings_decide() {
        let names = ["ai_chats", "ai_messages", "bill_lines", "bill_runs"];
        let got = members(&names, &["bill"]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "bill");
    }

    #[test]
    fn nothing_overlaps_and_circles_hold_their_tables() {
        // Five groups of nine, some loose tables, links all over.
        let n = 60;
        let size: Vec<(f32, f32)> = (0..n)
            .map(|i| (230., 60. + (i * 37 % 11) as f32 * 22.))
            .collect();
        let groups: Vec<Group> = (0..5)
            .map(|g| Group {
                label: format!("g{g}"),
                members: (g * 9..g * 9 + 9).collect(),
            })
            .collect();
        let links: Vec<(usize, usize)> = (1..52).map(|i| (i, i * 7 % i)).collect();
        let at = layout(&size, &links, &groups);
        for i in 0..n {
            assert_eq!((at[i].w, at[i].h), size[i]);
            for j in 0..i {
                assert!(!at[i].hits(&at[j], 10.), "{i} on {j}");
            }
        }
        let circles: Vec<Circle> = groups
            .iter()
            .map(|g| enclose(g.members.iter().map(|&i| at[i])))
            .collect();
        for (g, c) in groups.iter().zip(&circles) {
            for (i, r) in at.iter().enumerate() {
                let (x, y) = r.center();
                let inside = (x - c.x).hypot(y - c.y) < c.r;
                assert_eq!(inside, g.members.contains(&i), "table {i} of {}", g.label);
            }
        }
        for (i, a) in circles.iter().enumerate() {
            for b in &circles[..i] {
                assert!((a.x - b.x).hypot(a.y - b.y) > a.r + b.r);
            }
        }
    }

    #[test]
    fn an_empty_schema_lays_out() {
        assert!(layout(&[], &[], &[]).is_empty());
    }

    #[test]
    fn a_line_starts_and_ends_on_the_facing_sides() {
        let a = Rect {
            x: 0.,
            y: 0.,
            w: 100.,
            h: 50.,
        };
        let b = Rect {
            x: 300.,
            y: 80.,
            w: 100.,
            h: 50.,
        };
        let c = Curve::between(&a, 20., &b, 100.);
        assert_eq!((c.at(0.), c.at(1.)), ((100., 20.), (300., 100.)));
        let back = Curve::between(&b, 100., &a, 20.);
        assert_eq!((back.a.0, back.b.0), (300., 100.));
        // Above one another: both ends on the right.
        let under = Rect {
            x: 10.,
            y: 200.,
            w: 100.,
            h: 50.,
        };
        let c = Curve::between(&a, 20., &under, 210.);
        assert_eq!((c.a_side, c.b_side), (1., 1.));
        assert!(c.at(0.5).0 > 110.);
    }
}
