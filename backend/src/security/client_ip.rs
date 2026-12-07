//! The client IP address: `X-Forwarded-For` is honoured only when the direct peer is an internal proxy (private or
//! loopback address, e.g. the nginx container), so clients cannot spoof their address.

use std::net::{IpAddr, SocketAddr};

use axum::extract::ConnectInfo;
use axum::http::Request;

fn is_internal(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6
                    .to_ipv4_mapped()
                    .map(|m| is_internal(&IpAddr::V4(m)))
                    .unwrap_or(false)
        }
    }
}

pub fn resolve<B>(req: &Request<B>) -> String {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    if !is_internal(&peer) {
        return peer.to_string();
    }
    let forwarded: Vec<String> = req
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if forwarded.is_empty() {
        return peer.to_string();
    }
    // Walk from the right: the first address that is not an internal proxy is the client.
    for entry in forwarded.iter().rev() {
        match entry.parse::<IpAddr>() {
            Ok(ip) if is_internal(&ip) => continue,
            _ => return entry.clone(),
        }
    }
    forwarded[0].clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    fn request(peer: &str, xff: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder().uri("/");
        if let Some(v) = xff {
            builder = builder.header("x-forwarded-for", v);
        }
        let mut req = builder.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        req
    }

    #[test]
    fn trusts_forwarded_for_only_behind_an_internal_proxy() {
        assert_eq!(
            resolve(&request("172.18.0.5:1234", Some("203.0.113.9"))),
            "203.0.113.9"
        );
        assert_eq!(
            resolve(&request(
                "172.18.0.5:1234",
                Some("198.51.100.1, 203.0.113.9, 10.0.0.2")
            )),
            "203.0.113.9"
        );
        assert_eq!(
            resolve(&request("198.51.100.7:1234", Some("1.2.3.4"))),
            "198.51.100.7"
        );
        assert_eq!(resolve(&request("127.0.0.1:1", None)), "127.0.0.1");
    }
}
