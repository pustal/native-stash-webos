//! The GraphQL transport: one `POST /graphql` per query, through the client's own door
//! ([`Client::stash_send`]), so it takes the same transport, resolve pin and credential policy as
//! every other request the app makes.
use crate::catalog::Client;
use crate::http::Method;
use serde_json::{json, Value};

/// Why a query has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GqlError {
    /// Nothing answered (or the client may not send to this server right now).
    Transport,
    /// The server wants a credential, or refused the one sent (HTTP 401 or 403).
    Unauthorized,
    /// Any other HTTP status that is not a success.
    Status(i32),
    /// The server answered with GraphQL errors; the first message.
    Server(String),
    /// The answer is not the JSON GraphQL promises.
    Malformed,
}

/// Run `document` with `variables` against the server `client` points at, as the holder of
/// `token` (an API key, or [`super::NO_PASSWORD`]), and return the answer's `data`.
///
/// A partial answer (data alongside errors) counts as an error: every query here asks for exactly
/// what one screen needs, and half of it is not something a screen can show correctly.
pub(crate) fn query(client: &Client, token: &str, document: &str, variables: Value) -> Result<Value, GqlError> {
    let key_header = super::credential(token).map(|k| format!("ApiKey: {k}"));
    send(client, key_header.as_deref(), document, variables)
}

/// [`query`] as the holder of a session cookie (`name=value`) from Stash's sign-in page instead of
/// a key. Only the username-and-password sign-in uses it, to read the account's API key.
pub(crate) fn query_with_cookie(client: &Client, cookie: &str, document: &str, variables: Value) -> Result<Value, GqlError> {
    send(client, Some(&format!("Cookie: {cookie}")), document, variables)
}

/// One `POST /graphql` carrying `credential` (a whole header line) when there is one.
fn send(client: &Client, credential: Option<&str>, document: &str, variables: Value) -> Result<Value, GqlError> {
    let body = serde_json::to_vec(&json!({ "query": document, "variables": variables })).map_err(|_| GqlError::Malformed)?;
    let mut headers = vec![crate::http::ACCEPT_JSON, "Content-Type: application/json"];
    headers.extend(credential);
    let reply = client.stash_send("/graphql", Method::Post, &headers, Some(&body)).ok_or(GqlError::Transport)?;
    if matches!(reply.status, 401 | 403) {
        return Err(GqlError::Unauthorized);
    }
    if !reply.ok() {
        return Err(GqlError::Status(reply.status));
    }
    let answer: Value = crate::http::compression::parse(&reply.body).map_err(|_| GqlError::Malformed)?;
    read_answer(answer)
}

/// The `data` of a GraphQL answer, or its first error.
fn read_answer(mut answer: Value) -> Result<Value, GqlError> {
    if let Some(first) = answer.get("errors").and_then(Value::as_array).and_then(|e| e.first()) {
        let message = first.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string();
        nj_base::eventlog::log(&format!("stash: the server answered a query with an error: {message}"));
        return Err(GqlError::Server(message));
    }
    match answer.get_mut("data").map(Value::take) {
        Some(data) if data.is_object() => Ok(data),
        _ => Err(GqlError::Malformed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_of_an_answer_is_returned() {
        let data = read_answer(json!({"data": {"version": {"version": "v0.32.1"}}})).unwrap();
        assert_eq!(data["version"]["version"], "v0.32.1");
    }

    #[test]
    fn an_answer_with_errors_is_an_error_even_with_data() {
        let e = read_answer(json!({"errors": [{"message": "bad id"}], "data": {"findScene": null}}));
        assert_eq!(e, Err(GqlError::Server("bad id".into())));
    }

    #[test]
    fn an_answer_without_data_is_malformed() {
        assert_eq!(read_answer(json!({"data": null})), Err(GqlError::Malformed));
        assert_eq!(read_answer(json!([])), Err(GqlError::Malformed));
    }
}
