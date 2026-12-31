//! Packages Cascade offers to install (Settings > Cascade > Features, those
//! not installed): the ones kept in this repo's `packages` folder, built by CI
//! into zips attached to the same release as this Cascade (see
//! `update::asset_url`), so what's offered always fits the build running.
//! Their manifests are read in here, so the list needs no connection; only
//! Install does.

use super::Manifest;

const LIST: &[&str] = &[
    include_str!("../../packages/github/package.json"),
    include_str!("../../packages/linear/package.json"),
    include_str!("../../packages/stripe/package.json"),
    include_str!("../../packages/shopify/package.json"),
    include_str!("../../packages/crypto/package.json"),
    include_str!("../../packages/stocks/package.json"),
    include_str!("../../packages/claude-code/package.json"),
    include_str!("../../packages/sticky-notes/package.json"),
    include_str!("../../packages/discord/package.json"),
    include_str!("../../packages/steam/package.json"),
    include_str!("../../packages/desk-dashboard/package.json"),
    include_str!("../../packages/phone-alerts/package.json"),
    include_str!("../../packages/bambu-printer/package.json"),
    include_str!("../../packages/macros/package.json"),
    include_str!("../../packages/openosv-extras/package.json"),
];

/// Every package on offer, in the order they're listed (read the first time).
pub fn all() -> &'static [Manifest] {
    static ALL: std::sync::OnceLock<Vec<Manifest>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| LIST.iter().filter_map(|t| Manifest::parse(t).ok()).collect())
}

pub fn get(id: &str) -> Option<&'static Manifest> {
    all().iter().find(|m| m.id == id)
}

/// Where package `id`'s zip is: beside this build of Cascade.
pub fn url(id: &str) -> String {
    crate::update::asset_url(&format!("{id}.zip"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_package_reads() {
        let all = all();
        assert_eq!(all.len(), LIST.len());
        // Each runs in the background, and has an id of its own.
        for (i, m) in all.iter().enumerate() {
            assert!(m.host.is_some(), "{}", m.id);
            assert!(!all[..i].iter().any(|o| o.id == m.id));
        }
    }
}
