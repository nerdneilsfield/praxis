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

/// A nickname that no session currently holds.
/// A session with a parent that already has a name gets one more word.
/// When every candidate is taken, the least recently active holder is cleared
/// and its name is reused. Events have no timestamp; the last event's `rowid`
/// is the write order `summaries` already sorts by, then the session's own `rowid`.
pub(crate) fn allocate(tx: &Connection, parent: Option<&str>) -> Result<Option<String>> {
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
    let free: Vec<&String> = candidates
        .iter()
        .filter(|name| !taken.contains(name.as_str()))
        .collect();
    if !free.is_empty() {
        let index = (rand::random::<u64>() as usize) % free.len();
        return Ok(Some(free[index].clone()));
    }
    let wanted: HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let mut stmt = tx.prepare(
        "SELECT id, name FROM sessions WHERE name IS NOT NULL \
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
    let (id, name) = found.ok_or("nickname candidates are taken but no session holds one")?;
    tx.execute("UPDATE sessions SET name=NULL WHERE id=?1", [&id])?;
    Ok(Some(name))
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
