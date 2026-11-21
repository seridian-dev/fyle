//! Test-only fake network. Routes are consumed in order per URL; unmatched calls fail.

use super::http::{HttpClient, HttpError, HttpResponse};
use std::collections::VecDeque;
use std::sync::Mutex;

/// One recorded request, for asserting what was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub method: &'static str,
    pub url: String,
    pub form: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
}

/// URL plus its queued outcomes, consumed front to back.
type Route = (String, VecDeque<Result<HttpResponse, HttpError>>);

#[derive(Default)]
pub struct FakeHttp {
    routes: Mutex<Vec<Route>>,
    recorded: Mutex<Vec<Recorded>>,
}

impl FakeHttp {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a successful response for `url`.
    pub fn reply(&self, url: &str, status: u16, body: &str) -> &Self {
        self.push(
            url,
            Ok(HttpResponse {
                status,
                body: body.as_bytes().to_vec(),
            }),
        );
        self
    }

    /// Queue a transport failure for `url`.
    pub fn fail(&self, url: &str, error: HttpError) -> &Self {
        self.push(url, Err(error));
        self
    }

    fn push(&self, url: &str, outcome: Result<HttpResponse, HttpError>) {
        let mut routes = self.routes.lock().expect("routes lock");
        match routes.iter_mut().find(|(route, _)| route == url) {
            Some((_, queue)) => queue.push_back(outcome),
            None => routes.push((url.to_owned(), VecDeque::from([outcome]))),
        }
    }

    /// Every request made so far, in order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.recorded.lock().expect("recorded lock").clone()
    }

    fn respond(&self, recorded: Recorded) -> Result<HttpResponse, HttpError> {
        let url = recorded.url.clone();
        self.recorded.lock().expect("recorded lock").push(recorded);
        let mut routes = self.routes.lock().expect("routes lock");
        routes
            .iter_mut()
            .find(|(route, _)| *route == url)
            .and_then(|(_, queue)| queue.pop_front())
            .unwrap_or_else(|| Err(HttpError::Transport(format!("no fake route for {url}"))))
    }
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

impl HttpClient for FakeHttp {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse, HttpError> {
        self.respond(Recorded {
            method: "GET",
            url: url.to_owned(),
            form: Vec::new(),
            headers: owned(headers),
        })
    }

    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<HttpResponse, HttpError> {
        self.respond(Recorded {
            method: "POST",
            url: url.to_owned(),
            form: owned(form),
            headers: owned(headers),
        })
    }
}
