//! Persists the root credential used by active-only clients alongside inactive
//! logins. Session IDs come from the managed grants, not a second identity store.
use super::AuthDotJson;
use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;
use std::io;

pub(in crate::auth) type DocumentEdit<'a> =
    dyn FnMut(&mut Option<AuthDocument>) -> io::Result<()> + 'a;

/// Only storage owners can read the complete document. Ordinary auth reads, including
/// credentials forwarded to another host, receive the active credential only.
#[derive(Clone, Serialize)]
pub(in crate::auth) struct AuthDocument {
    #[serde(flatten)]
    pub(in crate::auth) active: SavedLogin,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::auth) other_sessions: Vec<SavedLogin>,
}

// Decode the root first, so unrelated auth methods never interpret session fields.
impl<'de> Deserialize<'de> for AuthDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Root {
            #[serde(flatten)]
            auth: AuthDotJson,
            #[serde(flatten)]
            extra: std::collections::BTreeMap<String, serde_json::Value>,
        }
        let Root { auth, mut extra } = Root::deserialize(deserializer)?;
        if auth.resolved_mode() != codex_protocol::auth::AuthMode::Chatgpt {
            return Ok(Self::single(auth));
        }
        let session = extra
            .remove("session")
            .map(serde_json::from_value)
            .transpose()
            .map_err(serde::de::Error::custom)?
            .flatten();
        let other_sessions = extra
            .remove("other_sessions")
            .map(serde_json::from_value)
            .transpose()
            .map_err(serde::de::Error::custom)?
            .unwrap_or_default();
        Ok(Self {
            active: SavedLogin {
                auth,
                session,
                extra,
            },
            other_sessions,
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::auth) struct SavedLogin {
    #[serde(flatten)]
    pub(in crate::auth) auth: AuthDotJson,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::auth) session: Option<SavedSessionMetadata>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SavedSessionMetadata {
    pub last_used_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<SavedWorkspace>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct SavedWorkspace {
    pub account_id: String,
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_deactivated: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_fedramp_compliant_workspace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_access_with_session: Option<bool>,
}

impl AuthDocument {
    pub(in crate::auth) fn single(auth: AuthDotJson) -> Self {
        Self {
            active: SavedLogin::new(auth),
            other_sessions: Vec::new(),
        }
    }
}

fn login_user(auth: &AuthDotJson) -> Option<&str> {
    auth.tokens.as_ref()?.id_token.chatgpt_user_id.as_deref()
}

/// Stored logins belong to different ChatGPT users. Credentials that do not name
/// their user are told apart by account.
fn same_login(left: &AuthDotJson, right: &AuthDotJson) -> bool {
    match (login_user(left), login_user(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left.chatgpt_account_id() == right.chatgpt_account_id(),
    }
}

/// Stable across workspace changes and refreshes. Legacy credentials without an
/// OAuth login owner keep the identifier already returned by accountSession/list.
pub(in crate::auth) fn credential_id(auth: &AuthDotJson) -> Option<&str> {
    if auth.resolved_mode() != codex_protocol::auth::AuthMode::Chatgpt {
        return None;
    }
    auth.tokens.as_ref()?.managed_session_id()
}

impl SavedLogin {
    pub(in crate::auth) fn new(auth: AuthDotJson) -> Self {
        Self {
            auth,
            session: None,
            extra: Default::default(),
        }
    }

    pub(in crate::auth) fn id(&self) -> Option<&str> {
        credential_id(&self.auth)
    }

    pub(in crate::auth) fn metadata(&self) -> SavedSessionMetadata {
        self.session
            .clone()
            .unwrap_or_else(|| SavedSessionMetadata {
                last_used_at: self.auth.last_refresh.unwrap_or_else(Utc::now),
                workspaces: Vec::new(),
            })
    }

    fn mark_used(&mut self) {
        let mut metadata = self.metadata();
        metadata.last_used_at = Utc::now();
        self.session = Some(metadata);
    }
}

impl AuthDocument {
    pub(in crate::auth) fn logins(&self) -> impl Iterator<Item = &SavedLogin> {
        std::iter::once(&self.active).chain(&self.other_sessions)
    }

    pub(in crate::auth) fn login(&self, id: &str) -> io::Result<&SavedLogin> {
        self.logins()
            .find(|login| login.id() == Some(id))
            .ok_or_else(missing_login)
    }

    pub(in crate::auth) fn login_mut(&mut self, id: &str) -> io::Result<&mut SavedLogin> {
        std::iter::once(&mut self.active)
            .chain(&mut self.other_sessions)
            .find(|login| login.id() == Some(id))
            .ok_or_else(missing_login)
    }

    pub(in crate::auth) fn check_source(&self, id: &str) -> io::Result<()> {
        if self.active.id() != Some(id) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The active account changed",
            ));
        }
        Ok(())
    }

    /// A fresh sign-in replaces that user's grant and becomes active. Other logins are kept.
    pub(in crate::auth) fn install(&mut self, auth: AuthDotJson) -> io::Result<()> {
        if login_user(&auth).is_none() && auth.chatgpt_account_id().is_none() {
            return Err(missing_login());
        }
        self.other_sessions
            .retain(|login| !same_login(&login.auth, &auth));
        let previous = std::mem::replace(&mut self.active, SavedLogin::new(auth));
        if !same_login(&previous.auth, &self.active.auth) {
            self.other_sessions.push(previous);
        }
        self.active.mark_used();
        Ok(())
    }

    /// Makes a stored account active and queues the previous one behind the others.
    pub(in crate::auth) fn activate(&mut self, account_id: &str) -> bool {
        let Some(index) = self
            .other_sessions
            .iter()
            .position(|login| login.auth.has_account_id(account_id))
        else {
            return false;
        };
        let previous = self.promote(index);
        self.other_sessions.push(previous);
        true
    }

    /// Replaces the active login with an inactive one and returns the replaced login.
    pub(in crate::auth) fn promote(&mut self, index: usize) -> SavedLogin {
        let next = self.other_sessions.remove(index);
        let previous = std::mem::replace(&mut self.active, next);
        self.active.mark_used();
        previous
    }

    pub(in crate::auth) fn add(
        &mut self,
        auth: AuthDotJson,
        workspaces: Vec<SavedWorkspace>,
    ) -> io::Result<()> {
        let mut new_login = SavedLogin::new(auth);
        let id = new_login.id().ok_or_else(missing_login)?;
        if self
            .logins()
            .any(|login| login.id() == Some(id) || same_login(&login.auth, &new_login.auth))
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "This account is already signed in",
            ));
        }
        new_login.session = Some(SavedSessionMetadata {
            last_used_at: Utc::now(),
            workspaces,
        });
        self.active.session = Some(self.active.metadata());
        self.other_sessions.push(new_login);
        Ok(())
    }
}

pub(in crate::auth) fn missing_login() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "This account is no longer signed in",
    )
}

pub(in crate::auth) fn replace_grant(
    document: &mut Option<AuthDocument>,
    expected: &AuthDotJson,
    updated: &AuthDotJson,
) -> io::Result<()> {
    let login = document
        .as_mut()
        .and_then(|doc| {
            std::iter::once(&mut doc.active)
                .chain(&mut doc.other_sessions)
                .find(|login| &login.auth == expected)
        })
        .ok_or_else(|| io::Error::other("Credentials changed before refresh commit."))?;
    login.auth = updated.clone();
    Ok(())
}

#[cfg(test)]
#[path = "saved_sessions_tests.rs"]
mod tests;
