use super::http::Request;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub fn constant_eq(left: &[u8], right: &[u8]) -> bool {
    let length = left.len().max(right.len());
    let mut difference = left.len() ^ right.len();
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

pub fn random_secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has no source of random numbers");
    URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reject {
    pub status: u16,
    pub text: &'static str,
}

fn reject(status: u16, text: &'static str) -> Result<(), Reject> {
    Err(Reject { status, text })
}

#[derive(Clone)]
pub struct Rules {
    pub host: String,
    pub origin: String,
    pub csp: String,
}

impl Rules {
    pub fn new(port: u16) -> Self {
        Self {
            host: format!("127.0.0.1:{port}"),
            origin: format!("http://127.0.0.1:{port}"),
            csp: format!(
                "default-src 'self'; connect-src 'self' ws://127.0.0.1:{port}; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; require-trusted-types-for 'script'"
            ),
        }
    }

    pub fn headers(&self) -> Vec<(&'static str, String)> {
        vec![
            ("Content-Security-Policy", self.csp.clone()),
            ("X-Content-Type-Options", "nosniff".into()),
            ("Referrer-Policy", "no-referrer".into()),
            ("Cache-Control", "no-store".into()),
            ("Cross-Origin-Resource-Policy", "same-origin".into()),
            ("Cross-Origin-Opener-Policy", "same-origin".into()),
            ("X-Frame-Options", "DENY".into()),
        ]
    }

    pub fn check(&self, request: &Request, upgrade: bool) -> Result<(), Reject> {
        if request.minor != 1 {
            return reject(400, "Only HTTP/1.1 is served.");
        }
        match request.count("host") {
            1 => {}
            0 => return reject(400, "The Host header is missing."),
            _ => return reject(400, "There is more than one Host header."),
        }
        if request.header("host") != Some(self.host.as_str()) {
            return reject(421, "This server answers only at its own address.");
        }
        if request.method != "GET" && request.method != "POST" {
            return reject(405, "Only GET and POST are served.");
        }
        if request.target.contains('?') {
            return reject(400, "A query string is not accepted.");
        }
        if !request.target.starts_with('/')
            || request.target.contains("..")
            || request.target.contains('\\')
        {
            return reject(400, "The path is not valid.");
        }
        if request.count("origin") > 1 {
            return reject(400, "There is more than one Origin header.");
        }
        match request.header("origin") {
            Some(origin) if origin == self.origin => {}
            Some(_) => {
                return reject(
                    403,
                    "This page may not use the program from another origin.",
                );
            }
            None if request.method == "POST" || upgrade => {
                return reject(403, "The Origin header is required.");
            }
            None => {}
        }
        if let Some(site) = request.header("sec-fetch-site") {
            let navigation = request.method == "GET"
                && request.header("sec-fetch-mode") == Some("navigate")
                && request.header("sec-fetch-dest") == Some("document")
                && !request.target.starts_with("/api");
            if site != "same-origin" && site != "none" && !navigation {
                return reject(403, "Requests from another site are refused.");
            }
        }
        Ok(())
    }
}
