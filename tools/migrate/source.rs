//! Reads rAthena's database, and never writes to it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, ensure};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow};
use sqlx::{ConnectOptions, MySql, QueryBuilder, Row as _};

/// Items are read in parts, as a server can have millions.
const PART: usize = 20_000;

pub struct Source {
    db: MySqlConnection,
    /// Each table, and the number its next entry would get.
    tables: BTreeMap<String, u64>,
    /// Tables nobody asked for yet.
    unread: BTreeSet<String>,
    missing: Arc<Mutex<BTreeSet<String>>>,
}

/// An entry of a table. What an older rAthena does not have yet counts as
/// zero or empty, and is noted.
pub struct Row {
    row: MySqlRow,
    table: &'static str,
    missing: Arc<Mutex<BTreeSet<String>>>,
}

impl Source {
    pub async fn open(url: &str) -> anyhow::Result<Self> {
        let options: MySqlConnectOptions = url.parse().context("the address of rAthena's database is not valid")?;
        let mut db = options.connect().await.context("connecting to rAthena's database")?;
        // The database itself refuses to write from here on. Its dates are in
        // the time zone of the server, while our connections use UTC.
        for command in [
            "SET SESSION time_zone = @@global.time_zone",
            "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY",
        ] {
            sqlx::raw_sql(command).execute(&mut db).await?;
        }
        let query = "SELECT CAST(table_name AS CHAR) AS name, CAST(COALESCE(auto_increment, 0) AS UNSIGNED) AS next \
                     FROM information_schema.tables WHERE table_schema = DATABASE()";
        let mut tables: BTreeMap<String, u64> = BTreeMap::new();
        for row in sqlx::query(query).fetch_all(&mut db).await? {
            tables.insert(row.try_get("name")?, row.try_get("next")?);
        }
        for table in ["login", "char", "inventory"] {
            ensure!(tables.contains_key(table), "this is not a database of rAthena: it has no table `{table}`");
        }
        // The clans themselves are part of the rules.
        let unread = tables.keys().filter(|table| !table.starts_with("clan")).cloned().collect();
        Ok(Self { db, tables, unread, missing: Arc::default() })
    }

    /// The highest number that a table ever gave out.
    pub fn last(&self, table: &str) -> u64 {
        self.tables.get(table).map_or(0, |next| next.saturating_sub(1))
    }

    /// Everything in a table; `more` are values to work out, `order` is an
    /// `ORDER BY`.
    pub async fn all(
        &mut self,
        table: &'static str,
        more: &'static str,
        order: &'static str,
    ) -> anyhow::Result<Vec<Row>> {
        if !self.found(table) {
            return Ok(Vec::new());
        }
        let mut query = QueryBuilder::<MySql>::new("SELECT *");
        query.push(more).push(" FROM `").push(table).push("` ").push(order);
        let rows = query.build().fetch_all(&mut self.db).await.with_context(|| format!("reading `{table}`"))?;
        Ok(rows.into_iter().map(|row| Row { row, table, missing: self.missing.clone() }).collect())
    }

    /// Entries grouped by the number in one of their columns.
    pub async fn grouped(
        &mut self,
        table: &'static str,
        by: &'static str,
        order: &'static str,
    ) -> anyhow::Result<HashMap<u32, Vec<Row>>> {
        let mut groups: HashMap<u32, Vec<Row>> = HashMap::new();
        for row in self.all(table, "", order).await? {
            groups.entry(row.id(by)).or_default().push(row);
        }
        Ok(groups)
    }

    /// Like `grouped`, for tables that are too large to hold as they are.
    pub async fn converted<T>(
        &mut self,
        table: &'static str,
        by: &'static str,
        convert: fn(&Row) -> T,
    ) -> anyhow::Result<HashMap<u32, Vec<T>>> {
        let mut groups: HashMap<u32, Vec<T>> = HashMap::new();
        let mut last = 0;
        while self.found(table) {
            let mut query = QueryBuilder::<MySql>::new("SELECT * FROM `");
            query.push(table).push("` WHERE id > ").push_bind(last).push(" ORDER BY id LIMIT ").push(PART.to_string());
            let rows = query.build().fetch_all(&mut self.db).await.with_context(|| format!("reading `{table}`"))?;
            let count = rows.len();
            for row in rows {
                let row = Row { row, table, missing: self.missing.clone() };
                last = row.number("id");
                groups.entry(row.id(by)).or_default().push(convert(&row));
            }
            if count < PART {
                break;
            }
        }
        Ok(groups)
    }

    fn found(&mut self, table: &'static str) -> bool {
        self.unread.remove(table);
        let found = self.tables.contains_key(table);
        if !found {
            self.missing.lock().unwrap_or_else(PoisonError::into_inner).insert(format!("`{table}`"));
        }
        found
    }

    /// Tables with entries that nobody asked for.
    pub async fn left_over(&mut self) -> anyhow::Result<Vec<(String, i64)>> {
        let mut left = Vec::new();
        for table in std::mem::take(&mut self.unread) {
            let mut query = QueryBuilder::<MySql>::new("SELECT COUNT(*) FROM `");
            query.push(table.replace('`', "``")).push("`");
            let count: i64 = query.build_query_scalar().fetch_one(&mut self.db).await?;
            if count > 0 {
                left.push((table, count));
            }
        }
        Ok(left)
    }

    /// Tables and columns this version of rAthena does not have, or that hold
    /// something else.
    pub fn missing(&self) -> Vec<String> {
        self.missing.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }
}

impl Row {
    pub fn number(&self, column: &str) -> i64 {
        // Whether a column has a sign depends on the version of rAthena.
        match self.row.try_get::<Option<i64>, _>(column) {
            Ok(number) => number.unwrap_or(0),
            Err(sqlx::Error::ColumnNotFound(_)) => self.lacks(column),
            Err(_) => {
                let number = self.row.try_get::<Option<u64>, _>(column).unwrap_or_else(|_| self.lacks(column));
                number.map_or(0, |n| i64::try_from(n).unwrap_or(i64::MAX))
            }
        }
    }

    /// A number for a field of 32 bits.
    pub fn small(&self, column: &str) -> i64 {
        self.number(column).clamp(i32::MIN.into(), i32::MAX.into())
    }

    /// The number of something; zero, which is nothing, if it cannot be one.
    pub fn id(&self, column: &str) -> u32 {
        u32::try_from(self.number(column)).unwrap_or(0)
    }

    pub fn text(&self, column: &str) -> String {
        match self.row.try_get::<Option<String>, _>(column) {
            Ok(text) => text.unwrap_or_default(),
            Err(sqlx::Error::ColumnNotFound(_)) => self.lacks(column),
            Err(_) => {
                let bytes = self.row.try_get_unchecked::<Option<Vec<u8>>, _>(column).ok().flatten();
                String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned()
            }
        }
    }

    pub fn bytes(&self, column: &str) -> Vec<u8> {
        match self.row.try_get_unchecked::<Option<Vec<u8>>, _>(column) {
            Ok(bytes) => bytes.unwrap_or_default(),
            Err(_) => self.lacks(column),
        }
    }

    fn lacks<T: Default>(&self, column: &str) -> T {
        let name = format!("`{}`.`{column}`", self.table);
        self.missing.lock().unwrap_or_else(PoisonError::into_inner).insert(name);
        T::default()
    }
}

/// The bytes that rAthena got from the client. It tells the database that
/// they are Latin letters, whatever they are.
pub fn client_bytes(text: &str) -> Vec<u8> {
    const FROM_0X80: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    let byte = |c: char| match u32::from(c) {
        code @ (0..0x80 | 0xa0..0x100) => Some(code as u8),
        _ => FROM_0X80.chars().position(|known| known == c).map(|at| 0x80 + at as u8),
    };
    text.chars().map(byte).collect::<Option<Vec<u8>>>().unwrap_or_else(|| text.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::client_bytes;

    #[test]
    fn letters_become_what_the_client_sent() {
        assert_eq!(client_bytes("Zoë €Ÿ"), b"Zo\xeb \x80\x9f");
        assert_eq!(client_bytes("검사"), "검사".as_bytes());
    }
}
