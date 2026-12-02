// SPDX-License-Identifier: Apache-2.0
//! Finding an agent by what someone typed: its name or its id (or the
//! start of its id). Two agents matching the same words is an error that
//! lists both, never a guess.

use std::fmt;

use crate::instance::Instance;

/// Why no single agent was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    NotFound {
        selector: String,
    },
    Ambiguous {
        selector: String,
        /// `(id, name, where)` of each match.
        matches: Vec<(String, String, String)>,
    },
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetError::NotFound { selector } => {
                write!(f, "no agent matching {selector:?}")
            }
            TargetError::Ambiguous { selector, matches } => {
                writeln!(
                    f,
                    "{} agents match {selector:?}; use the id instead:",
                    matches.len()
                )?;
                let lines: Vec<String> = matches
                    .iter()
                    .map(|(id, name, place)| format!("  {id}  {name}  ({place})"))
                    .collect();
                f.write_str(&lines.join("\n"))
            }
        }
    }
}

impl std::error::Error for TargetError {}

/// The shortest start of an id that may be typed instead of all of it.
const MIN_PREFIX: usize = 4;

/// Something with an id and a name that can be picked by either.
pub trait Named {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn place(&self) -> String {
        "this computer".into()
    }
}

impl Named for Instance {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
}

/// Pick one of `items` by `selector`, in this order: the exact id; the
/// exact name; the name ignoring case; the start of an id. A step with
/// several matches is ambiguous; a step with none falls through to the next.
pub fn find<'a, T: Named>(items: &'a [T], selector: &str) -> Result<&'a T, TargetError> {
    let selector_trim = selector.trim();
    if let Some(found) = items.iter().find(|i| i.id() == selector_trim) {
        return Ok(found);
    }
    let lower = selector_trim.to_lowercase();
    let steps: [&dyn Fn(&T) -> bool; 3] = [
        &|i: &T| i.name() == selector_trim,
        &|i: &T| i.name().to_lowercase() == lower,
        &|i: &T| selector_trim.len() >= MIN_PREFIX && i.id().starts_with(selector_trim),
    ];
    for step in steps {
        let matches: Vec<&T> = items.iter().filter(|i| step(i)).collect();
        match matches.len() {
            0 => continue,
            1 => return Ok(matches[0]),
            _ => {
                return Err(TargetError::Ambiguous {
                    selector: selector.to_string(),
                    matches: matches
                        .iter()
                        .map(|m| (m.id().to_string(), m.name().to_string(), m.place()))
                        .collect(),
                })
            }
        }
    }
    Err(TargetError::NotFound {
        selector: selector.to_string(),
    })
}

/// The agent on this computer with this id or name.
pub fn find_local<'a>(
    instances: &'a [Instance],
    selector: &str,
) -> Result<&'a Instance, TargetError> {
    find(instances, selector)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Item(&'static str, &'static str);

    impl Named for Item {
        fn id(&self) -> &str {
            self.0
        }
        fn name(&self) -> &str {
            self.1
        }
    }

    fn items() -> Vec<Item> {
        vec![
            Item("1f2e3d4c-aaaa", "Notes"),
            Item("9a8b7c6d-bbbb", "Research"),
            Item("9a8b0000-cccc", "research"),
            Item("5555eeee-dddd", "Twin"),
            Item("6666ffff-eeee", "Twin"),
        ]
    }

    #[test]
    fn ids_and_names_find_one_agent() {
        let items = items();
        assert_eq!(find(&items, "1f2e3d4c-aaaa").unwrap().1, "Notes");
        assert_eq!(find(&items, "Notes").unwrap().0, "1f2e3d4c-aaaa");
        assert_eq!(find(&items, "notes").unwrap().0, "1f2e3d4c-aaaa");
        // The exact name wins over a match ignoring case.
        assert_eq!(find(&items, "Research").unwrap().0, "9a8b7c6d-bbbb");
        assert_eq!(find(&items, "1f2e").unwrap().1, "Notes");
    }

    #[test]
    fn two_matches_are_an_error_listing_both() {
        let items = items();
        match find(&items, "Twin") {
            Err(TargetError::Ambiguous { matches, .. }) => {
                let ids: Vec<&str> = matches.iter().map(|m| m.0.as_str()).collect();
                assert_eq!(ids, ["5555eeee-dddd", "6666ffff-eeee"]);
            }
            other => panic!("{other:?}"),
        }
        // Ignoring case, two names match; and the id start matches two.
        assert!(matches!(
            find(&items, "RESEARCH"),
            Err(TargetError::Ambiguous { .. })
        ));
        assert!(matches!(
            find(&items, "9a8b"),
            Err(TargetError::Ambiguous { .. })
        ));
        let text = find(&items, "Twin").unwrap_err().to_string();
        assert!(text.contains("5555eeee-dddd") && text.contains("6666ffff-eeee"));
    }

    #[test]
    fn nothing_matching_is_not_found() {
        let items = items();
        assert!(matches!(
            find(&items, "Nobody"),
            Err(TargetError::NotFound { .. })
        ));
        // Too short to be an id start.
        assert!(matches!(
            find(&items, "1f2"),
            Err(TargetError::NotFound { .. })
        ));
        let empty: Vec<Item> = Vec::new();
        assert!(matches!(
            find(&empty, "x"),
            Err(TargetError::NotFound { .. })
        ));
    }
}
