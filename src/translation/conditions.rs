use crate::nbt::{text_matches, Compound};

/// Conditions on block properties written as `a=b,c=d||a=c`: any of the `||` groups has to hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyConditions {
    groups: Vec<Vec<(String, String)>>,
}

impl PropertyConditions {
    pub fn parse(text: &str) -> Self {
        let groups = text
            .split("||")
            .map(|group| {
                group
                    .split(',')
                    .filter_map(|c| c.split_once('='))
                    .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                    .collect()
            })
            .collect();
        Self { groups }
    }

    pub fn groups(&self) -> &[Vec<(String, String)>] {
        &self.groups
    }

    /// Properties that the block does not have are ignored.
    pub fn matches(&self, properties: &Compound) -> bool {
        self.groups.is_empty()
            || self.groups.iter().any(|group| {
                group.iter().all(|(key, value)| properties.get(key).is_none_or(|tag| tag.matches_text(value)))
            })
    }

    /// Properties that the block does not have get their value from `default`.
    pub fn matches_with_defaults<'a>(&self, properties: &Compound, default: impl Fn(&str) -> &'a str) -> bool {
        self.groups.is_empty()
            || self.groups.iter().any(|group| {
                group.iter().all(|(key, value)| match properties.get(key) {
                    Some(tag) => tag.matches_text(value),
                    None => text_matches(default(key), value),
                })
            })
    }
}
