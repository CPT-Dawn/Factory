//! GitHub's REST API over HTTPS from inside the daemon, signed in with the token `gh` keeps. A read
//! costs under a millisecond of CPU, where a `gh api` process costs about 80.

use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ureq::Agent;
use ureq::config::RedirectAuthHeaders;
use ureq::http::HeaderValue;
use ureq::http::header::{ACCEPT, AUTHORIZATION, IF_NONE_MATCH};
use ureq::tls::TlsConfig;

use crate::gh::{Answer, HOST, printed};

/// How long one request may take, from looking up the host to the last byte of the answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long gh may take to give its token.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long after a request the next one may still use its connection. GitHub closes one left idle
/// for 30 s, as long as a wait leaves between two looks: a request that crosses with the close gets
/// no answer.
const IDLE: Duration = Duration::from_secs(25);
/// The largest answer read: a page of 100 workflow runs is over a megabyte.
const LARGEST: u64 = 64 << 20;

/// Where the requests, and the token with them, go.
#[derive(Clone, Copy, Debug)]
pub enum Api {
    GitHub,
    /// Plain HTTP to this port of 127.0.0.1, for the tests.
    Loopback(u16),
}

/// The API of [`HOST`], over connections kept between the reads.
pub struct Https {
    base: String,
    agent: Agent,
    /// gh's token as the `Authorization` header, which its Debug hides; none before the first read.
    token: Mutex<Option<HeaderValue>>,
    /// Until when every read is gh's, once one got no answer here; none while they do.
    off: Mutex<Option<Instant>>,
    /// How long that lasts.
    again: Duration,
}

impl Https {
    pub fn new(api: Api, again: Duration) -> Https {
        // ring is half the size of rustls' default, aws-lc-rs, and builds without cmake.
        #[expect(
            deprecated,
            reason = "ring has no post-quantum key exchange, which this does without"
        )]
        let crypto = Arc::new(rustls::crypto::ring::default_provider());
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .redirect_auth_headers(RedirectAuthHeaders::SameHost)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .max_idle_age(IDLE)
            .user_agent("factory")
            .tls_config(
                TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(crypto)
                    .build(),
            );
        let (base, config) = match api {
            Api::GitHub => (format!("https://api.{HOST}"), config.https_only(true)),
            Api::Loopback(port) => (format!("http://127.0.0.1:{port}"), config.proxy(None)),
        };
        Https {
            base,
            agent: config.build().new_agent(),
            token: Mutex::new(None),
            off: Mutex::new(None),
            again,
        }
    }

    /// GitHub's answer to a read of `path` with `etag` as If-None-Match, whatever its status; none
    /// when gh has to read it: gh has no token, or no answer came now or a moment ago.
    pub(crate) fn answer(&self, path: &str, etag: Option<&str>) -> Option<Answer> {
        if self.is_off() {
            return None;
        }
        match self.asked(path, etag) {
            Ok(answer) => {
                *locked(&self.off) = None;
                Some(answer)
            }
            Err(why) => {
                self.turn_off(&why);
                None
            }
        }
    }

    fn is_off(&self) -> bool {
        locked(&self.off).is_some_and(|until| Instant::now() < until)
    }

    fn turn_off(&self, why: &str) {
        let mut off = locked(&self.off);
        if off.is_none() {
            eprintln!("factory: cannot read GitHub over HTTPS, so gh reads it: {why}");
        }
        *off = Some(Instant::now() + self.again);
    }

    /// Asks with the token kept, and once more when GitHub refuses it and gh has another by now.
    fn asked(&self, path: &str, etag: Option<&str>) -> Result<Answer, String> {
        let get = |token| self.get(path, etag, token).map_err(|e| e.to_string());
        let token = self.token(None)?;
        let answer = get(&token)?;
        if answer.status() != 401 {
            return Ok(answer);
        }
        let fresh = self.token(Some(&token))?;
        if fresh == token {
            return Ok(answer);
        }
        get(&fresh)
    }

    fn get(
        &self,
        path: &str,
        etag: Option<&str>,
        token: &HeaderValue,
    ) -> Result<Answer, ureq::Error> {
        let mut request = self
            .agent
            .get(format!("{}/{path}", self.base))
            .header(AUTHORIZATION, token)
            // As gh sends them: an ETag holds only for the same Accept.
            .header(ACCEPT, "*/*")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let mut response = request.call()?;
        let body = response
            .body_mut()
            .with_config()
            .limit(LARGEST)
            .lossy_utf8(true)
            .read_to_string()?;
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)));
        Ok(Answer::over_https(
            response.status().as_u16(),
            headers,
            body,
        ))
    }

    /// The token kept, or gh's when none is kept or GitHub `refused` that one. The reads that need
    /// it meanwhile wait for the one `gh`, and share its failure.
    fn token(&self, refused: Option<&HeaderValue>) -> Result<HeaderValue, String> {
        let mut kept = locked(&self.token);
        if let Some(token) = kept.as_ref().filter(|token| Some(*token) != refused) {
            return Ok(token.clone());
        }
        if self.is_off() {
            return Err("no read goes over HTTPS for now".to_owned());
        }
        *kept = None;
        let mut cmd = Command::new("gh");
        cmd.args(["auth", "token", "--hostname", HOST]);
        let token = printed(cmd, TOKEN_TIMEOUT).map_err(|e| {
            let why = format!("gh gives no token: {e}");
            // Before the lock is let go, so the next read in the queue sees it.
            self.turn_off(&why);
            why
        })?;
        let mut token = HeaderValue::try_from(format!("Bearer {}", token.trim()))
            .map_err(|_| "gh's token is not one line of text".to_owned())?;
        token.set_sensitive(true);
        *kept = Some(token.clone());
        Ok(token)
    }
}

fn locked<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}
