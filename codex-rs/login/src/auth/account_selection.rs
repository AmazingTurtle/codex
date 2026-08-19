//! Selects and rotates persisted ChatGPT account bindings.

use super::*;

impl AuthManager {
    pub fn active_account_change_receiver(&self) -> watch::Receiver<u64> {
        self.active_account_change_tx.subscribe()
    }

    pub fn manual_chatgpt_account_selection(&self) -> Option<ChatgptAccountBinding> {
        let selection = self.manual_account_selection.read().ok()?;
        Some(ChatgptAccountBinding {
            account_id: selection.account_id.clone()?,
            manual_switch_revision: selection.revision,
        })
    }

    /// Selects the account a newly constructed session stays bound to.
    pub fn select_chatgpt_account_for_session(
        &self,
    ) -> std::io::Result<Option<ChatgptAccountBinding>> {
        Ok(self
            .persisted_chatgpt_account_id()?
            .map(|account_id| self.binding_for_account_id(account_id)))
    }

    /// Moves away from the account that reached a usage limit, excluding
    /// accounts already attempted by the current request.
    pub async fn rotate_chatgpt_account_after_limit(
        &self,
        expected_account_id: &str,
        attempted_account_ids: &[String],
        eligible_account_ids: Option<&[String]>,
    ) -> std::io::Result<Option<ChatgptAccountBinding>> {
        let _selection_permit = self
            .account_selection_lock
            .acquire()
            .await
            .map_err(std::io::Error::other)?;
        self.rotate_chatgpt_account_locked(
            expected_account_id,
            attempted_account_ids,
            eligible_account_ids,
        )
        .await
    }

    /// Replaces a session binding whose persisted account was removed.
    pub async fn replace_removed_chatgpt_account_for_session(
        &self,
        removed_account_id: &str,
        eligible_account_ids: &[String],
    ) -> std::io::Result<Option<ChatgptAccountBinding>> {
        let _selection_permit = self
            .account_selection_lock
            .acquire()
            .await
            .map_err(std::io::Error::other)?;
        self.rotate_chatgpt_account_locked(removed_account_id, &[], Some(eligible_account_ids))
            .await
    }

    /// Activates the next candidate after `expected_account_id` in stored order.
    async fn rotate_chatgpt_account_locked(
        &self,
        expected_account_id: &str,
        excluded_account_ids: &[String],
        eligible_account_ids: Option<&[String]>,
    ) -> std::io::Result<Option<ChatgptAccountBinding>> {
        let _rotation_guard = self
            .refresh_lock
            .acquire()
            .await
            .map_err(std::io::Error::other)?;
        let storage = create_auth_storage(
            self.codex_home.clone(),
            self.auth_credentials_store_mode,
            self.keyring_backend_kind,
        );
        let is_candidate = |account_id: &String| {
            !excluded_account_ids.contains(account_id)
                && eligible_account_ids.is_none_or(|eligible| eligible.contains(account_id))
                && self.is_chatgpt_account_eligible(account_id)
        };
        let selected = storage.edit_logins(|document| {
            let Some(document) = document
                .as_mut()
                .filter(|document| document.active.auth.resolved_mode() == AuthMode::Chatgpt)
            else {
                return Ok(None);
            };
            let mut account_ids = document
                .logins()
                .filter_map(|login| login.auth.chatgpt_account_id())
                .collect::<Vec<_>>();
            if let Some(index) = account_ids.iter().position(|id| id == expected_account_id) {
                let next = (index + 1) % account_ids.len();
                account_ids.rotate_left(next);
            }
            Ok(account_ids.into_iter().find(is_candidate).map(|next| {
                let switched = document.activate(&next);
                (next, switched)
            }))
        })?;
        let Some((account_id, switched)) = selected else {
            return Ok(None);
        };
        if switched {
            self.reload().await;
            self.active_account_change_tx
                .send_modify(|revision| *revision += 1);
        }
        Ok(Some(self.binding_for_account_id(account_id)))
    }

    pub(super) fn binding_for_account_id(&self, account_id: String) -> ChatgptAccountBinding {
        let manual_switch_revision = self
            .manual_account_selection
            .read()
            .map(|selection| selection.revision)
            .unwrap_or_default();
        ChatgptAccountBinding {
            account_id,
            manual_switch_revision,
        }
    }

    pub(super) fn record_manual_account_switch(&self, account_id: &str) {
        if let Ok(mut selection) = self.manual_account_selection.write() {
            selection.revision = selection.revision.wrapping_add(1);
            selection.account_id = Some(account_id.to_string());
        }
    }
}
