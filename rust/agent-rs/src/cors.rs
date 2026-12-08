//! `withCors` and `isLoopbackOrigin` from `src/agent/routes.ts`.

use crate::{Request, Response};

/// `isLoopbackOrigin`: a loopback or Tauri host over http, https or tauri.
pub fn is_loopback_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let loopback_host = matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1" | "tauri.localhost" | "ipc.localhost")
    );
    let allowed_protocol = matches!(url.scheme(), "http" | "https" | "tauri");
    loopback_host && allowed_protocol
}

/// `withCors`: the CORS headers for a loopback `Origin`, the response unchanged otherwise.
pub fn with_cors(request: &Request, mut response: Response) -> Response {
    let Some(origin) = request.header("origin").filter(|o| !o.is_empty()) else {
        return response;
    };
    if !is_loopback_origin(origin) {
        return response;
    }
    response.set_header("Access-Control-Allow-Origin", origin);
    response.set_header("Access-Control-Allow-Credentials", "true");
    response.set_header(
        "Access-Control-Allow-Headers",
        "Authorization, Content-Type, Accept",
    );
    response.set_header(
        "Access-Control-Allow-Methods",
        "GET, PUT, POST, PATCH, DELETE, OPTIONS, HEAD",
    );
    response.set_header("Vary", "Origin");
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts_over_allowed_schemes() {
        for origin in [
            "http://localhost:1420",
            "tauri://localhost",
            "https://tauri.localhost",
            "http://ipc.localhost",
            "http://[::1]:5173",
            "HTTP://LOCALHOST",
            "http://user@localhost",
        ] {
            assert!(is_loopback_origin(origin), "{origin}");
        }
        for origin in [
            "https://example.com",
            "file://localhost",
            "null",
            "http://localhost.example.com",
            "ftp://localhost",
            "",
        ] {
            assert!(!is_loopback_origin(origin), "{origin}");
        }
    }
}
