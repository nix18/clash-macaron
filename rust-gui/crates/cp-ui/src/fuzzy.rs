/// Bilingual region alias group mapping shorthand codes/pinyin to canonical region names and codes.
struct RegionAliasGroup {
    triggers: &'static [&'static str],
    cjk_or_full_targets: &'static [&'static str],
    short_code_targets: &'static [&'static str],
}

const REGION_ALIASES: &[RegionAliasGroup] = &[
    RegionAliasGroup {
        triggers: &["hk", "xg", "xianggang", "hongkong", "hong kong", "香港"],
        cjk_or_full_targets: &["香港", "hong kong", "hongkong"],
        short_code_targets: &["hk", "hkg"],
    },
    RegionAliasGroup {
        triggers: &[
            "jp", "rb", "riben", "japan", "tokyo", "osaka", "日本", "东京", "大阪",
        ],
        cjk_or_full_targets: &["日本", "东京", "大阪", "japan", "tokyo", "osaka"],
        short_code_targets: &["jp", "jpn", "nrt", "kix"],
    },
    RegionAliasGroup {
        triggers: &["sg", "xjp", "xinjiapo", "singapore", "新加坡", "狮城"],
        cjk_or_full_targets: &["新加坡", "狮城", "singapore"],
        short_code_targets: &["sg", "sgp", "sin"],
    },
    RegionAliasGroup {
        triggers: &[
            "us",
            "usa",
            "mg",
            "meiguo",
            "america",
            "美国",
            "洛杉矶",
            "圣何塞",
        ],
        cjk_or_full_targets: &[
            "美国",
            "洛杉矶",
            "圣何塞",
            "西雅图",
            "united states",
            "america",
            "los angeles",
            "san jose",
            "seattle",
        ],
        short_code_targets: &["us", "usa", "lax", "sjc"],
    },
    RegionAliasGroup {
        triggers: &["tw", "taiwan", "taipei", "台湾", "台北"],
        cjk_or_full_targets: &["台湾", "台北", "taiwan", "taipei"],
        short_code_targets: &["tw", "twn", "tpe"],
    },
    RegionAliasGroup {
        triggers: &["kr", "hg", "hanguo", "korea", "seoul", "韩国", "首尔"],
        cjk_or_full_targets: &["韩国", "首尔", "korea", "seoul"],
        short_code_targets: &["kr", "kor", "icn"],
    },
    RegionAliasGroup {
        triggers: &["uk", "yg", "yingguo", "britain", "london", "英国", "伦敦"],
        cjk_or_full_targets: &["英国", "伦敦", "united kingdom", "britain", "london"],
        short_code_targets: &["uk", "gbr", "lhr"],
    },
    RegionAliasGroup {
        triggers: &[
            "de",
            "dg",
            "deguo",
            "germany",
            "frankfurt",
            "德国",
            "法兰克福",
        ],
        cjk_or_full_targets: &["德国", "法兰克福", "germany", "frankfurt"],
        short_code_targets: &["de", "deu", "fra"],
    },
];

/// Checks whether `haystack_lower` contains an ASCII code token (e.g. `"us"`, `"hk"`)
/// bounded by non-ASCII-alphabetic characters (so `"US-01"` or `"[US]"` matches `"us"`,
/// while `"russia"` or `"australia"` does not).
fn contains_bounded_ascii_code(haystack_lower: &str, code: &str) -> bool {
    if !code.is_ascii() {
        return haystack_lower.contains(code);
    }
    let bytes = haystack_lower.as_bytes();
    let needle = code.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }

    let mut start = 0;
    while let Some(rel_idx) = haystack_lower[start..].find(code) {
        let idx = start + rel_idx;
        let end = idx + needle.len();
        let prev_is_alpha = idx > 0 && bytes[idx - 1].is_ascii_alphabetic();
        let next_is_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
        if !prev_is_alpha && !next_is_alpha {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Checks whether a normalized lowercase query token matches `candidate_lower` via region alias table.
fn region_alias_score(token_lower: &str, candidate_lower: &str) -> Option<i32> {
    for group in REGION_ALIASES {
        if group.triggers.contains(&token_lower) {
            for target in group.cjk_or_full_targets {
                if candidate_lower.contains(target) {
                    return Some(620);
                }
            }
            for code in group.short_code_targets {
                if contains_bounded_ascii_code(candidate_lower, code) {
                    return Some(600);
                }
            }
        }
    }
    None
}

/// Computes subsequence fuzzy score when all characters of `needle` appear in order in `haystack`.
fn subsequence_score(needle: &str, haystack: &str) -> Option<i32> {
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return Some(0);
    }

    let mut n_idx = 0usize;
    let mut score = 150i32;
    let mut prev_matched_pos: Option<usize> = None;
    let mut prev_char_was_sep = true;

    for (h_pos, h_ch) in haystack.chars().enumerate() {
        if n_idx < needle_chars.len() && h_ch == needle_chars[n_idx] {
            if h_pos == 0 || prev_char_was_sep {
                score += 35;
            }
            if let Some(prev) = prev_matched_pos {
                if h_pos == prev + 1 {
                    score += 45;
                } else {
                    let gap = (h_pos - prev - 1) as i32;
                    score -= gap.min(18) * 3;
                }
            }
            prev_matched_pos = Some(h_pos);
            n_idx += 1;
        }
        prev_char_was_sep = matches!(
            h_ch,
            ' ' | '-' | '_' | '/' | '|' | '[' | ']' | '(' | ')' | '.' | ':'
        );
    }

    if n_idx == needle_chars.len() {
        Some(score.max(40))
    } else {
        None
    }
}

fn max_score(current: Option<i32>, val: i32) -> Option<i32> {
    Some(current.map_or(val, |cur| cur.max(val)))
}

fn score_single_token(token_lower: &str, candidate_lower: &str) -> Option<i32> {
    if token_lower.is_empty() {
        return Some(0);
    }

    let mut best: Option<i32> = None;

    if candidate_lower == token_lower {
        best = max_score(best, 1200);
    } else if candidate_lower.starts_with(token_lower) {
        best = max_score(best, 950);
    } else if token_lower.len() == 2 && token_lower.is_ascii() {
        // Short 2-letter ASCII queries prioritize bounded word tokens over accidental inner substrings.
        if contains_bounded_ascii_code(candidate_lower, token_lower) {
            best = max_score(best, 840);
        } else if let Some(pos) = candidate_lower.find(token_lower) {
            best = max_score(best, 420 - (pos as i32).min(80));
        }
    } else if let Some(pos) = candidate_lower.find(token_lower) {
        best = max_score(best, 780 - (pos as i32).min(120));
    }

    if let Some(alias_pts) = region_alias_score(token_lower, candidate_lower) {
        best = max_score(best, alias_pts);
    }

    if best.is_none() && token_lower.chars().count() >= 2 {
        if let Some(sub_pts) = subsequence_score(token_lower, candidate_lower) {
            best = max_score(best, sub_pts);
        }
    }

    best
}

/// Computes a bilingual + region-alias-aware fuzzy match score (`Some(score)` if matched, `None` otherwise).
/// Higher scores indicate stronger matches. Empty or whitespace-only queries return `Some(0)`.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }

    let candidate_lower = candidate.to_lowercase();
    let mut total_score = 0i32;

    for raw_token in trimmed.split_whitespace() {
        let token_lower = raw_token.to_lowercase();
        let pts = score_single_token(&token_lower, &candidate_lower)?;
        total_score += pts;
    }

    // Mild brevity bonus so concise exact node names rank slightly above noisy descriptions.
    let len_penalty = (candidate.chars().count() as i32).min(80);
    Some(total_score - len_penalty)
}

/// Convenience boolean wrapper around [`fuzzy_score`].
pub fn fuzzy_matches(query: &str, candidate: &str) -> bool {
    fuzzy_score(query, candidate).is_some()
}
