//! **Security**: the Stash server's username and password, set, changed or removed, and a new API
//! key made, from the television — what the web interface's *Settings → Security* does.
//!
//! Each of these changes what this television itself must send to be let in, so each ends with
//! [`adopt`], which puts the right credential in the live server client *and* in the kept
//! sign-in, so the app carries on and still signs in after a restart. How Stash behaves decides
//! what that credential is (checked against Stash v0.32):
//!
//! - **A username and password set or changed**: Stash keeps its API key, but a Stash that had no
//!   password has none. So the television signs in again with the new username and password
//!   (`gateway::key_for`, the sign-in screen's own way), which answers the account's key and makes
//!   one if there is none.
//! - **The password removed**: Stash then refuses *every* API key, so the television switches to
//!   sending none ([`super::NO_PASSWORD`]).
//! - **A new API key**: the old one stops working at once; the television switches to the new one.
//!   Stash makes no key without a password, so this is offered only when there is one.
//!
//! The password is never kept: it goes to Stash once in the change and once in the sign-in, and is
//! dropped. The draft that holds it while it is typed is cleared once it is used.
//!
//! Everything that talks to Stash blocks on the network, so it is called from a worker thread
//! (`screens::stash_security`); [`adopt`] is called from the frame, with the answer.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::sync::Mutex;

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// Stash's username (`""`: it has no password). **Blocking.**
pub(crate) fn username(client: &Client) -> Result<String, GqlError> {
    let data = query(client, "{ configuration { general { username } } }", json!({}))?;
    Ok(data["configuration"]["general"]["username"].as_str().unwrap_or("").to_string())
}

/// Why a change did not go through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SecurityError {
    /// Stash took the change, but signing in with the new username and password failed, so this
    /// television has no key to go on with: the sign-in screen is the way back in.
    SavedButSignedOut,
    Gql(GqlError),
}

impl From<GqlError> for SecurityError {
    fn from(e: GqlError) -> Self {
        SecurityError::Gql(e)
    }
}

/// Set (or change) Stash's username and password, then sign in with them; answers the API key
/// this television goes on with. **Blocking.**
pub(crate) fn set_credentials(client: &Client, username: &str, password: &str) -> Result<String, SecurityError> {
    query(client, "mutation Credentials($input: ConfigGeneralInput!) { configureGeneral(input: $input) { username } }",
        json!({ "input": { "username": username, "password": password } }))?;
    match super::gateway::key_for(client, username, password) {
        Ok(Some(key)) => Ok(key),
        Ok(None) | Err(_) => Err(SecurityError::SavedButSignedOut),
    }
}

/// Remove Stash's username and password: anyone on the network can then open it. Answers the
/// credential this television goes on with (none). **Blocking.**
pub(crate) fn remove_credentials(client: &Client) -> Result<String, GqlError> {
    query(client, "mutation Credentials($input: ConfigGeneralInput!) { configureGeneral(input: $input) { username } }",
        json!({ "input": { "username": "", "password": "" } }))?;
    Ok(super::NO_PASSWORD.to_string())
}

/// Make a new API key; the old one stops working. Answers the new key. **Blocking.**
pub(crate) fn new_key(client: &Client) -> Result<String, GqlError> {
    let data = query(client, "mutation NewKey { generateAPIKey(input: { clear: false }) }", json!({}))?;
    data["generateAPIKey"].as_str().filter(|k| !k.is_empty()).map(str::to_string).ok_or(GqlError::Malformed)
}

/// Go on with `credential` (an API key, or [`super::NO_PASSWORD`]): the current server's client
/// sends it from the next request, and the kept sign-in is updated (with `username` as the name
/// shown, when given) and written, so the next start signs in with it too.
pub(crate) fn adopt(credential: &str, username: Option<&str>) {
    if let Some(client) = crate::catalog::client_opt() {
        client.set_token(credential);
    }
    if let Some(mut stored) = crate::jf::store::current() {
        stored.token = credential.to_string();
        if let Some(name) = username.filter(|n| !n.is_empty()) {
            stored.user_name = name.to_string();
        }
        crate::jf::store::set_live(Some(stored));
        let roster = crate::jf::store::roster();
        let _ = nj_base::storage_worker::submit_retained(move || crate::jf::store::persist(&roster));
    }
    nj_base::eventlog::log("stash: this TV now signs in with the server's new credential");
}

/// A username and password being typed, kept between the credentials page and the text editor.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) again: String,
}

// Written by hand so the passwords never reach a log line or a test failure.
impl std::fmt::Debug for Draft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Draft").field("username", &self.username).finish_non_exhaustive()
    }
}

/// Which of a [`Draft`]'s fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Username,
    Password,
    Again,
}

impl Field {
    /// Whether the field is a password (drawn as dots, never shown).
    pub(crate) fn secret(self) -> bool {
        self != Field::Username
    }
}

/// What is wrong with a draft, if anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftProblem {
    /// A field is empty.
    Incomplete,
    /// The two passwords differ.
    Mismatch,
}

impl Draft {
    /// A field's text.
    pub(crate) fn get(&self, field: Field) -> &str {
        match field {
            Field::Username => &self.username,
            Field::Password => &self.password,
            Field::Again => &self.again,
        }
    }

    /// Whether it can be saved, and why not.
    pub(crate) fn check(&self) -> Result<(), DraftProblem> {
        if self.username.trim().is_empty() || self.password.is_empty() || self.again.is_empty() {
            return Err(DraftProblem::Incomplete);
        }
        if self.password != self.again {
            return Err(DraftProblem::Mismatch);
        }
        Ok(())
    }
}

static DRAFT: Mutex<Option<Draft>> = Mutex::new(None);

/// Start a draft with `username` (Stash's current one) filled in.
pub(crate) fn start_draft(username: &str) {
    *DRAFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Draft { username: username.to_string(), ..Draft::default() });
}

/// The draft (empty when none was started).
pub(crate) fn draft() -> Draft {
    DRAFT.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// Set one of the draft's fields (the text editor, on OK).
pub(crate) fn set_draft(field: Field, text: String) {
    let mut d = DRAFT.lock().unwrap_or_else(|e| e.into_inner());
    let draft = d.get_or_insert_with(Draft::default);
    match field {
        Field::Username => draft.username = text,
        Field::Password => draft.password = text,
        Field::Again => draft.again = text,
    }
    drop(d);
    nj_machine::idle::invalidate();
}

/// Forget the draft, passwords and all (once saved, or when the page closes).
pub(crate) fn clear_draft() {
    *DRAFT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_needs_every_field_and_matching_passwords() {
        let _serial = nj_base::testlock::serial();
        start_draft("admin");
        assert_eq!(draft().check(), Err(DraftProblem::Incomplete));
        set_draft(Field::Password, "one".into());
        set_draft(Field::Again, "two".into());
        assert_eq!(draft().check(), Err(DraftProblem::Mismatch));
        set_draft(Field::Again, "one".into());
        assert_eq!(draft().check(), Ok(()));
        assert!(!format!("{:?}", draft()).contains("one"), "passwords never reach a log line");
        clear_draft();
        assert_eq!(draft(), Draft::default());
    }

    #[test]
    fn only_the_password_fields_are_secret() {
        assert!(!Field::Username.secret());
        assert!(Field::Password.secret() && Field::Again.secret());
    }
}
