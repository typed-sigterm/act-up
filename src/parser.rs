use regex::Regex;
use semver::Version;
use std::sync::LazyLock;

/// A `uses:` line extracted from a workflow file.
#[derive(Debug)]
pub struct UsesLine<'a> {
    /// Whitespace/prefix before `uses:` (includes `- ` for list items).
    pub prefix: &'a str,
    /// The raw value after `uses:`, including quotes and comment.
    pub rest: &'a str,
}

/// A GitHub action ref parsed from `owner/repo@ref`.
#[derive(Debug, Clone)]
pub struct ActionInfo<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub git_ref: &'a str,
}

/// Version precision: `v1` → Major, `v1.2` → Minor, `v1.2.3` → Patch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Precision {
    Major,
    Minor,
    Patch,
}

/// A version-like ref parsed into components: prefix + semver + precision.
#[derive(Clone, Debug)]
pub struct VersionRef {
    pub prefix: String,
    pub version: Version,
    pub precision: Precision,
}

/// Parse a `uses:` line. Returns `None` for non-uses lines and commented-out lines.
pub fn parse_uses_line(line: &str) -> Option<UsesLine<'_>> {
    let caps = RE_USES.captures(line)?;
    let prefix = caps.name("prefix")?.as_str();
    let rest = caps.name("rest")?.as_str();

    // Skip commented-out uses lines.
    if rest.trim_start().starts_with('#') {
        return None;
    }

    Some(UsesLine { prefix, rest })
}

/// Split the value portion from an optional trailing `# comment`.
pub fn split_value_comment(rest: &str) -> (&str, &str) {
    match rest.find(" #") {
        Some(idx) => (rest[..idx].trim(), &rest[idx..]),
        None => (rest.trim(), ""),
    }
}

/// Strip surrounding quotes. Returns `(inner_value, quote_char)`.
pub fn strip_quotes(input: &str) -> (&str, char) {
    let t = input.trim();
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        (&t[1..t.len() - 1], '"')
    } else if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        (&t[1..t.len() - 1], '\'')
    } else {
        (t, '\0')
    }
}

/// Re-wrap a value with the given quote character.
pub fn requote(value: &str, quote: char) -> String {
    if quote == '\0' {
        value.to_string()
    } else {
        format!("{quote}{value}{quote}")
    }
}

/// Parse `owner/repo@ref` from a `uses:` value. Only GitHub.com refs are accepted.
pub fn parse_action(input: &str) -> Option<ActionInfo<'_>> {
    if input.starts_with("docker://") || input.starts_with("./") || input.starts_with("../") {
        return None;
    }
    let caps = RE_ACTION.captures(input)?;
    let hostname = caps.name("hostname").map_or("github.com", |m| m.as_str());
    if hostname != "github.com" {
        return None;
    }
    Some(ActionInfo {
        owner: caps.name("owner")?.as_str(),
        repo: caps.name("repo")?.as_str(),
        git_ref: caps.name("ref")?.as_str(),
    })
}

/// Extract a version token from a comment suffix (e.g. `v4.2.0`).
pub fn extract_comment_ref(comment: &str) -> Option<&str> {
    let trimmed = comment.trim_start().trim_start_matches('#').trim();
    if trimmed.is_empty() || trimmed == "ratchet:exclude" {
        return None;
    }
    if let Some(caps) = RE_PIN_TOKEN.captures(trimmed) {
        return caps.name("version").map(|m| m.as_str());
    }
    RE_BARE_TOKEN
        .captures(trimmed)
        .and_then(|c| c.name("token").map(|m| m.as_str()))
}

/// Check if a string looks like a commit SHA (hex, 7..60 chars).
pub fn is_sha(value: &str) -> bool {
    (7..=60).contains(&value.len()) && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Parse a version-like tag into prefix + semver + precision.
pub fn parse_version_ref(input: &str) -> Option<VersionRef> {
    let i = input
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    let (prefix, digits) = input.split_at(i);
    let version = lenient_semver::parse(digits).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    let precision = match digits.chars().filter(|&c| c == '.').count() {
        0 => Precision::Major,
        1 => Precision::Minor,
        _ => Precision::Patch,
    };
    Some(VersionRef {
        prefix: prefix.to_string(),
        version,
        precision,
    })
}

/// Reconstruct a ref string keeping the original precision style.
pub fn format_version_ref(base: &VersionRef, major: u64, minor: u64, patch: u64) -> String {
    match base.precision {
        Precision::Major => format!("{}{major}", base.prefix),
        Precision::Minor => format!("{}{major}.{minor}", base.prefix),
        Precision::Patch => format!("{}{major}.{minor}.{patch}", base.prefix),
    }
}

/// Replace the `@ref` portion of a `owner/repo/path@ref` value.
pub fn replace_ref(value: &str, new_ref: &str) -> String {
    match value.rfind('@') {
        Some(idx) => format!("{}@{new_ref}", &value[..idx]),
        None => value.to_string(),
    }
}

/// Check if a ref string looks version-like (parseable as semver).
#[allow(dead_code)]
pub fn is_version_like(value: &str) -> bool {
    let i = value
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    lenient_semver::parse(&value[i..]).is_ok()
}

static RE_USES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<prefix>\s+(?:-\s+)?uses\s*:\s*)(?P<rest>.+)$").unwrap());

static RE_ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:https://)?(?P<hostname>[^/]+\.[^/]+)/)?(?P<owner>[^/]+)/(?P<repo>[^/@]+)(?:/(?P<path>.+?))?@(?P<ref>.+)$",
    )
    .unwrap()
});

static RE_PIN_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*@?(?P<version>([\w-]*[-/])?v?\d+(?:\.\d+(?:\.\d+)?)?)\s*$").unwrap()
});

static RE_BARE_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?P<token>\S+)\s*$").unwrap());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uses_basic() {
        let parsed = parse_uses_line("      - uses: actions/checkout@v4").unwrap();
        assert_eq!(parsed.prefix, "      - uses: ");
        assert_eq!(parsed.rest, "actions/checkout@v4");
    }

    #[test]
    fn parse_uses_quoted_with_comment() {
        let parsed =
            parse_uses_line("      - uses: \"actions/checkout@1e204e9a\" # v4.2.0").unwrap();
        assert_eq!(parsed.rest, "\"actions/checkout@1e204e9a\" # v4.2.0");
    }

    #[test]
    fn parse_uses_commented_out_returns_none() {
        assert!(parse_uses_line("  # - uses: actions/checkout@v4").is_none());
    }

    #[test]
    fn split_value_and_comment() {
        let (val, cmt) = split_value_comment("\"actions/checkout@abc\" # v4");
        assert_eq!(val, "\"actions/checkout@abc\"");
        assert_eq!(cmt, " # v4");
    }

    #[test]
    fn split_value_no_comment() {
        let (val, cmt) = split_value_comment("actions/checkout@v4");
        assert_eq!(val, "actions/checkout@v4");
        assert!(cmt.is_empty());
    }

    #[test]
    fn quotes_stripped() {
        assert_eq!(strip_quotes("\"hello\""), ("hello", '"'));
        assert_eq!(strip_quotes("'hello'"), ("hello", '\''));
        assert_eq!(strip_quotes("hello"), ("hello", '\0'));
    }

    #[test]
    fn repo_ref_standard() {
        let r = parse_action("actions/checkout@v4").unwrap();
        assert_eq!(r.owner, "actions");
        assert_eq!(r.repo, "checkout");
        assert_eq!(r.git_ref, "v4");
    }

    #[test]
    fn repo_ref_with_hostname() {
        let r = parse_action("github.com/actions/checkout@v4").unwrap();
        assert_eq!(r.owner, "actions");
    }

    #[test]
    fn repo_ref_non_github_ignored() {
        assert!(parse_action("gitlab.com/user/repo@v1").is_none());
    }

    #[test]
    fn repo_ref_docker_ignored() {
        assert!(parse_action("docker://alpine:3.0").is_none());
    }

    #[test]
    fn sha_detection() {
        assert!(is_sha("1e204e9a9253d643386038d443f96446fa156a97"));
        assert!(!is_sha("v4"));
        assert!(!is_sha("abc"));
    }

    #[test]
    fn version_like_detection() {
        assert!(is_version_like("v4.2.0"));
        assert!(is_version_like("v4"));
        assert!(!is_version_like("main"));
    }

    #[test]
    fn version_ref_patch() {
        let vr = parse_version_ref("v4.2.0").unwrap();
        assert_eq!(vr.prefix, "v");
        assert_eq!(vr.precision, Precision::Patch);
        assert_eq!(vr.version.major, 4);
        assert_eq!(vr.version.minor, 2);
        assert_eq!(vr.version.patch, 0);
    }

    #[test]
    fn version_ref_major_only() {
        let vr = parse_version_ref("v4").unwrap();
        assert_eq!(vr.precision, Precision::Major);
    }

    #[test]
    fn comment_ref_extraction() {
        assert_eq!(extract_comment_ref("# v4.2.0"), Some("v4.2.0"));
        assert_eq!(extract_comment_ref(" # v4.2.0"), Some("v4.2.0"));
        assert_eq!(extract_comment_ref(""), None);
        assert_eq!(extract_comment_ref("# ratchet:exclude"), None);
    }

    #[test]
    fn ref_replacement() {
        assert_eq!(
            replace_ref("actions/checkout@v4", "v5"),
            "actions/checkout@v5"
        );
        assert_eq!(
            replace_ref("actions/checkout/some/path@v4", "v5"),
            "actions/checkout/some/path@v5"
        );
    }

    // We don't preserve precision now.
    // #[test]
    // fn format_preserves_precision() {
    //     let patch = parse_version_ref("v4.2.0").unwrap();
    //     assert_eq!(format_version_ref(&patch, 4, 3, 1), "v4.3.1");

    //     let major = parse_version_ref("v4").unwrap();
    //     assert_eq!(format_version_ref(&major, 5, 0, 0), "v5");

    //     let minor = parse_version_ref("v4.2").unwrap();
    //     assert_eq!(format_version_ref(&minor, 4, 3, 0), "v4.3");
    // }
}
