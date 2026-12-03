//! Smart routing rules for automatic folder, queue, and speed-cap assignment.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::torrent::{extract_local_torrent_path, torrent_display_name};

const fn default_true() -> bool {
    true
}

/// Persisted smart routing rule evaluated when adding downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingRule {
    /// Unique rule ID (UUID v4).
    pub id: String,
    /// Human-readable rule name.
    pub name: String,
    /// Whether this rule participates in matching.
    pub enabled: bool,
    /// Higher-priority rules are evaluated first.
    pub priority: i32,
    /// Optional host/domain pattern (e.g. `github.com`, `*.cdn.example.org`).
    pub domain_pattern: Option<String>,
    /// Optional filename glob pattern (e.g. `*.iso`, `ubuntu-*.tar.*`).
    pub filename_pattern: Option<String>,
    /// Optional destination folder override.
    pub target_dir: Option<PathBuf>,
    /// Optional target queue ID override.
    pub target_queue_id: Option<String>,
    /// Optional per-download speed limit in bytes/sec.
    pub speed_limit_bps: Option<u64>,
    /// Unix timestamp (seconds) when the rule was created.
    pub created_at: i64,
}

/// Input payload for creating or updating a [`RoutingRule`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutingRuleInput {
    /// Human-readable rule name.
    pub name: String,
    /// Whether this rule is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Rule priority (higher runs first).
    #[serde(default)]
    pub priority: i32,
    /// Optional host/domain pattern.
    pub domain_pattern: Option<String>,
    /// Optional filename glob pattern.
    pub filename_pattern: Option<String>,
    /// Optional destination folder override.
    pub target_dir: Option<PathBuf>,
    /// Optional target queue ID or name.
    pub target_queue_id: Option<String>,
    /// Optional per-download speed limit in bytes/sec (`Some(0)` normalizes to `None`).
    pub speed_limit_bps: Option<u64>,
}

/// Normalized, validated fields extracted from [`RoutingRuleInput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRoutingRule {
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    pub domain_pattern: Option<String>,
    pub filename_pattern: Option<String>,
    pub target_dir: Option<PathBuf>,
    pub target_queue_id: Option<String>,
    pub speed_limit_bps: Option<u64>,
}

impl RoutingRuleInput {
    /// Validates and normalizes rule inputs before persistence.
    pub fn validate(&self) -> Result<ValidatedRoutingRule, CoreError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(CoreError::InvalidArgument(
                "routing rule name cannot be empty".to_owned(),
            ));
        }
        if name.chars().count() > 128 {
            return Err(CoreError::InvalidArgument(
                "routing rule name cannot exceed 128 characters".to_owned(),
            ));
        }

        let domain_pattern = normalize_domain_pattern(self.domain_pattern.as_deref())?;
        let filename_pattern = normalize_filename_pattern(self.filename_pattern.as_deref())?;

        if domain_pattern.is_none() && filename_pattern.is_none() {
            return Err(CoreError::InvalidArgument(
                "routing rule must specify at least a domain_pattern or filename_pattern"
                    .to_owned(),
            ));
        }

        let target_dir = match &self.target_dir {
            Some(dir) => {
                if dir.as_os_str().is_empty() || dir.to_string_lossy().trim().is_empty() {
                    return Err(CoreError::InvalidArgument(
                        "routing rule target_dir cannot be empty".to_owned(),
                    ));
                }
                Some(dir.clone())
            }
            None => None,
        };

        let target_queue_id = self
            .target_queue_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let speed_limit_bps = self.speed_limit_bps.filter(|&bps| bps > 0);

        if target_dir.is_none() && target_queue_id.is_none() && speed_limit_bps.is_none() {
            return Err(CoreError::InvalidArgument(
                "routing rule must specify at least one action (target_dir, target_queue_id, or speed_limit_bps)"
                    .to_owned(),
            ));
        }

        Ok(ValidatedRoutingRule {
            name: name.to_owned(),
            enabled: self.enabled,
            priority: self.priority,
            domain_pattern,
            filename_pattern,
            target_dir,
            target_queue_id,
            speed_limit_bps,
        })
    }
}

/// Outcome of evaluating persisted [`RoutingRule`]s for a new download.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutingDecision {
    /// ID of the first matching rule, if any.
    pub matched_rule_id: Option<String>,
    /// Name of the first matching rule, if any.
    pub matched_rule_name: Option<String>,
    /// Target directory from the matched rule, if any.
    pub target_dir: Option<PathBuf>,
    /// Target queue ID from the matched rule, if any.
    pub target_queue_id: Option<String>,
    /// Speed limit in bytes/sec from the matched rule, if any.
    pub speed_limit_bps: Option<u64>,
}

fn normalize_domain_pattern(raw: Option<&str>) -> Result<Option<String>, CoreError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(CoreError::InvalidArgument(
            "domain_pattern must not contain whitespace".to_owned(),
        ));
    }

    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(&trimmed);

    let host_and_port = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();

    let host = if let Some((h, port)) = host_and_port.rsplit_once(':')
        && !h.contains(':')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
    {
        h
    } else {
        host_and_port
    };

    let host = host.trim_end_matches('.');
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(CoreError::InvalidArgument(
            "domain_pattern must be a valid hostname or domain glob".to_owned(),
        ));
    }
    if host.chars().count() > 256 {
        return Err(CoreError::InvalidArgument(
            "domain_pattern cannot exceed 256 characters".to_owned(),
        ));
    }

    Ok(Some(host.to_owned()))
}

fn normalize_filename_pattern(raw: Option<&str>) -> Result<Option<String>, CoreError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 256 {
        return Err(CoreError::InvalidArgument(
            "filename_pattern cannot exceed 256 characters".to_owned(),
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(CoreError::InvalidArgument(
            "filename_pattern must not contain path separators".to_owned(),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

/// Evaluates `rules` against `url` and optional `filename_hint`.
///
/// Enabled rules are ordered by `priority DESC, created_at ASC, id ASC` and the first
/// matching rule wins.
#[must_use]
pub fn evaluate_routing_rules(
    rules: &[RoutingRule],
    url: &str,
    filename_hint: Option<&str>,
) -> RoutingDecision {
    let candidate_host = url::Url::parse(url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));

    let candidate_filename = extract_candidate_filename(url, filename_hint);

    let mut ordered: Vec<&RoutingRule> = rules.iter().filter(|r| r.enabled).collect();
    ordered.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    for rule in ordered {
        if let Some(ref domain_pat) = rule.domain_pattern {
            let Some(ref host) = candidate_host else {
                continue;
            };
            if !domain_matches(host, domain_pat) {
                continue;
            }
        }

        if let Some(ref file_pat) = rule.filename_pattern {
            let Some(ref fname) = candidate_filename else {
                continue;
            };
            if !glob_match_ci(file_pat, fname) {
                continue;
            }
        }

        return RoutingDecision {
            matched_rule_id: Some(rule.id.clone()),
            matched_rule_name: Some(rule.name.clone()),
            target_dir: rule.target_dir.clone(),
            target_queue_id: rule.target_queue_id.clone(),
            speed_limit_bps: rule.speed_limit_bps,
        };
    }

    RoutingDecision::default()
}

fn extract_candidate_filename(url: &str, filename_hint: Option<&str>) -> Option<String> {
    if let Some(hint) = filename_hint.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(hint.to_owned());
    }

    if let Ok(parsed) = url::Url::parse(url.trim())
        && matches!(parsed.scheme(), "http" | "https" | "file")
        && let Some(segments) = parsed.path_segments()
        && let Some(last) = segments.rev().find(|s| !s.is_empty())
    {
        let decoded = percent_decode_lossy(last);
        let trimmed = decoded.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    if let Some(local_path) = extract_local_torrent_path(url.trim())
        && let Some(name) = local_path.file_name().and_then(|n| n.to_str())
    {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }

    torrent_display_name(url)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Case-insensitive domain matching supporting leading `*.` subdomain wildcards
/// and arbitrary `*`/`?` glob patterns.
#[must_use]
pub fn domain_matches(host: &str, pattern: &str) -> bool {
    let host_lc = host.trim().to_ascii_lowercase();
    let pat_lc = pattern.trim().to_ascii_lowercase();
    if host_lc.is_empty() || pat_lc.is_empty() {
        return false;
    }

    let norm = pat_lc.strip_prefix("*.").unwrap_or(&pat_lc);
    if norm.contains('*') || norm.contains('?') {
        glob_match_ci(&pat_lc, &host_lc) || glob_match_ci(norm, &host_lc)
    } else {
        host_lc == norm || host_lc.ends_with(&format!(".{norm}"))
    }
}

/// Iterative case-insensitive glob matcher supporting `*` (0+ chars) and `?` (1 char)
/// in `O(pattern.len() * text.len())` worst-case time without backtracking explosion.
#[must_use]
pub fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_match_ci_handles_wildcards_and_case() {
        assert!(glob_match_ci("*.ISO", "ubuntu-24.04.iso"));
        assert!(glob_match_ci("ubuntu-*.tar.*", "Ubuntu-24.04.tar.gz"));
        assert!(glob_match_ci("file-?.bin", "FILE-a.BIN"));
        assert!(!glob_match_ci("file-?.bin", "file-ab.bin"));
        assert!(!glob_match_ci("*.iso", "ubuntu.zip"));
    }

    #[test]
    fn domain_matching_supports_exact_subdomains_and_wildcards() {
        assert!(domain_matches("example.com", "example.com"));
        assert!(domain_matches("dl.example.com", "example.com"));
        assert!(domain_matches("a.b.example.com", "*.example.com"));
        assert!(domain_matches("example.com", "*.example.com"));
        assert!(!domain_matches("notexample.com", "example.com"));
        assert!(domain_matches(
            "cdn-01.releases.example.org",
            "cdn-*.releases.example.org"
        ));
    }

    #[test]
    fn validate_normalizes_urls_and_rejects_invalid_inputs() {
        let valid = RoutingRuleInput {
            name: "  Linux ISOs ".to_owned(),
            enabled: true,
            priority: 10,
            domain_pattern: Some("HTTPS://Mirror.Example.ORG:8443/downloads".to_owned()),
            filename_pattern: Some(" *.iso ".to_owned()),
            target_dir: Some(PathBuf::from("/tmp/isos")),
            target_queue_id: Some(" ".to_owned()),
            speed_limit_bps: Some(0),
        }
        .validate()
        .expect("valid rule");

        assert_eq!(valid.name, "Linux ISOs");
        assert_eq!(valid.domain_pattern.as_deref(), Some("mirror.example.org"));
        assert_eq!(valid.filename_pattern.as_deref(), Some("*.iso"));
        assert_eq!(valid.target_queue_id, None);
        assert_eq!(valid.speed_limit_bps, None);

        // Missing matchers.
        assert!(
            RoutingRuleInput {
                name: "No match".to_owned(),
                target_dir: Some(PathBuf::from("/tmp")),
                ..RoutingRuleInput::default()
            }
            .validate()
            .is_err()
        );

        // Missing actions (speed_limit_bps = Some(0) normalizes to None).
        assert!(
            RoutingRuleInput {
                name: "No action".to_owned(),
                domain_pattern: Some("example.com".to_owned()),
                speed_limit_bps: Some(0),
                ..RoutingRuleInput::default()
            }
            .validate()
            .is_err()
        );

        // Path separator in filename_pattern.
        assert!(
            RoutingRuleInput {
                name: "Bad glob".to_owned(),
                filename_pattern: Some("sub/*.iso".to_owned()),
                target_dir: Some(PathBuf::from("/tmp")),
                ..RoutingRuleInput::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn evaluate_respects_priority_and_magnet_filename_matching() {
        let rules = vec![
            RoutingRule {
                id: "low".to_owned(),
                name: "Low".to_owned(),
                enabled: true,
                priority: 1,
                domain_pattern: Some("example.com".to_owned()),
                filename_pattern: None,
                target_dir: Some(PathBuf::from("/low")),
                target_queue_id: None,
                speed_limit_bps: None,
                created_at: 10,
            },
            RoutingRule {
                id: "high".to_owned(),
                name: "High".to_owned(),
                enabled: true,
                priority: 10,
                domain_pattern: Some("cdn.example.com".to_owned()),
                filename_pattern: Some("*.iso".to_owned()),
                target_dir: Some(PathBuf::from("/isos")),
                target_queue_id: Some("q-iso".to_owned()),
                speed_limit_bps: Some(2_000_000),
                created_at: 20,
            },
            RoutingRule {
                id: "magnet-iso".to_owned(),
                name: "Magnet ISO".to_owned(),
                enabled: true,
                priority: 5,
                domain_pattern: None,
                filename_pattern: Some("*Ubuntu*".to_owned()),
                target_dir: Some(PathBuf::from("/ubuntu")),
                target_queue_id: None,
                speed_limit_bps: Some(1_000_000),
                created_at: 30,
            },
        ];

        let d1 = evaluate_routing_rules(&rules, "https://cdn.example.com/debian.iso", None);
        assert_eq!(d1.matched_rule_id.as_deref(), Some("high"));
        assert_eq!(d1.target_dir, Some(PathBuf::from("/isos")));
        assert_eq!(d1.speed_limit_bps, Some(2_000_000));

        // Magnet has no domain host, so domain-only rule doesn't match, filename rule does.
        let d2 = evaluate_routing_rules(
            &rules,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu+24.04",
            None,
        );
        assert_eq!(d2.matched_rule_id.as_deref(), Some("magnet-iso"));
        assert_eq!(d2.target_dir, Some(PathBuf::from("/ubuntu")));
    }
}
