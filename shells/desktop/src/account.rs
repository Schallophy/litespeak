//! The myTeamSpeak account side: signing in, and what it unlocks.
//!
//! The account is not the connection. It can sign in before any server is
//! chosen, it survives a disconnect, and its real purpose here is the member
//! avatars only a signed-in session can resolve: the server relays a bare file
//! name, and turning that name into a URL needs an account session.
//!
//! The engine and its runtime live in the client library. This module owns the
//! shell's copy of the report, the form's error, and the credential file the
//! login is remembered in.

use std::path::{Path, PathBuf};

use litespeak_client::account::{AccountConfig, AccountReport};
use litespeak_client::{AvatarSource, Session};

use crate::avatars::Avatars;
use crate::i18n::{self, Language};

pub(crate) struct Account {
    session: Session,
    report: AccountReport,
    revision: u64,
    avatars: Avatars,
    /// Set when a login could not even be sent — a form the shell itself
    /// refused. What the service answered lands in the report instead.
    local_error: String,
}

impl Account {
    /// Starts the account side and restores a remembered login.
    ///
    /// Restoring is local: the file a previous login wrote already carries the
    /// session, so this neither asks for a password nor touches the network.
    /// With no remembered login there is nothing to restore, and asking would
    /// only put "nothing is remembered" in front of a first-time user.
    pub(crate) fn start(credential_file: Option<PathBuf>) -> Option<Self> {
        let remembered = credential_file.as_ref().is_some_and(|path| path.exists());
        let config = AccountConfig {
            credential_file,
            ..AccountConfig::default()
        };
        let session = Session::account_only(config).ok()?;
        if remembered {
            session.exec("account_resume", "{}");
        }
        let mut account = Self {
            session,
            report: AccountReport::default(),
            revision: 0,
            avatars: Avatars::new(None),
            local_error: String::new(),
        };
        account.poll();
        Some(account)
    }

    /// Takes what the account side has said since the last poll.
    pub(crate) fn poll(&mut self) -> bool {
        let _ = self.session.drain_events();
        let revision = self.session.revision();
        if revision == self.revision {
            return false;
        }
        self.revision = revision;
        let report = self.session.snapshot().account;
        if self.report.logged_in && (!report.logged_in || self.report.uuid != report.uuid) {
            self.avatars = Avatars::new(None);
        }
        self.report = report;
        if self.report.logged_in && !self.report.busy && self.report.command == "account_resume" {
            // Resume restores only credentials. Read the current bookmarks
            // immediately, as a fresh login already does in the engine.
            self.session.exec("sync_list", "{}");
        }
        true
    }

    pub(crate) fn report(&self) -> &AccountReport {
        &self.report
    }

    pub(crate) fn local_error(&self) -> &str {
        &self.local_error
    }

    pub(crate) fn logged_in(&self) -> bool {
        self.report.logged_in
    }

    pub(crate) fn poll_avatar(&mut self, cx: &mut gpui::App) -> bool {
        let source = self.logged_in().then(|| self.avatar_source()).flatten();
        let changed = self.avatars.poll_own(source.as_ref());
        self.avatars.invalidate_refreshed_pictures(cx);
        changed
    }

    pub(crate) fn avatar_picture(&self) -> Option<&Path> {
        self.avatars.own_picture()
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// Signs in. The answer arrives with the report; a refused form is caught
    /// here so an empty one never reaches the service.
    pub(crate) fn login(
        &mut self,
        email: &str,
        password: &str,
        otp: &str,
        recovery_key: &str,
        language: Language,
    ) {
        let email = email.trim();
        if email.is_empty() || password.is_empty() {
            self.local_error = i18n::account_needs_credentials(language).to_string();
            return;
        }
        self.local_error.clear();
        let mut args = serde_json::json!({ "email": email, "password": password });
        if !otp.trim().is_empty() {
            args["otp"] = serde_json::Value::String(otp.trim().to_string());
        }
        if !recovery_key.trim().is_empty() {
            args["recoveryKey"] = serde_json::Value::String(recovery_key.trim().to_string());
        }
        let error = self.session.exec("account_login", &args.to_string());
        self.local_error = error;
        self.poll();
    }

    pub(crate) fn logout(&mut self) {
        self.local_error = self.session.exec("account_logout", "{}");
        self.poll();
    }

    /// A handle the avatar fetcher can take to a worker thread.
    pub(crate) fn avatar_source(&self) -> Option<AvatarSource> {
        self.session.avatar_source()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    fn temp_credentials(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("litespeak-account-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("account.json")
    }

    #[test]
    fn a_first_run_starts_signed_out_without_an_error() {
        let account = Account::start(Some(temp_credentials("first"))).expect("an account side");
        assert!(!account.logged_in());
        assert!(
            account.report().last_error.is_empty(),
            "a fresh start reported an error: {}",
            account.report().last_error
        );
    }

    #[test]
    fn an_empty_form_never_reaches_the_service() {
        let mut account = Account::start(Some(temp_credentials("empty"))).expect("an account side");
        account.login("  ", "  ", "", "", Language::ZhHans);
        assert_eq!(account.local_error(), "请输入邮箱和密码");
        assert!(!account.logged_in());
    }
}
