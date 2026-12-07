//! The httpOnly cookie that carries the refresh token, scoped to the auth endpoints.

use std::time::Duration;

use axum::http::HeaderMap;

pub const COOKIE_NAME: &str = "refresh_token";
pub const COOKIE_PATH: &str = "/api/v1/auth";

#[derive(Clone, Debug)]
pub struct RefreshCookies {
    pub secure: bool,
    pub same_site: String,
    pub max_age: Duration,
}

impl RefreshCookies {
    fn build(&self, value: &str, max_age_secs: i64) -> String {
        let expires = if max_age_secs > 0 {
            chrono::Utc::now() + chrono::Duration::seconds(max_age_secs)
        } else {
            chrono::DateTime::UNIX_EPOCH
        };
        let mut cookie = format!(
            "{COOKIE_NAME}={value}; Path={COOKIE_PATH}; Max-Age={max_age_secs}; Expires={}",
            expires.format("%a, %d %b %Y %H:%M:%S GMT")
        );
        if self.secure {
            cookie.push_str("; Secure");
        }
        cookie.push_str("; HttpOnly");
        if !self.same_site.is_empty() {
            cookie.push_str("; SameSite=");
            cookie.push_str(&self.same_site);
        }
        cookie
    }

    pub fn issue(&self, refresh_token: &str) -> String {
        self.build(refresh_token, self.max_age.as_secs() as i64)
    }

    pub fn clear(&self) -> String {
        self.build("", 0)
    }
}

/// The value of a cookie in the request's `Cookie` headers.
pub fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| {
            let (k, v) = pair.trim().split_once('=')?;
            (k.trim() == name).then(|| v.trim().to_string())
        })
        .find(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_and_clears_the_cookie() {
        let cookies = RefreshCookies {
            secure: true,
            same_site: "Strict".into(),
            max_age: Duration::from_secs(60),
        };
        let issued = cookies.issue("abc");
        assert!(issued.starts_with("refresh_token=abc; Path=/api/v1/auth; Max-Age=60; Expires="));
        assert!(issued.ends_with("; Secure; HttpOnly; SameSite=Strict"));
        assert!(
            cookies
                .clear()
                .contains("Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
        );
    }

    #[test]
    fn reads_the_cookie_among_others() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "cookie",
            "theme=dark; refresh_token=xyz; lang=id".parse().unwrap(),
        );
        assert_eq!(read_cookie(&headers, COOKIE_NAME).as_deref(), Some("xyz"));
        assert_eq!(read_cookie(&headers, "missing"), None);
    }
}
