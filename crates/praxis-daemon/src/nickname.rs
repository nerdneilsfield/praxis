//! A short unused name for a session that was created without one.

use crate::Result;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;

pub(crate) const FRUITS: &[&str] = &[
    "apple",
    "apricot",
    "avocado",
    "banana",
    "blackberry",
    "blueberry",
    "boysenberry",
    "cantaloupe",
    "cherry",
    "coconut",
    "cranberry",
    "currant",
    "date",
    "dragonfruit",
    "durian",
    "elderberry",
    "fig",
    "gooseberry",
    "grape",
    "grapefruit",
    "guava",
    "honeydew",
    "jackfruit",
    "kiwi",
    "kumquat",
    "lemon",
    "lime",
    "longan",
    "lychee",
    "mandarin",
    "mango",
    "melon",
    "mulberry",
    "nectarine",
    "olive",
    "orange",
    "papaya",
    "peach",
    "pear",
    "persimmon",
    "pineapple",
    "plantain",
    "plum",
    "pomegranate",
    "quince",
    "rambutan",
    "raspberry",
    "starfruit",
    "strawberry",
    "tangerine",
];

pub(crate) const ANIMALS: &[&str] = &[
    "badger", "beaver", "bison", "camel", "civet", "crane", "dolphin", "eagle", "falcon", "ferret",
    "finch", "fox", "gecko", "hare", "heron", "ibis", "jaguar", "koala", "lark", "lemur", "llama",
    "lynx", "mink", "mole", "moose", "newt", "okapi", "otter", "owl", "panda", "penguin", "puffin",
    "quail", "rabbit", "raven", "seal", "shrew", "sparrow", "stoat", "swan", "tapir", "tiger",
    "turtle", "vole", "walrus", "weasel", "wolf", "wren", "yak", "zebra",
];

pub(crate) const PLANTS: &[&str] = &[
    "aster",
    "azalea",
    "basil",
    "begonia",
    "camellia",
    "cedar",
    "clover",
    "crocus",
    "dahlia",
    "daisy",
    "elm",
    "fern",
    "fuchsia",
    "geranium",
    "heather",
    "holly",
    "iris",
    "ivy",
    "jasmine",
    "juniper",
    "laurel",
    "lavender",
    "lily",
    "magnolia",
    "maple",
    "marigold",
    "mint",
    "moss",
    "nasturtium",
    "oleander",
    "orchid",
    "pansy",
    "peony",
    "pine",
    "poppy",
    "primrose",
    "reed",
    "rose",
    "rosemary",
    "sage",
    "snapdragon",
    "tansy",
    "thyme",
    "tulip",
    "verbena",
    "violet",
    "willow",
    "wisteria",
    "yarrow",
    "zinnia",
];

fn available(tx: &Connection, parent: Option<&str>) -> Result<(Vec<String>, Vec<String>)> {
    let parent_name: Option<String> = match parent {
        Some(id) => tx
            .query_row("SELECT name FROM sessions WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .flatten()
            .filter(|name: &String| !name.is_empty()),
        None => None,
    };
    let mut stmt = tx.prepare("SELECT name FROM sessions WHERE name IS NOT NULL")?;
    let taken: HashSet<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);
    let candidates: Vec<String> = match parent_name.as_deref() {
        Some(parent) => PLANTS
            .iter()
            .map(|word| format!("{parent}-{word}"))
            .collect(),
        None => FRUITS
            .iter()
            .flat_map(|fruit| {
                ANIMALS
                    .iter()
                    .map(move |animal| format!("{fruit}-{animal}"))
            })
            .collect(),
    };
    let (free, used) = candidates
        .into_iter()
        .partition(|name| !taken.contains(name));
    Ok((free, used))
}

/// A nickname that no session currently holds.
/// A session with a parent that already has a name gets one more word.
/// When every candidate is taken, the least recently active holder is cleared
/// and its name is reused. Events have no timestamp; the last event's `rowid`
/// is the write order `summaries` already sorts by, then the session's own `rowid`.
pub(crate) fn allocate(tx: &Connection, parent: Option<&str>) -> Result<Option<String>> {
    let (mut free, candidates) = available(tx, parent)?;
    if !free.is_empty() {
        let index = (rand::random::<u64>() as usize) % free.len();
        return Ok(Some(free.swap_remove(index)));
    }
    let wanted: HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let mut stmt = tx.prepare(
        "SELECT id, name FROM sessions WHERE name IS NOT NULL AND manual_name=0 \
         ORDER BY COALESCE((SELECT MAX(rowid) FROM events WHERE session_id=sessions.id),0), rowid",
    )?;
    let mut rows = stmt.query([])?;
    let found = loop {
        let Some(row) = rows.next()? else {
            break None;
        };
        let name: String = row.get(1)?;
        if wanted.contains(name.as_str()) {
            break Some((row.get::<_, String>(0)?, name));
        }
    };
    drop(rows);
    drop(stmt);
    let Some((id, name)) = found else {
        return Ok(None);
    };
    tx.execute("UPDATE sessions SET name=NULL WHERE id=?1", [&id])?;
    Ok(Some(name))
}

/// Repair old imports and forks only while unused root names remain. Do not
/// rotate an exhausted pool on every restart or touch explicitly named rows.
pub(crate) fn fill_missing(state: &std::path::Path) -> Result<()> {
    let mut db = crate::history::connect(state)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Only legacy rows lack provenance. Require the actual parent prefix for child nicknames.
    let legacy = tx
        .prepare(
            "SELECT s.id, s.name, p.name, s.bot_instructions IS NOT NULL FROM sessions s
             LEFT JOIN sessions p ON p.id=s.parent_session
             WHERE s.manual_name IS NULL AND s.name IS NOT NULL",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, name, parent, bot) in legacy {
        let generated = name.rsplit_once('-').is_some_and(|(base, word)| {
            match parent.as_deref() {
                Some(prefix) => base == prefix && PLANTS.contains(&word),
                None => FRUITS.contains(&base) && ANIMALS.contains(&word),
            }
        });
        tx.execute(
            "UPDATE sessions SET manual_name=?2 WHERE id=?1",
            rusqlite::params![id, bot || !generated],
        )?;
    }
    let missing=tx.prepare("SELECT id FROM sessions WHERE name IS NULL AND parent_session IS NULL AND bot_instructions IS NULL AND archived_at IS NULL ORDER BY rowid DESC")?
        .query_map([],|row|row.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if !missing.is_empty() {
        let mut free = available(&tx, None)?.0;
        use rand::seq::SliceRandom;
        free.shuffle(&mut rand::rng());
        for (id, name) in missing.into_iter().zip(free) {
            tx.execute("UPDATE sessions SET name=?2, manual_name=0 WHERE id=?1", [id, name])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_list_has_about_fifty_words() {
        for list in [FRUITS, ANIMALS, PLANTS] {
            assert_eq!(list.len(), 50, "{}", list.len());
            assert!(list.iter().all(|word| {
                !word.is_empty()
                    && !word.contains('-')
                    && word.chars().all(|ch| ch.is_ascii_lowercase())
            }));
            assert_eq!(
                list.iter().collect::<std::collections::HashSet<_>>().len(),
                list.len()
            );
        }
    }
}
