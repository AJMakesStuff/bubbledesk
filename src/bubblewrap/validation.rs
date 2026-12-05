//! Input validation, mirroring the rules Bubblewrap itself applies.

use anyhow::{bail, Result};

const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
];

pub fn validate_package_id(id: &str) -> Result<()> {
    if id.len() > 255 {
        bail!("The package ID is too long.");
    }
    let parts: Vec<&str> = id.split('.').collect();
    if parts.len() < 2 {
        bail!("A package ID needs at least two sections separated by \".\".");
    }
    for part in parts {
        if JAVA_KEYWORDS.contains(&part) {
            bail!("\"{part}\" is a Java keyword; try \"_{part}\" or another word.");
        }
        let starts_ok = part.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if !starts_ok || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            bail!(
                "Section \"{part}\" is invalid: each section starts with a letter and uses only \
                 letters, digits and \"_\"."
            );
        }
    }
    Ok(())
}

/// Suggest a reverse-domain package ID, e.g. `myapp.example.com` → `com.example.myapp`.
pub fn suggest_package_id(host: &str, prefix: &str) -> String {
    let host = host.split(':').next().unwrap_or_default();
    let mut labels: Vec<&str> = host
        .split('.')
        .filter(|l| !l.is_empty() && *l != "www")
        .collect();
    labels.reverse();
    // An IP address has no reverse domain name to suggest.
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        labels = vec!["com", "example", "app"];
    }
    let clean = |label: &str| {
        let mut s: String = label
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        if !s.starts_with(|c: char| c.is_ascii_alphabetic()) {
            s = format!("app_{}", s.trim_start_matches('_'));
        }
        if JAVA_KEYWORDS.contains(&s.as_str()) {
            s = format!("{s}_app");
        }
        s
    };
    let mut parts: Vec<String> = labels.iter().map(|l| clean(l)).collect();
    if !prefix.trim().is_empty() {
        let leaf = parts.last().cloned().unwrap_or_else(|| "app".into());
        parts = prefix
            .trim()
            .trim_end_matches('.')
            .split('.')
            .map(str::to_string)
            .collect();
        parts.push(leaf);
    }
    while parts.len() < 2 {
        parts.push("app".into());
    }
    parts.join(".")
}

/// Accepts `#rgb` or `#rrggbb` and returns upper case `#RRGGBB`.
pub fn normalize_color(input: &str) -> Result<String> {
    let t = input.trim().trim_start_matches('#');
    if !t.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("\"{input}\" is not a hexadecimal colour such as #3366FF.");
    }
    let full = match t.len() {
        3 => t.chars().flat_map(|c| [c, c]).collect(),
        6 => t.to_string(),
        _ => bail!("\"{input}\" is not a hexadecimal colour such as #3366FF."),
    };
    Ok(format!("#{}", full.to_uppercase()))
}

pub fn validate_host(host: &str) -> Result<()> {
    let ok = !host.is_empty()
        && url::Url::parse(&format!("https://{host}/"))
            .map(|u| u.path() == "/" && u.username().is_empty() && u.query().is_none())
            .unwrap_or(false)
        && !host.contains(['/', '?', '#', '@', ' ']);
    if !ok {
        bail!("\"{host}\" is not a host name such as app.example.com.");
    }
    Ok(())
}

pub fn validate_version_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 100 || name.chars().any(|c| "'\"\\\n\r".contains(c)) {
        bail!("Enter a version name such as 1.2.0 (no quotes or backslashes).");
    }
    Ok(())
}

/// Google Play's upper limit for `versionCode`.
pub const MAX_VERSION_CODE: u64 = 2_100_000_000;

pub fn validate_version_code(code: u64) -> Result<()> {
    if code == 0 || code > MAX_VERSION_CODE {
        bail!("The version code must be between 1 and {MAX_VERSION_CODE}.");
    }
    Ok(())
}

/// Bubblewrap forwards passwords to apksigner inside a double quoted shell
/// string, so characters the shell interprets there cannot be used.
pub fn validate_password(password: &str) -> Result<()> {
    if password.chars().count() < 6 {
        bail!("Passwords need at least 6 characters.");
    }
    if password
        .chars()
        .any(|c| c.is_control() || "\"$`\\".contains(c))
    {
        bail!("Passwords cannot contain \" $ ` or \\ because Bubblewrap cannot pass them safely.");
    }
    Ok(())
}

pub fn validate_alias(alias: &str) -> Result<()> {
    if alias.is_empty()
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
        || alias.starts_with('-')
    {
        bail!("Key aliases use letters, digits, \"_\", \"-\" and \".\".");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_addresses_get_a_placeholder_package_id() {
        assert_eq!(suggest_package_id("127.0.0.1:8099", ""), "com.example.app");
    }

    #[test]
    fn package_ids_are_suggested_from_the_domain() {
        assert_eq!(
            suggest_package_id("myapp.example.com", ""),
            "com.example.myapp"
        );
        assert_eq!(suggest_package_id("www.example.com", ""), "com.example");
        assert_eq!(
            suggest_package_id("1-two.new.io", ""),
            "io.new_app.app_1_two"
        );
        assert_eq!(suggest_package_id("localhost:8080", ""), "localhost.app");
        assert_eq!(
            suggest_package_id("shop.example.com", "org.me"),
            "org.me.shop"
        );
        for host in ["myapp.example.com", "1-two.new.io", "xn--bcher-kva.de", "a"] {
            validate_package_id(&suggest_package_id(host, "")).unwrap();
        }
    }

    #[test]
    fn invalid_package_ids_are_rejected() {
        for bad in [
            "",
            "single",
            "com.1abc",
            "com.ex-ample",
            "com..a",
            "com.class",
        ] {
            assert!(validate_package_id(bad).is_err(), "{bad}");
        }
        validate_package_id("com.example.my_app2").unwrap();
    }

    #[test]
    fn colours_hosts_and_passwords() {
        assert_eq!(normalize_color("#fa0").unwrap(), "#FFAA00");
        assert_eq!(normalize_color("336699").unwrap(), "#336699");
        assert!(normalize_color("red").is_err());
        validate_host("app.example.com").unwrap();
        validate_host("localhost:8000").unwrap();
        assert!(validate_host("https://example.com").is_err());
        assert!(validate_host("example.com/path").is_err());
        assert!(validate_password("short").is_err());
        assert!(validate_password("abc$(id)def").is_err());
        validate_password("correct horse!").unwrap();
        assert!(validate_alias("-bad").is_err());
        assert!(validate_version_code(0).is_err());
    }
}
