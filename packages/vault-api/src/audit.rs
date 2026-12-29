//! Local audit rules, shared by the desktop and mobile sessions.
//!
//! Findings name the entry and the rule. They never contain an inspected value.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use url::Url;
use vault_core::strength::{password_strength, StrengthLevel};
use vault_core::types::VaultEntry;

use crate::{AuditFinding, AuditFindingKind, AuditSeverity};

const STALE_ENTRY_DAYS: i64 = 180;

pub(crate) fn build_audit_findings(
    entries: &[VaultEntry],
    now: DateTime<Utc>,
) -> Vec<AuditFinding> {
    let auditable: Vec<_> = entries
        .iter()
        .filter(|entry| normalize(entry.collection.as_deref().unwrap_or_default()) != "archive")
        .collect();
    let mut usernames = HashMap::<String, usize>::new();
    let mut urls = HashMap::<String, usize>::new();
    let mut passwords = HashMap::<&str, usize>::new();

    for entry in &auditable {
        increment_nonempty(&mut usernames, normalize(&entry.username));
        increment_nonempty(
            &mut urls,
            entry.url.as_deref().map(normalize_url).unwrap_or_default(),
        );
        *passwords.entry(entry.password.as_str()).or_default() += 1;
    }

    let mut findings = Vec::new();
    for entry in auditable {
        let url = entry.url.as_deref().unwrap_or_default().trim();
        if url.is_empty() {
            findings.push(audit_finding(
                AuditSeverity::Low,
                AuditFindingKind::MissingUrl,
                entry,
                "metadata",
            ));
        } else {
            if is_http_url(url) {
                findings.push(audit_finding(
                    AuditSeverity::Medium,
                    AuditFindingKind::InsecureUrl,
                    entry,
                    "http",
                ));
            }
            if urls.get(&normalize_url(url)).copied().unwrap_or_default() > 1 {
                findings.push(audit_finding(
                    AuditSeverity::Medium,
                    AuditFindingKind::DuplicateUrl,
                    entry,
                    "duplicate_detected",
                ));
            }
        }

        if entry
            .collection
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        {
            findings.push(audit_finding(
                AuditSeverity::Low,
                AuditFindingKind::MissingCollection,
                entry,
                "metadata",
            ));
        }
        if entry.tags.is_empty() {
            findings.push(audit_finding(
                AuditSeverity::Low,
                AuditFindingKind::Untagged,
                entry,
                "metadata",
            ));
        }
        if let Some(modified) = stale_date(&entry.updated_at, now) {
            findings.push(audit_finding(
                AuditSeverity::Medium,
                AuditFindingKind::StaleEntry,
                entry,
                &modified,
            ));
        }

        let username = normalize(&entry.username);
        if !username.is_empty() && usernames.get(&username).copied().unwrap_or_default() > 1 {
            findings.push(audit_finding(
                AuditSeverity::Medium,
                AuditFindingKind::DuplicateUsername,
                entry,
                "duplicate_detected",
            ));
        }
        if password_strength(&entry.password).level == StrengthLevel::Weak {
            findings.push(audit_finding(
                AuditSeverity::High,
                AuditFindingKind::WeakPassword,
                entry,
                "loaded_secret",
            ));
        }
        if passwords
            .get(entry.password.as_str())
            .copied()
            .unwrap_or_default()
            > 1
        {
            findings.push(audit_finding(
                AuditSeverity::High,
                AuditFindingKind::ReusedPassword,
                entry,
                "loaded_secret",
            ));
        }
    }

    findings.sort_by(|left, right| {
        audit_severity_rank(&left.severity)
            .cmp(&audit_severity_rank(&right.severity))
            .then_with(|| audit_kind_name(&left.kind).cmp(audit_kind_name(&right.kind)))
            .then_with(|| left.entry_id.cmp(&right.entry_id))
    });
    findings
}

fn increment_nonempty(counts: &mut HashMap<String, usize>, key: String) {
    if !key.is_empty() {
        *counts.entry(key).or_default() += 1;
    }
}

fn audit_finding(
    severity: AuditSeverity,
    kind: AuditFindingKind,
    entry: &VaultEntry,
    meta: &str,
) -> AuditFinding {
    let key = format!("{}:{}", audit_kind_key(&kind), entry.id);
    AuditFinding {
        key,
        severity,
        kind,
        entry_id: entry.id.clone(),
        meta: meta.to_string(),
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

fn normalize_url(value: &str) -> String {
    let trimmed = value.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trim_one_trailing_slash(normalize(trimmed));
    };
    parsed.set_query(None);
    parsed.set_fragment(None);
    trim_one_trailing_slash(normalize(parsed.as_str()))
}

fn trim_one_trailing_slash(mut value: String) -> String {
    if value.ends_with('/') {
        value.pop();
    }
    value
}

fn is_http_url(value: &str) -> bool {
    Url::parse(value)
        .map(|url| url.scheme().eq_ignore_ascii_case("http"))
        .unwrap_or_else(|_| normalize(value).starts_with("http://"))
}

fn stale_date(updated_at: &str, now: DateTime<Utc>) -> Option<String> {
    let updated = DateTime::parse_from_rfc3339(updated_at).ok()?;
    (now.signed_duration_since(updated.with_timezone(&Utc)) > Duration::days(STALE_ENTRY_DAYS))
        .then(|| updated.with_timezone(&Utc).date_naive().to_string())
}

fn audit_severity_rank(severity: &AuditSeverity) -> u8 {
    match severity {
        AuditSeverity::High => 0,
        AuditSeverity::Medium => 1,
        AuditSeverity::Low => 2,
    }
}

fn audit_kind_name(kind: &AuditFindingKind) -> &'static str {
    match kind {
        AuditFindingKind::WeakPassword => "weak_password",
        AuditFindingKind::ReusedPassword => "reused_password",
        AuditFindingKind::InsecureUrl => "insecure_url",
        AuditFindingKind::DuplicateUrl => "duplicate_url",
        AuditFindingKind::DuplicateUsername => "duplicate_username",
        AuditFindingKind::StaleEntry => "stale_entry",
        AuditFindingKind::MissingUrl => "missing_url",
        AuditFindingKind::MissingCollection => "missing_collection",
        AuditFindingKind::Untagged => "untagged",
    }
}

fn audit_kind_key(kind: &AuditFindingKind) -> &'static str {
    match kind {
        AuditFindingKind::WeakPassword => "weak-password",
        AuditFindingKind::ReusedPassword => "reused-password",
        AuditFindingKind::InsecureUrl => "insecure-url",
        AuditFindingKind::DuplicateUrl => "duplicate-url",
        AuditFindingKind::DuplicateUsername => "duplicate-username",
        AuditFindingKind::StaleEntry => "stale",
        AuditFindingKind::MissingUrl => "missing-url",
        AuditFindingKind::MissingCollection => "missing-collection",
        AuditFindingKind::Untagged => "untagged",
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::{generate_secret, ClientKind, GeneratorParams};

    #[test]
    fn audit_findings_are_deterministic_and_never_return_inspected_values() {
        let inspected_secret = synthetic_password(8);
        let sensitive_url = "http://private.example.test/account?token=sensitive";
        let mut first = audit_entry("entry-a", &inspected_secret);
        first.username = " Shared User ".to_string();
        first.url = Some(sensitive_url.to_string());
        let mut second = audit_entry("entry-b", &inspected_secret);
        second.username = "shared user".to_string();
        second.url = Some("HTTP://PRIVATE.EXAMPLE.TEST/account/#private".to_string());
        let mut archived = audit_entry("entry-archived", &inspected_secret);
        archived.collection = Some(" Archive ".to_string());
        let now = Utc
            .with_ymd_and_hms(2026, 9, 19, 0, 0, 0)
            .single()
            .expect("test timestamp should be valid");
        let healthy_secret = synthetic_password(24);
        let mut missing_url = audit_entry("entry-missing-url", &healthy_secret);
        missing_url.collection = Some("work".to_string());
        missing_url.tags = vec!["reviewed".to_string()];
        missing_url.updated_at = now.to_rfc3339();

        let findings = build_audit_findings(&[first, second, archived, missing_url], now);

        assert!(findings
            .iter()
            .all(|finding| finding.entry_id != "entry-archived"));
        for entry_id in ["entry-a", "entry-b"] {
            let kinds: Vec<_> = findings
                .iter()
                .filter(|finding| finding.entry_id == entry_id)
                .map(|finding| &finding.kind)
                .collect();
            for expected in [
                AuditFindingKind::WeakPassword,
                AuditFindingKind::ReusedPassword,
                AuditFindingKind::InsecureUrl,
                AuditFindingKind::DuplicateUrl,
                AuditFindingKind::DuplicateUsername,
                AuditFindingKind::StaleEntry,
                AuditFindingKind::MissingCollection,
                AuditFindingKind::Untagged,
            ] {
                assert!(
                    kinds.contains(&&expected),
                    "missing {expected:?} for {entry_id}"
                );
            }
        }
        let serialized = serde_json::to_string(&findings).expect("findings should serialize");
        let debug = format!("{findings:?}");
        for private_value in [
            inspected_secret.as_str(),
            healthy_secret.as_str(),
            sensitive_url,
            "private.example.test",
            "token=sensitive",
        ] {
            assert!(!serialized.contains(private_value));
            assert!(!debug.contains(private_value));
        }
        assert_eq!(findings[0].kind, AuditFindingKind::ReusedPassword);
        assert_eq!(findings[1].kind, AuditFindingKind::ReusedPassword);
        assert_eq!(findings[2].kind, AuditFindingKind::WeakPassword);
        assert_eq!(findings[3].kind, AuditFindingKind::WeakPassword);
        let missing_url_findings: Vec<_> = findings
            .iter()
            .filter(|finding| finding.entry_id == "entry-missing-url")
            .collect();
        assert_eq!(missing_url_findings.len(), 1);
        assert_eq!(missing_url_findings[0].kind, AuditFindingKind::MissingUrl);
    }

    #[test]
    fn a_password_shared_only_with_an_archived_entry_is_not_reused() {
        let password = synthetic_password(24);
        let active = audit_entry("entry-active", &password);
        let mut archived = audit_entry("entry-archived", &password);
        archived.collection = Some("archive".to_string());

        let findings = build_audit_findings(&[active, archived], Utc::now());

        assert!(findings
            .iter()
            .all(|finding| finding.kind != AuditFindingKind::ReusedPassword));
    }

    #[test]
    fn a_long_password_with_an_obvious_pattern_is_weak() {
        let findings =
            build_audit_findings(&[audit_entry("entry", "admin1234admin1234")], Utc::now());

        assert!(findings
            .iter()
            .any(|finding| finding.kind == AuditFindingKind::WeakPassword));
    }

    #[test]
    fn stale_audit_boundary_uses_a_deterministic_strict_cutoff() {
        let now = Utc
            .with_ymd_and_hms(2026, 9, 19, 0, 0, 0)
            .single()
            .expect("test timestamp should be valid");
        let boundary = now - Duration::days(STALE_ENTRY_DAYS);
        let stale = boundary - Duration::seconds(1);

        assert_eq!(stale_date(&boundary.to_rfc3339(), now), None);
        assert_eq!(
            stale_date(&stale.to_rfc3339(), now).as_deref(),
            Some("2026-03-22")
        );
        assert_eq!(stale_date("not-a-timestamp", now), None);
    }

    fn synthetic_password(length: usize) -> String {
        generate_secret(
            ClientKind::DesktopApp,
            GeneratorParams {
                length: Some(length),
                ..GeneratorParams::default()
            },
        )
        .expect("generate fixture password")
        .expose_secret()
        .to_owned()
    }

    fn audit_entry(id: &str, password: &str) -> VaultEntry {
        VaultEntry {
            id: id.to_string(),
            title: "Synthetic account".to_string(),
            username: String::new(),
            password: password.to_string(),
            collection: None,
            url: None,
            notes: None,
            tags: Vec::new(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            updated_at: "2025-01-01T00:00:00Z".to_string(),
            revisions: Vec::new(),
        }
    }
}
