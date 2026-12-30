//! What rAthena's web server kept for newer clients.

use std::collections::BTreeMap;

use sqlx::mysql::MySqlConnection;
use sqlx::{MySql, QueryBuilder};

use super::source::Source;

/// Emblems have up to 50,000 bytes, and a statement can hold 16 MB.
const AT_ONCE: usize = 100;

type Key = (&'static str, u32, u32, u32);

/// By kind, owner, character and number: version and data.
#[derive(Default)]
pub struct Web(BTreeMap<Key, (u32, Vec<u8>)>);

impl Web {
    pub async fn read(source: &mut Source) -> anyhow::Result<Self> {
        let mut all = BTreeMap::new();
        // Names of worlds are not used here, so there is one entry for all.
        for row in source.all("guild_emblems", "", "ORDER BY version").await? {
            let picture = row.bytes("file_data");
            if !picture.is_empty() {
                all.insert(("emblem", row.id("guild_id"), 0, 0), (row.id("version").max(1), picture));
            }
        }
        for (table, kind) in [("user_configs", "user"), ("char_configs", "character"), ("merchant_configs", "shop")] {
            for row in source.all(table, "", "").await? {
                let character = if kind == "user" { 0 } else { row.id("char_id") };
                let number = if kind == "shop" { row.id("store_type") } else { 0 };
                let data = row.text("data");
                if serde_json::from_str::<serde_json::Value>(&data).is_ok_and(|d| d.is_object()) {
                    all.insert((kind, row.id("account_id"), character, number), (1, data.into_bytes()));
                }
            }
        }
        Ok(Self(all))
    }

    /// Only what belongs to someone who was taken over.
    pub async fn write(
        self,
        db: &mut MySqlConnection,
        belongs: impl Fn(&str, u32, u32) -> bool,
    ) -> anyhow::Result<usize> {
        let kept: Vec<_> = self.0.into_iter().filter(|((kind, owner, id, _), _)| belongs(kind, *owner, *id)).collect();
        for part in kept.chunks(AT_ONCE) {
            let mut query =
                QueryBuilder::<MySql>::new("INSERT INTO web_data (kind, owner, character_id, number, version, data) ");
            query.push_values(part, |mut row, ((kind, owner, character, number), (version, data))| {
                row.push_bind(*kind).push_bind(owner).push_bind(character).push_bind(number);
                row.push_bind(version).push_bind(&data[..]);
            });
            query.build().execute(&mut *db).await?;
        }
        Ok(kept.len())
    }
}
