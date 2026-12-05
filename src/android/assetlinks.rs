//! Digital Asset Links: generating `assetlinks.json` and checking the hosted copy.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::pwa::diagnostics::{Check, Level, Status};
use crate::pwa::discovery::{self, Response};

pub const RELATION: &str = "delegate_permission/common.handle_all_urls";

/// Canonical form: 32 upper case hex pairs separated by colons.
pub fn normalize_fingerprint(input: &str) -> Result<String> {
    let digits: String = input
        .trim()
        .chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .collect();
    if digits.len() != 64 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("A SHA-256 fingerprint has 32 pairs of hexadecimal digits.");
    }
    let upper = digits.to_ascii_uppercase();
    Ok((0..32)
        .map(|i| &upper[i * 2..i * 2 + 2])
        .collect::<Vec<_>>()
        .join(":"))
}

pub fn generate(package_id: &str, fingerprints: &[String]) -> Result<String> {
    crate::bubblewrap::validation::validate_package_id(package_id)?;
    let mut list = Vec::new();
    for f in fingerprints {
        let f = normalize_fingerprint(f)?;
        if !list.contains(&f) {
            list.push(f);
        }
    }
    if list.is_empty() {
        bail!("Add at least one certificate fingerprint first.");
    }
    Ok(serde_json::to_string_pretty(&json!([{
        "relation": [RELATION],
        "target": {
            "namespace": "android_app",
            "package_name": package_id,
            "sha256_cert_fingerprints": list,
        }
    }]))?)
}

pub fn hosted_url(host: &str) -> String {
    format!("https://{host}/.well-known/assetlinks.json")
}

fn check(status: Status, title: &str, detail: impl Into<String>) -> Check {
    Check::new(Level::Mandatory, status, title, detail)
}

/// Judge the content of a hosted file against the app's identity.
pub fn evaluate(response: &Response, package_id: &str, expected: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    out.push(if response.url.scheme() == "https" {
        check(Status::Passed, "HTTPS", "The file was fetched over HTTPS.")
    } else {
        check(
            Status::Failed,
            "HTTPS",
            "Android only reads the file over HTTPS.",
        )
    });
    if (300..400).contains(&response.status) {
        out.push(check(
            Status::Failed,
            "No redirect",
            format!(
                "The server answered {} → {}. Android does not follow redirects for asset links.",
                response.status,
                response.location.as_deref().unwrap_or("unknown")
            ),
        ));
        return out;
    }
    out.push(check(Status::Passed, "No redirect", "Served directly."));
    if response.status != 200 {
        out.push(check(
            Status::Failed,
            "HTTP status",
            format!(
                "Expected 200 but got {}. Upload the file to exactly /.well-known/assetlinks.json.",
                response.status
            ),
        ));
        return out;
    }
    out.push(check(Status::Passed, "HTTP status", "200 OK."));
    let content_type = response.content_type.to_lowercase();
    out.push(if content_type.starts_with("application/json") {
        check(Status::Passed, "Content type", &response.content_type)
    } else {
        check(
            Status::Failed,
            "Content type",
            format!(
                "Expected application/json, got \"{}\". Fix the server's MIME type.",
                response.content_type
            ),
        )
    });
    let statements: Vec<Value> = match serde_json::from_slice(&response.body) {
        Ok(Value::Array(list)) => list,
        Ok(_) => {
            out.push(check(
                Status::Failed,
                "Valid JSON",
                "The top level must be a list of statements.",
            ));
            return out;
        }
        Err(e) => {
            out.push(check(Status::Failed, "Valid JSON", e.to_string()));
            return out;
        }
    };
    out.push(check(Status::Passed, "Valid JSON", "Parsed successfully."));

    let for_package: Vec<&Value> = statements
        .iter()
        .filter(|s| {
            s["target"]["namespace"] == "android_app" && s["target"]["package_name"] == package_id
        })
        .collect();
    if for_package.is_empty() {
        out.push(check(
            Status::Failed,
            "Package ID",
            format!("No android_app statement names {package_id}."),
        ));
        return out;
    }
    out.push(check(Status::Passed, "Package ID", package_id));
    let related: Vec<&&Value> = for_package
        .iter()
        .filter(|s| {
            s["relation"]
                .as_array()
                .is_some_and(|r| r.iter().any(|v| v == RELATION))
        })
        .collect();
    if related.is_empty() {
        out.push(check(
            Status::Failed,
            "Relation",
            format!("The relation {RELATION} is missing."),
        ));
        return out;
    }
    out.push(check(Status::Passed, "Relation", RELATION));
    let published: Vec<String> = related
        .iter()
        .filter_map(|s| s["target"]["sha256_cert_fingerprints"].as_array())
        .flatten()
        .filter_map(|v| normalize_fingerprint(v.as_str()?).ok())
        .collect();
    if expected.is_empty() {
        out.push(check(
            Status::NotChecked,
            "Certificate fingerprints",
            format!(
                "No expected fingerprint is known. The file lists {}.",
                published.len()
            ),
        ));
    }
    for want in expected {
        let found = normalize_fingerprint(want).is_ok_and(|w| published.contains(&w));
        out.push(check(
            if found {
                Status::Passed
            } else {
                Status::Failed
            },
            "Certificate fingerprint",
            format!(
                "{want}{}",
                if found {
                    " is listed."
                } else {
                    " is NOT listed."
                }
            ),
        ));
    }
    out
}

/// Fetch and evaluate the hosted file.
pub fn verify(host: &str, package_id: &str, expected: &[String]) -> Result<Vec<Check>> {
    crate::bubblewrap::validation::validate_host(host)?;
    let response = discovery::fetch_no_redirect(&hosted_url(host), 1 << 20)?;
    Ok(evaluate(&response, package_id, expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(byte: &str) -> String {
        [byte; 32].join(":")
    }

    fn response(status: u16, kind: &str, body: &str) -> Response {
        Response {
            url: url::Url::parse("https://example.com/.well-known/assetlinks.json").unwrap(),
            status,
            content_type: kind.into(),
            location: None,
            body: body.into(),
        }
    }

    #[test]
    fn generates_the_expected_structure() {
        let lower = fp("ab").to_lowercase();
        let text = generate("com.example.myapp", &[lower, fp("AB")]).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v[0]["relation"][0], RELATION);
        assert_eq!(v[0]["target"]["package_name"], "com.example.myapp");
        assert_eq!(
            v[0]["target"]["sha256_cert_fingerprints"],
            json!([fp("AB")])
        );
        assert!(generate("com.example.myapp", &[]).is_err());
        assert!(generate("com.example.myapp", &["12:34".into()]).is_err());
        assert!(generate("bad", &[fp("AA")]).is_err());
    }

    #[test]
    fn evaluates_hosted_files() {
        let body = generate("com.example.app", &[fp("01")]).unwrap();
        let good = evaluate(
            &response(200, "application/json; charset=utf-8", &body),
            "com.example.app",
            &[fp("01")],
        );
        assert!(good.iter().all(|c| c.status == Status::Passed), "{good:?}");

        let failed = |checks: Vec<Check>, title: &str| {
            checks
                .iter()
                .any(|c| c.title == title && c.status == Status::Failed)
        };
        let r = response(200, "text/html", &body);
        assert!(failed(evaluate(&r, "com.example.app", &[]), "Content type"));
        let r = response(301, "", "");
        assert!(failed(evaluate(&r, "com.example.app", &[]), "No redirect"));
        let r = response(404, "", "");
        assert!(failed(evaluate(&r, "com.example.app", &[]), "HTTP status"));
        let r = response(200, "application/json", "{");
        assert!(failed(evaluate(&r, "com.example.app", &[]), "Valid JSON"));
        let r = response(200, "application/json", &body);
        assert!(failed(evaluate(&r, "com.other.app", &[]), "Package ID"));
        assert!(failed(
            evaluate(&r, "com.example.app", &[fp("02")]),
            "Certificate fingerprint"
        ));
    }
}
