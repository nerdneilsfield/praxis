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

/// An unused nickname, or nothing when every candidate is taken.
/// A session with a parent that already has a name gets one more word.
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
    let free = match parent_name.as_deref() {
        Some(parent) => PLANTS
            .iter()
            .map(|word| format!("{parent}-{word}"))
            .filter(|name| !taken.contains(name))
            .collect::<Vec<_>>(),
        None => FRUITS
            .iter()
            .flat_map(|fruit| {
                ANIMALS
                    .iter()
                    .map(move |animal| format!("{fruit}-{animal}"))
            })
            .filter(|name| !taken.contains(name))
            .collect(),
    };
    if free.is_empty() {
        return Ok(None);
    }
    let index = (rand::random::<u64>() as usize) % free.len();
    Ok(Some(free[index].clone()))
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
