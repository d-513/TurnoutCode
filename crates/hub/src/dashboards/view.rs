//! Addresses of a dashboard's page: `{project}.{name}.{expires}.{mac}`, like the artifacts' view token but
//! with a key of its own and the dashboard's name bound in, so one dashboard's address opens only it.

use turnout_protocol::{api::API_PREFIX, dashboards::DashboardViewUrl, ids::ProjectId};

/// How long an address works at least; it works up to twice as long and stays the same meanwhile.
const TTL_MS: i64 = 4 * 3600 * 1000;

fn mac(secret: &str, p: ProjectId, name: &str, expires: i64) -> String {
    let key = blake3::derive_key("turnout 2026 dashboard view urls", secret.as_bytes());
    let mac = blake3::keyed_hash(&key, format!("{p}.{name}.{expires}").as_bytes());
    mac.to_hex()[..32].to_owned()
}

pub fn url(secret: &str, p: ProjectId, name: &str, now: i64) -> DashboardViewUrl {
    let expires_at = (now / TTL_MS + 2) * TTL_MS;
    let token = format!(
        "{p}.{name}.{expires_at}.{}",
        mac(secret, p, name, expires_at)
    );
    DashboardViewUrl {
        url: format!("{API_PREFIX}/dashboards/view/{token}/"),
        expires_at,
    }
}

/// The project and dashboard an address is for, while it works.
pub fn check(secret: &str, token: &str, now: i64) -> Option<(ProjectId, String)> {
    let mut parts = token.splitn(4, '.');
    let p: ProjectId = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let expires: i64 = parts.next()?.parse().ok()?;
    let given = parts.next()?;
    (expires > now && crate::crypto::ct_eq(given, &mac(secret, p, name, expires)))
        .then(|| (p, name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_opens_one_dashboard_until_it_expires() {
        let p = ProjectId::new();
        let u = url("secret", p, "fan-out", 1_000);
        let token = u
            .url
            .split("/dashboards/view/")
            .nth(1)
            .unwrap()
            .trim_end_matches('/');
        assert_eq!(check("secret", token, 2_000), Some((p, "fan-out".into())));
        assert_eq!(check("other", token, 2_000), None);
        assert_eq!(check("secret", token, u.expires_at), None);
        let other = token.replacen("fan-out", "other", 1);
        assert_eq!(check("secret", &other, 2_000), None);
    }
}
