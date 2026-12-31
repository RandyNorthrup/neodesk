// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings search matching and ranking across every page and its individual setting rows (`#314`).

use super::PageInfo;
use super::view::SearchItem;

/// Target setting row to reveal, scroll into view, highlight, and focus when a search result is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTarget {
    /// Section title containing the row.
    pub section: String,
    /// Control label.
    pub label: String,
    /// Whether the row lives inside the page's `"Advanced"` expander.
    pub advanced: bool,
}

/// One item displayed in the Settings search results list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchResult {
    /// An individual setting row on a page.
    Setting(SearchItem),
    /// A Settings page matched by title, category, or keywords.
    Page(&'static PageInfo),
}

/// Match `query` against individual setting rows and pages using multi-word, any-order matching.
///
/// Every whitespace-separated word in `query` must appear (case-insensitively, tolerating hyphen differences such as
/// `wifi` vs `Wi-Fi`) in the candidate's searchable text. Exact and title/label matches rank first.
#[must_use]
pub fn search(query: &str, items: &[SearchItem], pages: &'static [PageInfo]) -> Vec<SearchResult> {
    let normalized = query.trim().to_ascii_lowercase();
    let tokens: Vec<(&str, String)> = normalized.split_whitespace().map(|tok| (tok, fold_hyphens(tok))).collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut ranked: Vec<(u8, u8, usize, SearchResult)> = Vec::new();

    for (order, info) in pages.iter().enumerate() {
        let title = info.title.to_ascii_lowercase();
        let title_folded = fold_hyphens(&title);
        let group = info.group.to_ascii_lowercase();
        let group_folded = fold_hyphens(&group);
        let keywords = info.keywords.to_ascii_lowercase();
        let keywords_folded = fold_hyphens(&keywords);

        let all_in_title = all_match(&tokens, &[(&title, &title_folded)]);
        let all_in_page = all_in_title
            || all_match(&tokens, &[(&title, &title_folded), (&group, &group_folded), (&keywords, &keywords_folded)]);
        if !all_in_page {
            continue;
        }
        let tier = if title == normalized || title_folded == fold_hyphens(&normalized) {
            0
        } else if title.starts_with(&normalized) || title_folded.starts_with(&fold_hyphens(&normalized)) {
            1
        } else if all_in_title {
            2
        } else {
            5
        };
        ranked.push((tier, 0, order, SearchResult::Page(info)));
    }

    let q_folded = fold_hyphens(&normalized);
    for (order, item) in items.iter().enumerate() {
        if item.label.trim().is_empty() {
            continue;
        }
        let label = item.label.to_ascii_lowercase();
        let label_folded = fold_hyphens(&label);
        let desc = item.description.to_ascii_lowercase();
        let desc_folded = fold_hyphens(&desc);
        let section = item.section.to_ascii_lowercase();
        let section_folded = fold_hyphens(&section);
        let page_title = item.page_title.to_ascii_lowercase();
        let page_title_folded = fold_hyphens(&page_title);
        let page_group =
            pages.iter().find(|p| p.id == item.page_id).map_or_else(String::new, |p| p.group.to_ascii_lowercase());
        let page_group_folded = fold_hyphens(&page_group);

        let all_in_label = all_match(&tokens, &[(&label, &label_folded)]);
        let all_in_label_or_desc =
            all_in_label || all_match(&tokens, &[(&label, &label_folded), (&desc, &desc_folded)]);
        let all_in_row = all_in_label_or_desc
            || all_match(
                &tokens,
                &[
                    (&label, &label_folded),
                    (&desc, &desc_folded),
                    (&section, &section_folded),
                    (&page_title, &page_title_folded),
                    (&page_group, &page_group_folded),
                ],
            );
        if !all_in_row {
            continue;
        }
        let tier = if label == normalized || label_folded == q_folded {
            0
        } else if label.starts_with(&normalized) || label_folded.starts_with(&q_folded) {
            1
        } else if all_in_label {
            2
        } else if all_in_label_or_desc {
            3
        } else {
            4
        };
        let secondary = u8::from(item.advanced) + 1;
        ranked.push((tier, secondary, order, SearchResult::Setting(item.clone())));
    }

    ranked.sort_by_key(|(tier, secondary, order, _)| (*tier, *secondary, *order));
    ranked.into_iter().map(|(_, _, _, result)| result).collect()
}

fn fold_hyphens(text: &str) -> String {
    text.chars().filter(|c| *c != '-').collect()
}

fn all_match(tokens: &[(&str, String)], fields: &[(&str, &str)]) -> bool {
    tokens.iter().all(|(raw, folded)| {
        fields.iter().any(|(field_raw, field_folded)| {
            field_raw.contains(raw) || (!folded.is_empty() && field_folded.contains(folded.as_str()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::PAGES;

    fn sample_items() -> Vec<SearchItem> {
        vec![
            SearchItem {
                page_id: "accessibility".to_owned(),
                page_title: "Accessibility".to_owned(),
                page_icon: "preferences-desktop-accessibility-symbolic".to_owned(),
                section: "Text & vision".to_owned(),
                label: "Text size".to_owned(),
                description: "Scale interface text".to_owned(),
                advanced: false,
            },
            SearchItem {
                page_id: "display".to_owned(),
                page_title: "Display".to_owned(),
                page_icon: "video-display-symbolic".to_owned(),
                section: "Display settings".to_owned(),
                label: "Orientation".to_owned(),
                description: "Screen rotation".to_owned(),
                advanced: false,
            },
            SearchItem {
                page_id: "network".to_owned(),
                page_title: "Network".to_owned(),
                page_icon: "network-wireless-symbolic".to_owned(),
                section: "Wireless".to_owned(),
                label: "Wi-Fi".to_owned(),
                description: "Connect to wireless networks".to_owned(),
                advanced: false,
            },
            SearchItem {
                page_id: "privacy".to_owned(),
                page_title: "Security & privacy".to_owned(),
                page_icon: "security-high-symbolic".to_owned(),
                section: "Remote access".to_owned(),
                label: "SSH remote login server".to_owned(),
                description: "Allow encrypted remote terminal logins".to_owned(),
                advanced: true,
            },
        ]
    }

    #[test]
    fn finds_exact_setting_by_name_and_ranks_it_first() {
        let results = search("text size", &sample_items(), &PAGES);
        assert!(matches!(results.first(), Some(SearchResult::Setting(item)) if item.label == "Text size"));
    }

    #[test]
    fn matches_multi_word_description_in_any_order() {
        let forward = search("screen rotation", &sample_items(), &PAGES);
        let reversed = search("rotation screen", &sample_items(), &PAGES);
        assert!(matches!(forward.first(), Some(SearchResult::Setting(item)) if item.label == "Orientation"));
        assert!(matches!(reversed.first(), Some(SearchResult::Setting(item)) if item.label == "Orientation"));
        assert!(forward.iter().any(|r| matches!(r, SearchResult::Page(p) if p.id == "display")));
    }

    #[test]
    fn tolerates_hyphen_differences_and_finds_advanced_rows() {
        let wifi = search("wifi", &sample_items(), &PAGES);
        assert!(wifi.iter().any(|r| matches!(r, SearchResult::Setting(item) if item.label == "Wi-Fi")));

        let ssh = search("remote ssh server", &sample_items(), &PAGES);
        assert!(matches!(
            ssh.first(),
            Some(SearchResult::Setting(item)) if item.label == "SSH remote login server" && item.advanced
        ));
    }

    #[test]
    fn empty_or_unmatched_query_returns_empty() {
        assert_eq!(search("   ", &sample_items(), &PAGES), Vec::new());
        assert_eq!(search("xyznonexistentterm", &sample_items(), &PAGES), Vec::new());
    }
}
