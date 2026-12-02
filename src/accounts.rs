//! Accounts: signing in and out, connecting each one to its mail (Gmail with Google's
//! sign-in, or IMAP and SMTP with a password or Microsoft's sign-in: the keychain, its
//! store, its connection), switching between them, and their profile photos.

use super::*;
use crate::imap_mail::Credential;

// How an account with its own servers signs in, from the keychain: the engine's.
use nimbra_core::accounts::stored_credential;

fn choices_path() -> anyhow::Result<std::path::PathBuf> {
    crate::system::data_file("broker-mailbox-choices")
        .ok_or_else(|| anyhow::anyhow!("The device mailbox preferences folder is unavailable."))
}

pub(super) async fn sync_broker(
    owner: &Entity<Nimbra>,
    cx: &mut gpui::AsyncApp,
    user: Option<String>,
    bearer: Option<String>,
) -> Result<usize, String> {
    let closed = |_| "The mail window is closed.".to_owned();
    if std::env::var_os("NIMBRA_DEMO").is_some() || std::env::var_os("NIMBRA_SCREEN").is_some() {
        return Ok(0);
    }
    let (session, epoch) = owner
        .update(cx, |n, cx| {
            n.broker_epoch = n.broker_epoch.wrapping_add(1);
            if user.as_deref() != n.broker_user.as_deref() || bearer.is_none() {
                if n.broker_user.is_some() {
                    n.reconnect_direct = None;
                }
                n.apply_broker_mailboxes(None, None, Vec::new(), cx)?;
            }
            anyhow::Ok((n.broker_session.clone(), n.broker_epoch))
        })
        .map_err(closed)?
        .map_err(|error| error.to_string())?;
    let (Some(user), Some(bearer)) = (user, bearer) else {
        return Ok(0);
    };
    let session = match session {
        Some(session) => session,
        None => mail_oauth::BrokerSession::new(
            option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default(),
            option_env!("NIMBRA_SUPABASE_PUBLISHABLE_KEY").unwrap_or_default(),
        )
        .map_err(|error| error.to_string())?,
    };
    session
        .set_session(Some(bearer))
        .map_err(|error| error.to_string())?;
    let request = session.clone();
    let expected = user.clone();
    let mailboxes = cx
        .background_executor()
        .spawn(async move { request.read_for_user(&expected) })
        .await
        .map_err(|error| error.to_string())?;
    owner
        .update(cx, |n, cx| {
            anyhow::ensure!(n.broker_epoch == epoch, "The Nimbra session changed.");
            n.apply_broker_mailboxes(Some(&user), Some(session), mailboxes.activate()?, cx)?;
            anyhow::Ok(n.broker_accounts.len())
        })
        .map_err(closed)?
        .map_err(|error| error.to_string())
}

impl Nimbra {
    /// Reconcile the current Nimbra profile's OAuth mailboxes. The caller lists them with
    /// this session off the GUI thread. Pass no session and an empty list on logout.
    pub(super) fn apply_broker_mailboxes(
        &mut self,
        user: Option<&str>,
        session: Option<mail_oauth::BrokerSession>,
        mailboxes: Vec<mail_oauth::Mailbox>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        use nimbra_core::broker;

        let same_session = self
            .broker_session
            .as_ref()
            .zip(session.as_ref())
            .is_some_and(|(old, new)| old.same_session(new));
        let same_scope = same_session && self.broker_user.as_deref() == user;
        let prior = same_scope.then_some(&self.broker_grants);
        // A per-device reconnect request names a native row. Resolve ambiguous
        // provider lists before writing any grant-specific opt-in markers.
        let mut addresses = HashSet::new();
        for mailbox in &mailboxes {
            if !addresses.insert((&mailbox.provider, mailbox.email.to_ascii_lowercase()))
                && self
                    .settings
                    .accounts
                    .iter()
                    .any(|row| broker_local::matches_direct(row, mailbox))
            {
                anyhow::bail!("Multiple workspace grants match the same local mailbox.");
            }
        }
        let mut next = HashMap::new();
        let mut restored = Vec::new();
        let mut grants = HashMap::new();
        let mut reconnected = false;
        for mailbox in &mailboxes {
            let (Some(user), Some(session)) = (user, session.as_ref()) else {
                anyhow::bail!("A signed-in Nimbra session is required.");
            };
            let root = choices_path()?;
            let link = broker_local::Link::new(
                &root,
                option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default(),
                user,
                &mailbox.id,
            );
            let Some((account, kind)) = link.attachment(
                mailbox,
                &self.settings.accounts,
                match mailbox.provider.as_str() {
                    "google" => self.config.is_some(),
                    "microsoft" => self.microsoft.is_some(),
                    _ => false,
                },
                self.reconnect_direct.as_deref(),
                prior,
            )?
            else {
                continue;
            };
            anyhow::ensure!(
                grants
                    .insert(
                        account.id.clone(),
                        broker_local::Grant {
                            mailbox: mailbox.clone(),
                            kind
                        }
                    )
                    .is_none(),
                "Duplicate linked mailbox id."
            );
            if kind == broker_local::Connection::Direct {
                continue;
            }
            reconnected |= self.reconnect_direct.as_ref() == Some(&account.id);
            let existing = prior
                .and_then(|p| p.get(&account.id))
                .zip(self.broker_accounts.get(&account.id));
            let client = broker_client(session, mailbox, &account.id, existing)?;
            next.insert(account.id.clone(), client);
            if kind == broker_local::Connection::Restored {
                restored.push(account);
            }
        }

        if !same_session && let Some(old) = &self.broker_session {
            old.set_session(None)?;
        }
        let removed: Vec<_> = self
            .broker_accounts
            .keys()
            .filter(|id| !next.contains_key(*id))
            .cloned()
            .collect();
        if let Some(prior) = prior {
            broker_local::retain_reconnected(prior, &mut grants, &self.settings.accounts);
        }
        let direct_survives = |id: &str| {
            same_scope
                && self
                    .settings
                    .accounts
                    .iter()
                    .any(|row| row.id == id && !broker::is_linked(row))
        };
        let detached: HashSet<_> = removed
            .iter()
            .filter(|id| direct_survives(id))
            .cloned()
            .collect();
        let other_replaced = next.iter().any(|(id, new)| {
            *id != self.account_id
                && self
                    .others
                    .get(id)
                    .is_some_and(|old| !Arc::ptr_eq(old, new))
        });
        let was_linked = self.broker_accounts.contains_key(&self.account_id);
        let first = next
            .get_key_value(&self.account_id)
            .map(|(id, _)| id.clone())
            .or_else(|| restored.first().map(|account| account.id.clone()));
        if reconnected {
            self.reconnect_direct = None;
        }
        reconcile_delivery_clients(
            &mut self.delivery_clients,
            same_scope,
            user,
            &self.broker_grants,
            &grants,
            &next,
        );
        let same_route =
            |account: &str| match (self.broker_accounts.get(account), next.get(account)) {
                (Some(old), Some(new)) => same_scope && Arc::ptr_eq(old, new),
                (None, None) => true,
                _ => false,
            };
        let schedules_changed = self.broker_accounts.len() != next.len()
            || next.keys().any(|account| !same_route(account));
        if schedules_changed {
            // A reconnected mailbox can reuse provider draft IDs. Drop its old
            // previews and pending reads before exposing the new route.
            self.scheduled_drafts.retain_accounts(same_route);
        }
        self.broker_user = user.map(str::to_owned);
        self.broker_grants = grants;
        self.broker_accounts = next;
        self.broker_session = session;
        let rows_changed = self
            .settings
            .accounts
            .iter()
            .filter(|row| broker::is_linked(row))
            .ne(&restored);
        if rows_changed {
            self.settings
                .accounts
                .retain(|account| !broker::is_linked(account));
            self.settings.accounts.extend(restored);
            self.save_settings(cx);
        }

        let active = self.broker_accounts.get(&self.account_id).cloned();
        let was_demo = self.is_demo();
        let remount = mount_shown_broker(&mut self.connection, active.as_ref());
        let detach = detached.contains(&self.account_id);
        let background = if remount || (was_linked && active.is_none()) {
            BackgroundBrokerAction::KeepShown
        } else {
            background_broker_action(
                self.connection.is_some(),
                &self.status,
                other_replaced || !detached.is_empty(),
            )
        };
        for id in &removed {
            self.others.remove(id);
            if let Some(fill) = self.fills.remove(id) {
                fill.stop();
            }
        }
        if remount || detach || background == BackgroundBrokerAction::RefreshShown {
            self.retire_broker_requests(cx);
        }
        if detach {
            self.connection = None;
            let registered = if self.is_microsoft(&self.account_id) {
                self.microsoft.is_some()
            } else {
                self.config.is_some()
            };
            if registered {
                self.connect(false, cx);
            } else if self.store.is_none() {
                self.status = Status::SignedOut;
            }
        } else if was_linked && active.is_none() {
            let next = self
                .settings
                .accounts
                .first()
                .map(|a| a.id.clone())
                .unwrap_or_default();
            self.reset_account(next, cx);
            if !self.settings.accounts.is_empty() {
                self.connect(false, cx);
            } else {
                self.status = Status::SignedOut;
            }
        } else if remount {
            if was_demo {
                self.pictures.use_kept_lookup(&self.settings.avatar_order());
            }
            if let Some(fill) = self.fills.remove(&self.account_id) {
                fill.stop();
            }
            if let (Some(client), Some(store)) = (&active, self.store.clone()) {
                client.keep_rows_in(&store);
                self.recover_broker_drafts(self.account_id.clone(), store, cx);
            }
            self.open_store(cx);
        } else if background == BackgroundBrokerAction::SelectFirst
            && !self
                .broker_grants
                .get(&self.account_id)
                .is_some_and(|g| g.kind == broker_local::Connection::Reconnected)
            && let Some(first) = first
        {
            if self.is_demo() {
                self.pictures.use_kept_lookup(&self.settings.avatar_order());
            }
            if self.account_id == first {
                self.connect(false, cx);
            } else {
                self.switch_account(first, cx);
            }
        }
        let removed: Vec<_> = removed
            .into_iter()
            .filter(|id| !detached.contains(id))
            .collect();
        for id in &removed {
            self.forget_db(id);
            self.other_stores.remove(id);
            self.snoozed_away.remove(id);
            self.away_waiting.remove(id);
            self.account_unread.remove(id);
            self.account_labels.remove(id);
            self.account_counts.remove(id);
            self.inboxes_saved_empty.remove(id);
            self.tally.forget(id);
            self.snoozed_elsewhere
                .retain(|entry| entry.mail.account.as_deref() != Some(id));
        }
        if !removed.is_empty() {
            self.cache.retain(|view, _| !view.is_every());
            if self.mailbox.is_every() {
                self.mails.clear();
                self.select_mailbox(View::Inbox, cx);
            }
        }
        for window in &self.message_windows {
            if window
                .read(cx)
                .is_ok_and(|view| removed.iter().any(|id| id == view.account()))
            {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        }
        self.connect_others(cx);
        if background == BackgroundBrokerAction::RefreshShown {
            self.open_store(cx);
        }
        if (self.offline || self.waiting_mail().next().is_some()) && !self.retrying {
            self.went_offline(cx);
        }
        if remount || other_replaced {
            self.tend_fills(cx);
        }
        if schedules_changed {
            self.scheduled_changed(cx);
        }
        cx.notify();
        Ok(())
    }

    /// The mailbox is still the same. Invalidate work carrying old client
    /// credentials without switching views, closing drafts or moving the store.
    fn retire_broker_requests(&mut self, cx: &mut Context<Self>) {
        self.account_gen = self.account_gen.wrapping_add(1);
        self.checks.forget();
        self.opening = None;
        self.prefetching = false;
        self.loading_more = false;
        self.stop_retrying();
        // The outstanding local outbox read also used account_gen. Resume it
        // from the same store and keep the count of catch-ups made meanwhile.
        if self.outbox_pending.is_some()
            && let Some(store) = &self.store
        {
            let generation = self.account_gen;
            let reading = store.read_soon::<Outbox>("outbox");
            cx.spawn(async move |this, cx| {
                let read = reading.await.ok().flatten();
                this.update(cx, |this, cx| this.outbox_read(generation, read, cx))
                    .ok();
            })
            .detach();
        }
    }

    /// Opens Google's consent page in the browser and waits for it in the background. For
    /// an account with its own servers, asks for its password again instead.
    pub(super) fn sign_in(&mut self, cx: &mut Context<Self>) {
        if self.broker_accounts.contains_key(&self.account_id) {
            self.notice = Some("Reconnect this mailbox from Account and calendars.".into());
            cx.notify();
            return;
        }
        let microsoft = self.is_microsoft(&self.account_id);
        if (microsoft && self.microsoft.is_none()) || (!self.own_servers() && self.config.is_none())
        {
            #[cfg(any(target_os = "macos", windows))]
            if add_account::workspace_providers() && self.email_of(&self.account_id).is_some() {
                self.reconnect_direct = Some(self.account_id.clone());
                let provider = if microsoft {
                    super::device_window::Provider::Microsoft
                } else {
                    super::device_window::Provider::Google
                };
                let owner = cx.entity();
                cx.defer(move |cx| super::device_window::open_provider(owner, provider, cx));
            }
            self.status = Status::SignedOut;
            cx.notify();
            return;
        }
        if self.is_microsoft(&self.account_id) {
            self.sign_in_to_microsoft_again(cx);
            return;
        }
        if self.servers_of(&self.account_id).is_some() {
            let account = self.account_id.clone();
            self.open_account_sheet(Some(account), cx);
            return;
        }
        let Some(config) = self.config.clone() else {
            return;
        };
        let account = self.account_id.clone();
        let generation = self.account_gen;
        let expected = self.email_of(&account);
        match gmail::SignIn::start(&config, false, expected.as_deref()) {
            Ok((pending, url)) => {
                cx.open_url(&url);
                self.status = Status::SigningIn;
                self.notice = None;
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { pending.finish(&config, &account) })
                        .await;
                    this.update(cx, |this, cx| match result {
                        // Saved for its account, which is not the one shown any more.
                        _ if this.account_gen != generation => {}
                        Ok(client) => {
                            this.connection = Some(this.signed_in_again(client));
                            this.open_store(cx);
                        }
                        Err(error) => {
                            this.status = Status::Failed(error.to_string().into());
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Err(error) => self.status = Status::Failed(error.to_string().into()),
        }
        cx.notify();
    }

    /// Sign in again for a Microsoft account whose sign-in ended: Microsoft in the browser,
    /// pointed at its address, which is the only one accepted. Nothing is saved until it
    /// comes back.
    fn sign_in_to_microsoft_again(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.microsoft.clone() else {
            self.status = Status::SignedOut;
            cx.notify();
            return;
        };
        let account = self.account_id.clone();
        let generation = self.account_gen;
        let expected = self.email_of(&account);
        match crate::microsoft::SignIn::start(&config, expected.as_deref()) {
            Ok((pending, url)) => {
                cx.open_url(&url);
                self.status = Status::SigningIn;
                self.notice = None;
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let (email, tokens) = pending.finish(&config)?;
                            if let Some(expected) = &expected {
                                crate::microsoft::check_same_account(expected, &email)?;
                            }
                            anyhow::Ok((email, tokens))
                        })
                        .await;
                    this.update(cx, |this, cx| {
                        // Another account was switched to meanwhile: nothing is kept.
                        if this.account_gen != generation {
                            return;
                        }
                        let kept = match result {
                            Ok((email, tokens)) => this.keep_imap_account(
                                Some(account),
                                email.clone(),
                                Credential::Microsoft(Arc::new(tokens)),
                                crate::microsoft::servers(&email),
                                false,
                                cx,
                            ),
                            Err(error) => Err(error.to_string().into()),
                        };
                        if let Err(error) = kept {
                            this.status = Status::SignedOut;
                            this.notice = Some(error);
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            Err(error) => self.status = Status::Failed(error.to_string().into()),
        }
        cx.notify();
    }

    /// The account shown has its own servers (IMAP and SMTP), not Gmail.
    pub(super) fn own_servers(&self) -> bool {
        self.servers_of(&self.account_id).is_some()
    }

    /// An account's servers, if it is not Gmail.
    pub(super) fn servers_of(&self, id: &str) -> Option<crate::servers::Servers> {
        self.settings
            .accounts
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.servers.clone())
    }

    /// The account signs in with Microsoft (its servers are Microsoft's).
    pub(super) fn is_microsoft(&self, id: &str) -> bool {
        self.settings
            .accounts
            .iter()
            .any(|a| a.id == id && nimbra_core::accounts::is_microsoft(a))
    }

    /// What reading an account's credential needs (see `stored_credential`): Microsoft's
    /// setup for a Microsoft account. `Err` when it is one and that is not set up here.
    fn credential_setup(&self, id: &str) -> Result<Option<crate::microsoft::Config>, ()> {
        if !self.is_microsoft(id) {
            return Ok(None);
        }
        self.microsoft.clone().map(Some).ok_or(())
    }

    /// The connection to an account with its own servers, from its saved password or
    /// sign-in: `None` when there is none (yet, or any more).
    fn imap_connection(
        &self,
        id: &str,
        credential: Option<Credential>,
    ) -> Option<Arc<mail::Client>> {
        let account = self.settings.accounts.iter().find(|a| a.id == id)?;
        nimbra_core::accounts::imap_connection(account, credential)
    }

    /// Signs in to another Gmail account in the browser, then switches to it. The account
    /// shown stays as it is until that sign-in finishes.
    pub(super) fn add_google_account(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.clone() else {
            self.notice =
                Some("Adding a Gmail account needs the Google sign-in set up first.".into());
            cx.notify();
            return;
        };
        let Ok(account) = mail::new_account_id() else {
            return;
        };
        match gmail::SignIn::start(&config, false, None) {
            Ok((pending, url)) => {
                cx.open_url(&url);
                self.notice = Some("Sign in to the other account in your browser.".into());
                cx.spawn(async move |this, cx| {
                    let id = account.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { pending.finish(&config, &id) })
                        .await;
                    this.update(cx, |this, cx| match result {
                        Ok(client) => {
                            this.reset_account(account, cx);
                            // A new account: its address is known once its profile is read.
                            this.connection = Some(crate::contacts::wrap(client, ""));
                            this.open_store(cx);
                        }
                        Err(error) => {
                            this.notice = Some(format!("No account was added: {error}").into());
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Err(error) => self.notice = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// Shows another of the accounts signed in on this Mac.
    pub(super) fn switch_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.leave_sidebar(cx);
        let reachable = self.config.is_some() || self.settings.accounts.iter().any(|a| a.id == id);
        if !reachable || id == self.account_id || !mail::is_account_id(&id) {
            return;
        }
        self.reset_account(id, cx);
        self.connect(false, cx);
    }

    /// Connects the account shown with its saved sign-in. `sign_in` is for when there is
    /// none: whether to go on to Google, as the button that asked for it says.
    pub(super) fn connect(&mut self, sign_in: bool, cx: &mut Context<Self>) {
        if let Some(client) = self.broker_accounts.get(&self.account_id) {
            self.connection = Some(client.clone());
            self.open_store(cx);
            return;
        }
        if self.servers_of(&self.account_id).is_some() {
            self.connect_imap(sign_in, cx);
            return;
        }
        let Some(config) = self.config.clone() else {
            self.status = Status::SignedOut;
            cx.notify();
            return;
        };
        let id = self.account_id.clone();
        let generation = self.account_gen;
        let reading = self.read_keychain(cx);
        cx.spawn(async move |this, cx| {
            let key = id.clone();
            let token = cx
                .background_executor()
                .spawn(async move {
                    let _reading = reading;
                    gmail::stored_refresh_token(&key)
                })
                .await;
            this.update(cx, |this, cx| {
                if !awaiting_direct_credential(
                    generation,
                    this.account_gen,
                    &id,
                    &this.account_id,
                    this.connection.is_some(),
                ) {
                    return;
                }
                match token {
                    Ok(Some(token)) => {
                        let email = this.email_of(&id).unwrap_or_default();
                        this.connection = Some(crate::contacts::wrap(
                            gmail::Client::new(config, token, id),
                            &email,
                        ));
                        this.open_store(cx);
                    }
                    Ok(None) if sign_in => this.sign_in(cx),
                    Ok(None) => this.status = Status::SignedOut,
                    // Not signed out: signing in over it could wipe this account, or send
                    // its mail from another.
                    Err(error) => {
                        eprintln!("nimbra: {error:#}");
                        this.status = Status::Failed(KEYCHAIN_REFUSED.into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `connect` for an account with its own servers: its password, or its Microsoft
    /// sign-in, from the keychain.
    fn connect_imap(&mut self, sign_in: bool, cx: &mut Context<Self>) {
        let id = self.account_id.clone();
        let generation = self.account_gen;
        let Ok(microsoft) = self.credential_setup(&id) else {
            self.status = Status::SignedOut;
            cx.notify();
            return;
        };
        let reading = self.read_keychain(cx);
        cx.spawn(async move |this, cx| {
            let key = id.clone();
            let credential = cx
                .background_executor()
                .spawn(async move {
                    let _reading = reading;
                    stored_credential(&key, microsoft.as_ref())
                })
                .await;
            this.update(cx, |this, cx| {
                if !awaiting_direct_credential(
                    generation,
                    this.account_gen,
                    &id,
                    &this.account_id,
                    this.connection.is_some(),
                ) {
                    return;
                }
                match credential {
                    Ok(credential) => match this.imap_connection(&id, credential) {
                        Some(connection) => {
                            this.connection = Some(connection);
                            this.open_store(cx);
                        }
                        None if sign_in => this.sign_in(cx),
                        None => this.status = Status::SignedOut,
                    },
                    Err(error) => {
                        eprintln!("nimbra: {error:#}");
                        this.status = Status::Failed(KEYCHAIN_REFUSED.into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Counts a read of the keychain. One with no answer is never given up on, as macOS
    /// can be asking for the password, but after a while the screen says what is waited for.
    pub(super) fn read_keychain(&mut self, cx: &mut Context<Self>) -> leaving::Working {
        self.keychain_slow = false;
        let generation = self.account_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEYCHAIN_WAIT).await;
            this.update(cx, |this, cx| {
                if this.account_gen == generation && this.keychain.any() {
                    this.keychain_slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        self.keychain.begin()
    }

    pub(super) fn waiting_for_keychain(&self) -> bool {
        self.status == Status::Loading
            && self.store.is_none()
            && self.keychain_slow
            && self.keychain.any()
    }

    /// The status screen's Try again.
    pub(super) fn try_again(&mut self, cx: &mut Context<Self>) {
        if self.connection.is_none() {
            self.status = Status::Loading;
            self.connect(true, cx);
        } else if self.store.is_none() {
            // Asks the keychain again.
            self.open_store(cx);
        } else {
            self.fetch_inbox(cx);
        }
        cx.notify();
    }

    /// Opens a connection to every signed-in account that is not shown (their sign-ins are
    /// in the keychain). Accounts already connected are left as they are.
    pub(super) fn connect_others(&mut self, cx: &mut Context<Self>) {
        let linked = mount_other_brokers(&self.account_id, &self.broker_accounts, &mut self.others);
        for id in linked {
            if let Some(fill) = self.fills.remove(&id) {
                fill.stop();
            }
            if let Some(store) = self.other_stores.get(&id).cloned() {
                self.others[&id].keep_rows_in(&store);
                self.recover_broker_drafts(id, store, cx);
            } else {
                self.open_other_store(id, cx);
            }
        }
        let config = self.config.clone();
        let missing: Vec<String> = self
            .settings
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .filter(|id| *id != self.account_id && !self.others.contains_key(id))
            .filter(|id| mail::is_account_id(id))
            .collect();
        if missing.is_empty() {
            return;
        }
        // Accounts with their own servers sign in with a password or Microsoft; Gmail ones
        // with Google.
        let (imap, missing): (Vec<String>, Vec<String>) = missing
            .into_iter()
            .partition(|id| self.servers_of(id).is_some());
        // A Microsoft account without Microsoft's setup here waits until it is shown.
        let imap: Vec<(String, Option<crate::microsoft::Config>)> = imap
            .into_iter()
            .filter_map(|id| Some((id.clone(), self.credential_setup(&id).ok()?)))
            .collect();
        if !imap.is_empty() {
            cx.spawn(async move |this, cx| {
                let found = cx
                    .background_executor()
                    .spawn(async move {
                        imap.into_iter()
                            .filter_map(|(id, microsoft)| {
                                Some((stored_credential(&id, microsoft.as_ref()).ok()??, id))
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                this.update(cx, |this, cx| {
                    for (credential, id) in found {
                        if awaiting_other_credential(
                            &id,
                            &this.account_id,
                            &this.settings.accounts,
                            &this.others,
                        ) && let Some(connection) = this.imap_connection(&id, Some(credential))
                        {
                            this.others.insert(id.clone(), connection);
                            this.open_other_store(id, cx);
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let Some(config) = config else {
            return;
        };
        if missing.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    missing
                        .into_iter()
                        .filter_map(|id| Some((gmail::stored_refresh_token(&id).ok()??, id)))
                        .map(|(token, id)| (id, token))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                for (id, token) in found {
                    if awaiting_other_credential(
                        &id,
                        &this.account_id,
                        &this.settings.accounts,
                        &this.others,
                    ) {
                        let client = gmail::Client::new(config.clone(), token, id.clone());
                        let email = this.email_of(&id).unwrap_or_default();
                        this.others
                            .insert(id.clone(), crate::contacts::wrap(client, &email));
                        this.open_other_store(id, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the store of a connected account that is not shown.
    pub(super) fn open_other_store(&self, account: String, cx: &mut Context<Self>) {
        let Some(client) = self.others.get(&account).cloned() else {
            return;
        };
        let window = super::kept::window_of(&self.settings);
        cx.spawn(async move |this, cx| {
            let key = account.clone();
            let opening_client = client.clone();
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let store = Arc::new(crate::store::Store::open_quietly(&key)?);
                    opening_client.keep_rows_in(&store);
                    let waiting = store
                        .load::<Outbox>("outbox")
                        .is_some_and(|outbox| !outbox.changes.is_empty());
                    let snoozed: Vec<Snooze> =
                        store.load(nimbra_core::snooze::LIST).unwrap_or_default();
                    let inbox_empty = crate::store::Store::saved_empty(&key, &record(View::Inbox));
                    let db = Self::open_db(&store, window);
                    anyhow::Ok((store, waiting, snoozed, inbox_empty, db))
                })
                .await;
            let Ok((store, waiting, snoozed, inbox_empty, db)) = opened else {
                return;
            };
            this.update(cx, |this, cx| {
                if account != this.account_id
                    && this
                        .others
                        .get(&account)
                        .is_some_and(|active| Arc::ptr_eq(active, &client))
                {
                    if waiting {
                        this.away_waiting.insert(account.clone());
                    }
                    this.recover_broker_drafts(account.clone(), store.clone(), cx);
                    this.other_stores.insert(account.clone(), store);
                    if let Some(db) = db {
                        this.db_opened(account.clone(), db, cx);
                    }
                    // What this app saved since, if anything, knows better.
                    this.inboxes_saved_empty
                        .entry(account.clone())
                        .or_insert(inbox_empty);
                    this.snoozed_away.insert(account.clone(), (0, snoozed));
                    this.read_snoozed_elsewhere();
                    // Snoozes kept elsewhere for this account move to its own list.
                    this.refile_snoozes();
                    this.scan_contacts(account.clone(), cx);
                    this.load_photo(account, cx);
                    // Every account's mailbox to open again may have waited for this one.
                    this.go_back_to_place(false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The connection for an account: the shown one, or another signed-in one.
    /// Reads the people of the account's newest sent and received mail for address
    /// suggestions, once per account and session, a page every `SCAN_PAUSE` (Gmail's
    /// quota is the user's). It carries on from where it got to before, and stops for the
    /// session at the first failure (offline: the next launch tries again), or once the
    /// account's connection is not this one any more (signed out, removed).
    pub(super) fn scan_contacts(&mut self, account: String, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(Some(&account)) else {
            return;
        };
        if client.contacts().is_none() || !self.contacts_scans.insert(account.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                // Also before the first page: the mailbox loading at launch goes first.
                cx.background_executor()
                    .timer(crate::contacts::SCAN_PAUSE)
                    .await;
                let same = this
                    .update(cx, |this, _| {
                        this.client_for(Some(&account)).is_some_and(|now| {
                            std::ptr::addr_eq(Arc::as_ptr(&now), Arc::as_ptr(&client))
                        })
                    })
                    .unwrap_or(false);
                if !same {
                    break;
                }
                let step = {
                    let client = client.clone();
                    cx.background_executor()
                        .spawn(async move {
                            match client.contacts() {
                                Some(contacts) => contacts.scan_step(&*client),
                                None => Ok(false),
                            }
                        })
                        .await
                };
                match step {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(error) => {
                        eprintln!("nimbra: could not read the people of past mail: {error:#}");
                        break;
                    }
                }
            }
            this.update(cx, |this, _| this.contacts_scans.remove(&account))
                .ok();
        })
        .detach();
    }

    /// A new Gmail sign-in to the account shown, as the connection to keep: it carries on
    /// with the people the one it replaces learnt (`contacts.rs`).
    fn signed_in_again(&self, client: gmail::Client) -> Arc<mail::Client> {
        match self.connection.as_ref().and_then(|c| c.contacts()) {
            Some(contacts) => crate::contacts::wrap_sharing(client, contacts.clone()),
            None => {
                crate::contacts::wrap(client, &self.email_of(&self.account_id).unwrap_or_default())
            }
        }
    }

    pub(super) fn client_for(&self, account: Option<&str>) -> Option<Arc<mail::Client>> {
        match account {
            Some(id) if id != self.account_id => self.others.get(id).cloned(),
            _ => self.connection.clone(),
        }
    }

    /// The connection for the thread in row `index` (its own account in All inboxes).
    pub(super) fn client_at(&self, index: usize) -> Option<Arc<mail::Client>> {
        let mail = self.mails.get(index)?;
        // A row made up for a new draft is not in the provider: nothing to ask it.
        // Nor is a scheduled message's row (`scheduled_view`).
        if mail
            .id
            .as_deref()
            .is_some_and(|id| super::composer::made_up(id) || super::scheduled_row(id))
        {
            return None;
        }
        self.client_for(mail.account.as_deref())
    }

    /// Clears everything that belongs to the account shown, and makes `id` the account shown.
    pub(super) fn reset_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.close_menu_window(cx);
        self.close_undo(cx);
        // What is being written is saved to its account's Drafts.
        self.close_compose(cx);
        // What is still finishing in the background stays with the account it is from.
        for (_, composer) in &mut self.parked {
            let from = composer
                .account
                .take()
                .unwrap_or_else(|| self.account_id.clone());
            composer.account = (from != id).then_some(from);
        }
        // Every account's mailboxes (All inboxes, and every account's Sent, Trash…) are the
        // same whichever account is shown: they outlive a switch, so that they do not load
        // again each time. Not for an account being added (its mail is not in them), and
        // without the mail of one signed out.
        self.remember_mailbox();
        let listed = |account: &str| self.settings.accounts.iter().any(|a| a.id == account);
        let every: Vec<(View, Vec<Mail>)> = if listed(&id) {
            self.cache
                .iter()
                .filter(|(view, _)| view.is_every())
                .map(|(view, mails)| {
                    let kept = mails
                        .iter()
                        .filter(|mail| mail.account.as_deref().is_some_and(listed))
                        .cloned()
                        .collect();
                    (*view, kept)
                })
                .collect()
        } else {
            Vec::new()
        };
        let all_inboxes_whole = self.all_inboxes_whole;
        // While it was shown its count was kept in `counts`: hand that on, or the sidebar
        // and the Dock go back to the number from before it was shown.
        if listed(&self.account_id) && self.counts.contains_key("INBOX") {
            let unread = self.inbox_unread();
            self.account_unread.insert(self.account_id.clone(), unread);
        }
        // Its other counts too, for the sidebar's counts of every account's mailboxes.
        if listed(&self.account_id) && !self.counts.is_empty() {
            self.account_counts
                .insert(self.account_id.clone(), self.counts.clone());
        }
        self.account_gen += 1;
        // The account shown so far stays connected (All inboxes, new-mail checks).
        // The first account's id is "": it is an account like the others.
        if let Some(client) = self.connection.take()
            && self
                .settings
                .accounts
                .iter()
                .any(|a| a.id == self.account_id)
        {
            self.others.insert(self.account_id.clone(), client);
            if let Some(store) = self.store.take() {
                if !self.outbox.changes.is_empty() {
                    self.away_waiting.insert(self.account_id.clone());
                }
                self.other_stores.insert(self.account_id.clone(), store);
                // Its list as kept here, which is its store's (changes are handed over).
                let snoozed = std::mem::take(&mut self.snoozed);
                self.snoozed_away
                    .insert(self.account_id.clone(), (0, snoozed));
            }
        }
        self.others.remove(&id);
        self.other_stores.remove(&id);
        self.snoozed_away.remove(&id);
        self.away_waiting.remove(&id);
        let reading_queue = self.outbox_pending.take().is_some();
        self.opening = None;
        // Another account opens on its Inbox: not on where the window was at launch, which
        // would take it back to that mailbox (its Drafts, say) once its store opens.
        self.restore_place = None;
        let left = self.account_id.clone();
        self.inbox_saved_empty = crate::store::Store::saved_empty(&id, &record(View::Inbox));
        self.account_id = id.clone();
        self.settings.active = id;
        self.save_settings(cx);
        self.connection = None;
        self.store = None;
        self.status = Status::Loading;
        self.checks.forget();
        // A question that is still up for the account left is not this one's.
        self.keychain = Underway::default();
        self.keychain_slow = false;
        // What was on its way is for the other account, and its answer is dropped.
        self.prefetching = false;
        self.loading_more = false;
        self.body_failed.clear();
        self.mailbox = View::Inbox;
        self.mails.clear();
        self.done.clear();
        self.history.clear();
        self.history_groups.clear();
        self.cache.clear();
        self.counts.clear();
        self.labels.clear();
        self.synced_to.clear();
        self.scheduled.clear();
        self.sending_scheduled.clear();
        self.snoozed.clear();
        self.waking.clear();
        let unkept = std::mem::take(&mut self.outbox.changes);
        if !self.other_stores.contains_key(&left) && !unkept.is_empty() {
            self.homeless.insert(left.clone(), unkept);
        } else if reading_queue && !unkept.is_empty() {
            // Queued while its store's queue was read, so in no store yet: after that one.
            self.queue_away(&left, unkept);
        }
        self.outbox = Outbox {
            changes: self.homeless.remove(&self.account_id).unwrap_or_default(),
            ..Outbox::default()
        };
        self.offline = false;
        self.stop_retrying();
        self.picked.clear();
        // Asked about the other account's threads and labels, whose ids mean others here.
        self.confirm = None;
        self.new_label = None;
        self.next_pages.clear();
        self.forget_checked();
        self.more_failed.clear();
        self.back.clear();
        self.forward.clear();
        self.selected = 0;
        self.palette = false;
        self.removed_by.clear();
        self.moved.clear();
        self.notify_from = None;
        self.details = None;
        self.open_when_listed = None;
        self.undo_in_place = None;
        self.wake_failures.clear();
        self.search_opened = None;
        self.html_shown = None;
        self.mail_views.clear();
        // Other accounts' changes stay (every account's mailboxes still list them); label
        // mailboxes go by position, which is another account's now.
        self.pending.forget_labels();
        self.print_view = None;
        self.print_pending = None;
        self.print_waiting = None;
        self.account = "".into();
        self.me_initials = "".into();
        for (view, mails) in every {
            if view == View::ALL_INBOXES {
                self.all_inboxes_whole = all_inboxes_whole;
            }
            self.cache.insert(view, mails);
        }
        // Left before its store had opened.
        if !self.other_stores.contains_key(&left) {
            self.open_other_store(left, cx);
        }
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }

    /// Remembers the account shown in the account list (once its address is known). Signing
    /// in to an account that is already listed keeps the existing entry.
    pub(super) fn remember_account(&mut self, email: &str, cx: &mut Context<Self>) {
        let id = self.account_id.clone();
        if !self.settings.accounts.iter().any(|a| a.id == id)
            && let Some(other) = nimbra_core::accounts::duplicate_of(&self.settings, email, &id)
                .map(|a| a.id.clone())
        {
            // The same Google account twice: drop the new sign-in, show the existing one.
            let duplicate = id.clone();
            std::thread::spawn(move || nimbra_core::accounts::forget_secrets_and_mail(&duplicate));
            self.notice = Some("That account is already in Nimbra.".into());
            self.switch_account(other, cx);
            return;
        }
        match self.settings.accounts.iter_mut().find(|a| a.id == id) {
            Some(entry) if entry.email == email => return,
            Some(entry) => entry.email = email.to_string(),
            None => {
                self.settings.accounts.push(crate::settings::AccountRef {
                    id: id.clone(),
                    email: email.to_string(),
                    servers: None,
                    oauth: None,
                });
                self.start_first_sync(&id, cx);
            }
        }
        self.settings.active = id;
        self.save_settings(cx);
    }

    /// An account's picture: the one shown from what is kept on this Mac first (the one the
    /// user chose, else the provider's, else the photo on the user's own card in Apple
    /// Contacts while it is on and the card lists the address, else its Gravatar while that
    /// source is on), then the provider's current one, kept for next time
    /// (`accounts::refresh_photo`, which asks Gravatar for the account's own address only
    /// when neither the provider nor the card has one and the source is on). Once per
    /// account per session, shown or not.
    pub(super) fn load_photo(&mut self, account: String, cx: &mut Context<Self>) {
        let client = self.client_for(Some(&account));
        let store = self.store_of(&account);
        if (client.is_none() && store.is_none()) || !self.photos_asked.insert(account.clone()) {
            return;
        }
        let gravatar_on = self.own_gravatar_on();
        let email = self.email_of(&account).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            if let Some(store) = store.clone() {
                let email_kept = email.clone();
                let (shown, chosen) = cx
                    .background_executor()
                    .spawn(async move {
                        let card = crate::system_contacts::my_photo(&email_kept);
                        (
                            nimbra_core::accounts::shown_photo(&store, card, gravatar_on),
                            nimbra_core::accounts::chosen_photo(&store).is_some(),
                        )
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if !this.keeps(&account) {
                        return;
                    }
                    this.set_chosen(&account, chosen);
                    match shown.and_then(|(_, bytes)| photo_image(bytes)) {
                        Some(image) => this.photos.insert(account.clone(), image),
                        None => this.photos.remove(&account),
                    };
                    cx.notify();
                })
                .ok();
            }
            let Some(client) = client else {
                // Not connected yet: asked again once it is.
                this.update(cx, |this, _| this.photos_asked.remove(&account))
                    .ok();
                return;
            };
            let fetched = cx
                .background_executor()
                .spawn(async move {
                    // Read on this Mac, off the main thread.
                    let card = crate::system_contacts::my_photo(&email);
                    match &store {
                        Some(store) => nimbra_core::accounts::refresh_photo(
                            store,
                            &*client,
                            &email,
                            card,
                            gravatar_on,
                        ),
                        None => client.profile_photo(),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                // Signed out meanwhile: nothing of it stays.
                if !this.keeps(&account) {
                    return;
                }
                let photo = match fetched {
                    Ok(photo) => photo,
                    Err(error) => {
                        // Never the address or the photo's link.
                        eprintln!("nimbra: profile photo not loaded ({error})");
                        this.photos_asked.remove(&account); // asked again next time
                        return;
                    }
                };
                let (answer, bytes) = match photo {
                    mail::Photo::Image(bytes) => (PhotoAnswer::Theirs, Some(bytes)),
                    mail::Photo::Unchecked(bytes) => (PhotoAnswer::Unchecked, Some(bytes)),
                    mail::Photo::NoPhoto => (PhotoAnswer::None, None),
                    mail::Photo::NotAllowed => (PhotoAnswer::NotAllowed, None),
                };
                if let Some(image) = bytes.and_then(photo_image) {
                    this.photos.insert(account.clone(), image);
                } else if answer == PhotoAnswer::None {
                    this.photos.remove(&account);
                }
                // Whatever Settings said was coming has come.
                if this
                    .account_hint
                    .as_ref()
                    .is_some_and(|(id, _)| *id == account)
                {
                    this.account_hint = None;
                }
                this.photo_answers.insert(account, answer);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the Gravatar source is on (Settings › Appearance › Profile Pictures), which
    /// also asks Gravatar for the picture of the user's own addresses.
    pub(super) fn own_gravatar_on(&self) -> bool {
        nimbra_core::avatars::enabled(&self.settings.avatar_sources)
            .contains(&nimbra_core::avatars::Source::Gravatar)
    }

    /// Notes whether the account has a picture the user chose (Settings › Accounts: the ×
    /// on a chosen picture).
    fn set_chosen(&mut self, account: &str, chosen: bool) {
        if chosen {
            self.chosen_photos.insert(account.to_string());
        } else {
            self.chosen_photos.remove(account);
        }
    }

    /// Every account's picture asked for again: the Gravatar source was turned on or off.
    pub(super) fn reload_photos(&mut self, cx: &mut Context<Self>) {
        let accounts: Vec<String> = self
            .settings
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .collect();
        for account in accounts {
            self.photo_answers.remove(&account);
            self.photos_asked.remove(&account);
            // What is kept answers first (`shown_photo`), Gravatar's left out once it is off.
            self.load_photo(account, cx);
        }
        cx.notify();
    }

    /// Settings › Accounts, a click on an account's picture: the macOS open panel, for an
    /// image file.
    /// The file is read and checked off the main thread (`accounts::choose_photo`: a PNG,
    /// JPEG, GIF or WebP of at most 1 MB), kept in the account's encrypted store and never
    /// sent anywhere. What went wrong is said plainly.
    pub(super) fn choose_account_picture(&mut self, account: String, cx: &mut Context<Self>) {
        let Some(store) = self.store_of(&account) else {
            self.picture_error = Some((
                account,
                "Nimbra can’t keep a picture for this account yet. Try again in a moment.".into(),
            ));
            cx.notify();
            return;
        };
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let chosen =
                cx.background_executor()
                    .spawn(async move {
                        read_picture(&path).and_then(|bytes| keep_picture(&store, bytes))
                    })
                    .await;
            this.update(cx, |this, cx| {
                if !this.keeps(&account) {
                    return;
                }
                match chosen {
                    Ok(bytes) => {
                        this.set_chosen(&account, true);
                        if let Some(image) = photo_image(bytes) {
                            this.photos.insert(account.clone(), image);
                        }
                        // The chosen picture answers for the account now.
                        this.photo_answers.insert(account, PhotoAnswer::Theirs);
                        this.picture_error = None;
                    }
                    Err(error) => this.picture_error = Some((account, error.to_string().into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Settings › Accounts › Sign in again, on a Microsoft account that signed in before
    /// Nimbra asked for its profile: Microsoft's sign-in again (in the browser, from the main
    /// window, which comes forward), after which its photo is asked for anew.
    pub(super) fn sign_in_again_for_photo(&mut self, account: String, cx: &mut Context<Self>) {
        if !self.is_microsoft(&account) {
            return;
        }
        if account != self.account_id {
            self.switch_account(account.clone(), cx);
        }
        self.photo_answers.remove(&account);
        self.photos_asked.remove(&account);
        self.account_hint = Some((
            account,
            "Nimbra continues in its main window and your browser.".into(),
        ));
        crate::show_main_window(cx);
        self.sign_in_to_microsoft_again(cx);
    }

    /// Settings › Accounts, the × on a chosen picture: forgets the picture the user chose,
    /// and the provider's or Gravatar's shows again.
    pub(super) fn remove_account_picture(&mut self, account: String, cx: &mut Context<Self>) {
        let Some(store) = self.store_of(&account) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move { nimbra_core::accounts::clear_chosen_photo(&store) })
                .await;
            this.update(cx, |this, cx| {
                if !this.keeps(&account) {
                    return;
                }
                this.chosen_photos.remove(&account);
                this.picture_error = None;
                this.photo_answers.remove(&account);
                this.photos_asked.remove(&account);
                this.load_photo(account, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Settings › Accounts › Check again.
    pub(super) fn check_photo_again(&mut self, cx: &mut Context<Self>) {
        let account = self.account_id.clone();
        self.photo_answers.remove(&account);
        self.photos_asked.remove(&account);
        self.load_photo(account, cx);
        cx.notify();
    }

    /// Forgets an account's photo, as it is signed out.
    pub(super) fn forget_photo(&mut self, account: &str) {
        self.photos.remove(account);
        self.chosen_photos.remove(account);
        self.photo_answers.remove(account);
        self.photos_asked.remove(account);
    }

    /// The address an account has, to point signing in again at and to check it by.
    pub(super) fn email_of(&self, account: &str) -> Option<String> {
        self.settings
            .accounts
            .iter()
            .find(|a| a.id == account && a.email.contains('@'))
            .map(|a| a.email.clone())
    }

    /// Settings › Accounts: signs in again to add the profile (name and photo) to this
    /// account's sign-in, then shows the photo.
    pub(super) fn allow_profile_photo(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.clone() else {
            return;
        };
        let account = self.account_id.clone();
        let generation = self.account_gen;
        let expected = self.email_of(&account);
        match gmail::SignIn::start(&config, false, expected.as_deref()) {
            Ok((pending, url)) => {
                cx.open_url(&url);
                self.notice = Some("Allow your profile in your browser, then come back.".into());
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { pending.finish(&config, &account) })
                        .await;
                    this.update(cx, |this, cx| match result {
                        // Another account was switched to while the browser was open.
                        Ok(_) if this.account_gen != generation => {}
                        Ok(client) => {
                            this.connection = Some(this.signed_in_again(client));
                            this.notice = None;
                            this.check_photo_again(cx);
                        }
                        Err(error) => {
                            this.notice = Some(format!("The photo was not added: {error}").into());
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Err(error) => self.notice = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// Puts a new listing on screen, keeping downloaded thread contents, the open thread and
    /// threads cleared in the meantime, then saves it.
    pub(super) fn install(&mut self, fresh: Vec<Mail>, cx: &mut Context<Self>) {
        let mut fresh = fresh;
        // With what was changed here and is not listed yet (`pending`): what left this
        // mailbox elsewhere is left out, but the rows cleared here stay for Undo.
        let shown = self.account_id.clone();
        let cleared: HashSet<ThreadKey> = self
            .history
            .iter()
            .filter_map(|&i| self.mails.get(i))
            .filter_map(|m| Some((m.id.clone()?, self.account_of(m).to_string())))
            .collect();
        let key_of = |m: &Mail| -> Option<ThreadKey> {
            Some((
                m.id.clone()?,
                m.account.clone().unwrap_or_else(|| shown.clone()),
            ))
        };
        self.pending.apply(
            self.mailbox,
            &shown,
            &mut fresh,
            true,
            |m| key_of(m).is_some_and(|key| cleared.contains(&key)),
            |m| m.account.clone().unwrap_or_else(|| shown.clone()),
        );
        // Rows made up for new drafts give way to Gmail's own once it lists them.
        self.drop_made_up_listed(&mut fresh);
        // For the chips of other accounts' snoozed threads (All inboxes), and Snoozed.
        self.read_snoozed_elsewhere();
        // Snoozed lists Gmail's own snoozed threads and the ones snoozed here; Reminders,
        // only the ones here.
        if matches!(self.mailbox.base(), View::Snoozed | View::Reminders) {
            for mail in self.snoozed_rows(self.mailbox.base() == View::Reminders) {
                if !fresh.iter().any(|m| m.id.is_some() && m.id == mail.id) {
                    fresh.push(mail);
                }
            }
            fresh.sort_by_key(|m| std::cmp::Reverse(m.timestamp_ms));
        }
        if inbox_like(self.mailbox) {
            self.unsnooze_answered(&fresh);
        }
        // Everything kept by position follows its thread into the new list.
        let relisted = crate::listing::relist(
            &self.mails,
            fresh,
            &self.history,
            |m| self.thread_key(m),
            |m| m.timestamp_ms,
        );
        // Scheduled supplies the complete current preview or an empty placeholder.
        // Reusing a thread body here would also reuse its previous recipients.
        self.mails = if self.in_scheduled() {
            relisted.list
        } else {
            crate::data::merge(&self.mails, relisted.list)
        };
        let now = |row: usize| relisted.moved.get(row).copied().flatten();
        for &position in relisted.back.iter().rev() {
            self.forget_cleared(position, cx);
        }
        // All found: a cleared thread is never dropped from the list.
        self.history = self.history.iter().filter_map(|&row| now(row)).collect();
        self.done = vec![false; self.mails.len()];
        for i in &self.history {
            self.done[*i] = true;
        }
        // Discarded drafts stay hidden while their delete is on its way, and until the
        // listing no longer has them.
        if !self.hidden_drafts.is_empty() {
            let mut listed = std::collections::HashSet::new();
            for (i, mail) in self.mails.iter().enumerate() {
                let Some(id) = mail.id.clone() else {
                    continue;
                };
                let key = (id, self.account_of(mail).to_string());
                if self.hidden_drafts.contains_key(&key) {
                    self.done[i] = true;
                    listed.insert(key);
                }
            }
            self.hidden_drafts
                .retain(|key, deleted| !*deleted || listed.contains(key));
        }
        self.picked = self.picked.iter().filter_map(|&row| now(row)).collect();
        self.selected = now(self.selected).unwrap_or(0);
        // One picked row left is simply the open one (as when ⌘-click leaves one).
        if self.picked.len() < 2
            && let Some(only) = self.picked.pop_first()
        {
            self.selected = only;
        }
        if self.done.get(self.selected) == Some(&true) {
            self.selected = self.visible().first().copied().unwrap_or(0);
        }
        self.back.clear();
        self.forward.clear();
        if self.notice != self.must_show {
            self.notice = None;
        }
        self.status = Status::Ready;
        self.cache.insert(self.mailbox, self.listed());
        self.count_listed();
        self.persist(cx);
        self.prefetch(cx);
        let opened = self.search_opened.take();
        if let Some(mut wanted) = self.open_when_listed.take()
            && !self.open_listed(&wanted.account, &wanted.id, cx)
        {
            if self.mailbox.base() == View::Search
                && let Some(mail) = opened
                && mail.id.as_deref() == Some(wanted.id.as_str())
                && self.account_of(&mail) == wanted.account
            {
                // Not in Gmail's results (another folder, or further down): kept at the top.
                self.mails.insert(0, mail);
                self.done.insert(0, false);
                self.history.iter_mut().for_each(|row| *row += 1);
                self.picked = self.picked.iter().map(|row| row + 1).collect();
                // Opened in place, not as a step to go Back from: the history was just
                // cleared, and the row that was open may not exist (an empty listing).
                self.selected = 0;
                self.open_selected(cx);
            } else if wanted.missed() {
                // Not listed yet (the server lags behind a notification): the next ones.
                self.open_when_listed = Some(wanted);
            }
        }
        // Counts only; never log addresses, subjects or message text.
        eprintln!(
            "nimbra: {:?} listed ({} threads, {} already in memory, {} sidebar counts)",
            self.mailbox,
            self.mails.len(),
            self.mails.iter().filter(|m| m.loaded).count(),
            self.counts.len()
        );
        self.load_selected(cx);
        cx.notify();
    }

    /// Signs in again in the browser, this time also allowing permanent deletion, then
    /// deletes the threads that were waiting.
    pub(super) fn grant_full_access(&mut self, ids: Vec<(String, String)>, cx: &mut Context<Self>) {
        if self.broker_accounts.contains_key(&self.account_id) {
            self.notice = Some("Permanent deletion requires a direct Google sign-in.".into());
            cx.notify();
            return;
        }
        let Some(config) = self.config.clone() else {
            return;
        };
        let account = self.account_id.clone();
        let generation = self.account_gen;
        let expected = self.email_of(&account);
        match gmail::SignIn::start(&config, true, expected.as_deref()) {
            Ok((pending, url)) => {
                cx.open_url(&url);
                self.notice =
                    Some("Allow permanent deletion in your browser, then come back.".into());
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { pending.finish(&config, &account) })
                        .await;
                    this.update(cx, |this, cx| match result {
                        // Those threads are not the account's that is shown by now.
                        Ok(_) if this.account_gen != generation => {}
                        Ok(client) => {
                            this.connection = Some(this.signed_in_again(client));
                            this.delete_forever(ids, cx);
                        }
                        Err(error) => {
                            this.notice = Some(format!("Nothing was deleted: {error}").into());
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Err(error) => self.notice = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// Settings › Accounts: moves an account to another place in the list (by dragging).
    /// The order is the sidebar's, All inboxes' and From's.
    pub(super) fn move_account(&mut self, id: &str, to: usize, cx: &mut Context<Self>) {
        if self.settings.move_account(id, to) {
            self.save_settings(cx);
            cx.notify();
        }
    }

    /// Settings › Accounts › Make default.
    pub(super) fn set_default_account(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.settings.accounts.iter().any(|a| a.id == id) {
            return;
        }
        self.settings.default_account = Some(id.clone());
        self.save_settings(cx);
        self.load_photo(id, cx);
        cx.notify();
    }

    /// Settings › Privacy: forgets the mail kept on this Mac (Gmail is untouched) and loads
    /// the open mailbox again.
    pub(super) fn clear_local_mail(&mut self, cx: &mut Context<Self>) {
        if let Some(store) = &self.store {
            // The picture the user chose is theirs, not kept mail: written back after the
            // clear, in the writer's order (as `accounts::clear_kept_mail` does).
            let chosen = store.load::<serde_json::Value>(nimbra_core::accounts::CHOSEN_PHOTO);
            store.clear_soon();
            if let Some(chosen) = chosen {
                store.save_soon(nimbra_core::accounts::CHOSEN_PHOTO, chosen);
            }
        }
        // The mail database too, through its writer: what is read after it finds it empty.
        if let Some(db) = self.db_of(&self.account_id) {
            db.clear_soon();
        }
        self.cache.clear();
        self.synced_to.clear();
        self.notify_from = None;
        self.forget_checked();
        for client in self.connection.iter().chain(self.others.values()) {
            client.forget_rows();
        }
        self.clear_pictures(cx);
        // What Nimbra kept from Apple Contacts goes too, and the switch goes off.
        self.reset_apple_contacts(cx);
        self.notice =
            Some("Cleared the mail kept on this Mac. It is downloaded again as needed.".into());
        self.fetch_inbox(cx);
        cx.notify();
    }

    fn record_mailbox_removal(&mut self, account: &str, cx: &mut Context<Self>) -> bool {
        #[cfg(any(target_os = "macos", windows))]
        if let Err(error) = super::device_profile::record_mailbox_removal(account) {
            self.notice = Some(format!("Could not record mailbox removal: {error}").into());
            cx.notify();
            return false;
        }
        true
    }

    /// Persist the choice before deleting anything. Reconciliation checks the marker
    /// after every list response, including one requested before the user clicked Remove.
    fn suppress_removed_link(&mut self, account: &str, cx: &mut Context<Self>) -> bool {
        if !self.record_mailbox_removal(account, cx) {
            return false;
        }
        if self.reconnect_direct.as_deref() == Some(account) {
            self.reconnect_direct = None;
        }
        let Some(remote) = self.broker_grants.get(account) else {
            return true;
        };
        let result = (|| {
            let root = choices_path()?;
            let owner = self
                .broker_user
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("The Nimbra profile changed."))?;
            broker_local::Link::new(
                &root,
                option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default(),
                owner,
                &remote.mailbox.id,
            )
            .suppress()
        })();
        if let Err(error) = result {
            self.notice = Some(format!("Could not remove this mailbox: {error}").into());
            cx.notify();
            return false;
        }
        if let Some(session) = &self.broker_session {
            session.suppress(&remote.mailbox.id);
        }
        self.broker_grants.remove(account);
        self.broker_accounts.remove(account);
        for window in &self.message_windows {
            if window.read(cx).is_ok_and(|view| view.account() == account) {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        }
        true
    }

    /// Settings › Accounts › Remove: takes an account off this Mac. Its sign-in (Google's, the
    /// password, or Microsoft's), the mail kept for it and its key are deleted; the mail on
    /// its server is not touched. The account shown signs out as before; any other goes
    /// without switching away from what is open.
    pub(super) fn remove_account(&mut self, account: String, cx: &mut Context<Self>) {
        if account == self.account_id {
            self.sign_out(cx);
            return;
        }
        let Some(email) = self
            .settings
            .accounts
            .iter()
            .find(|a| a.id == account)
            .map(|a| a.email.clone())
        else {
            // A previous restore can still have this exact ID reserved.
            self.record_mailbox_removal(&account, cx);
            return;
        };
        // As signing out: a message on its way waits to finish first.
        let on_its_way = self.sends.iter().any(|job| {
            job.account == account && !self.queue.iter().any(|waiting| Arc::ptr_eq(waiting, job))
        });
        if on_its_way {
            self.notice = Some(
                "A message from this account is still being sent. Sign out again in a moment."
                    .into(),
            );
            cx.notify();
            return;
        }
        if !self.suppress_removed_link(&account, cx) {
            return;
        }
        self.abandon_sends(&account);
        let gone = account.clone();
        std::thread::spawn(move || {
            nimbra_core::accounts::forget_secrets_and_mail(&gone);
            forget_previews(&gone);
        });
        nimbra_core::accounts::remove(&mut self.settings, &account);
        self.forget_db(&account);
        self.others.remove(&account);
        self.forget_photo(&account);
        self.other_stores.remove(&account);
        self.snoozed_away.remove(&account);
        self.away_waiting.remove(&account);
        self.account_unread.remove(&account);
        self.tally.forget(&account);
        self.account_counts.remove(&account);
        self.inboxes_saved_empty.remove(&account);
        self.snoozed_elsewhere
            .retain(|s| s.mail.account.as_deref() != Some(account.as_str()));
        self.save_settings(cx);
        // Every account's mailboxes kept so far still have its mail.
        self.cache.retain(|view, _| !view.is_every());
        // The one open: listed again, or, with one account left, its inbox.
        if self.mailbox.is_every() {
            if self.settings.accounts.len() < 2 {
                self.select_mailbox(View::Inbox, cx);
            } else {
                self.refresh(cx);
            }
        }
        self.notice = Some(format!("Removed {email}. Its mail was removed from this Mac.").into());
        cx.notify();
    }

    /// Signs out: forgets the sign-in (Google's, the password, or Microsoft's) and removes the mail kept on this Mac and its
    /// key. Settings (signature, theme) stay.
    pub(super) fn sign_out(&mut self, cx: &mut Context<Self>) {
        let account = self.account_id.clone();
        // Signing out deletes what is kept of it.
        // (Not what waits for a connection: that would hold signing out up for as long.)
        let on_its_way = self.sends.iter().any(|job| {
            job.account == account && !self.queue.iter().any(|waiting| Arc::ptr_eq(waiting, job))
        });
        if on_its_way {
            self.notice = Some(
                "A message from this account is still being sent. Sign out again in a moment."
                    .into(),
            );
            cx.notify();
            return;
        }
        if !self.suppress_removed_link(&account, cx) {
            return;
        }
        self.abandon_sends(&account);
        let gone = account.clone();
        std::thread::spawn(move || {
            nimbra_core::accounts::forget_secrets_and_mail(&gone);
            forget_previews(&gone);
        });
        self.settings.accounts.retain(|a| a.id != account);
        self.forget_db(&account);
        self.others.remove(&account);
        self.forget_photo(&account);
        self.other_stores.remove(&account);
        self.snoozed_away.remove(&account);
        self.away_waiting.remove(&account);
        self.account_unread.remove(&account);
        self.tally.forget(&account);
        self.inboxes_saved_empty.remove(&account);
        // Another account is signed in: show that one.
        if let Some(next) = self.settings.accounts.first().map(|a| a.id.clone()) {
            self.switch_account(next, cx);
            self.notice =
                Some("Signed out of that account. Its mail was removed from this Mac.".into());
            return;
        }
        self.account_gen += 1;
        self.settings.active = String::new();
        self.account_id = String::new();
        self.save_settings(cx);
        // The last account: what Nimbra kept from Apple Contacts goes, and the switch goes off.
        self.reset_apple_contacts(cx);
        self.connection = None;
        self.store = None;
        // An answer still on its way must not bring the removed mail back.
        self.checks.forget();
        self.offline = false;
        self.stop_retrying();
        // Whoever signs in next must not send this account's queue.
        self.outbox = Outbox::default();
        self.outbox_pending = None;
        self.next_pages.clear();
        self.forget_checked();
        self.cache.clear();
        self.mails.clear();
        self.done.clear();
        self.history.clear();
        self.picked.clear();
        self.history_groups.clear();
        self.back.clear();
        self.forward.clear();
        self.scheduled.clear();
        self.parked.clear();
        self.drop_composers(cx);
        self.selected = 0;
        self.palette = false;
        self.account = "".into();
        self.status = Status::SignedOut;
        self.notice = Some("Signed out. The mail kept on this Mac was removed.".into());
        cx.notify();
    }

    /// Whether an error ends the shown account's sign-in. Other accounts' connections are in
    /// use too (All inboxes, message windows, requests from before a switch): theirs do not.
    pub(super) fn shown_signed_out(&self, error: &anyhow::Error) -> bool {
        broker_denial(
            error,
            &self.account_id,
            &self.broker_grants,
            &self.broker_accounts,
        )
        .is_none()
            && error
                .downcast_ref::<mail::SignedOut>()
                .is_some_and(|e| e.account.is_empty() || e.account == self.account_id)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum BrokerDenial {
    Retired,
    Shown,
    Background,
}

impl BrokerDenial {
    pub(super) fn update_status(&self, status: &mut Status) {
        if *self == Self::Shown && *status == Status::Loading {
            *status = Status::ReconnectMailbox;
        }
    }
}

/// Legacy operations report only a native ID. They cannot invalidate the
/// authorization of a broker client that subsequently took over that ID.
pub(super) fn broker_denial(
    error: &anyhow::Error,
    shown: &str,
    grants: &HashMap<String, broker_local::Grant>,
    clients: &HashMap<String, Arc<mail::Client>>,
) -> Option<BrokerDenial> {
    let account = &error.downcast_ref::<mail::SignedOut>()?.account;
    if let Some(id) = mail_oauth::denied_grant(error) {
        let current = clients.contains_key(account)
            && grants.get(account).is_some_and(|g| g.mailbox.id == id);
        return Some(if !current {
            BrokerDenial::Retired
        } else if account == shown {
            BrokerDenial::Shown
        } else {
            BrokerDenial::Background
        });
    }
    (clients.contains_key(account)
        || (account.is_empty() && clients.contains_key(shown))
        || grants
            .get(account)
            .is_some_and(|g| g.kind == broker_local::Connection::Reconnected))
    .then_some(BrokerDenial::Retired)
}

#[derive(Default)]
pub(super) struct ListingErrors {
    pub(super) first_was_busy: bool,
    pub(super) all_failed: Option<anyhow::Error>,
}

impl ListingErrors {
    pub(super) fn record(
        &mut self,
        error: anyhow::Error,
        shown: &str,
        grants: &HashMap<String, broker_local::Grant>,
        clients: &HashMap<String, Arc<mail::Client>>,
    ) {
        if self.all_failed.is_none() {
            self.first_was_busy = kept::is_busy(&error);
        } else if broker_denial(&error, shown, grants, clients) != Some(BrokerDenial::Shown) {
            return;
        }
        self.all_failed = Some(error);
    }
}

/// Keep a held send attached to the same authorized mailbox across a grant
/// rotation. Revocation of the owner permanently disconnects its existing jobs.
fn reconcile_delivery_clients(
    deliveries: &mut HashMap<String, DeliveryClient>,
    same_scope: bool,
    user: Option<&str>,
    previous: &HashMap<String, broker_local::Grant>,
    grants: &HashMap<String, broker_local::Grant>,
    clients: &HashMap<String, Arc<mail::Client>>,
) {
    deliveries.retain(|id, delivery| {
        if let Some(grant) = grants.get(id)
            && grant.kind != broker_local::Connection::Direct
            && !user.is_some_and(|user| delivery.accepts(Some(&grant.owner(user))))
        {
            delivery.replace(None);
            return false;
        }
        if let Some(old) = previous.get(id)
            && old.kind != broker_local::Connection::Direct
        {
            let same_owner = same_scope
                && grants.get(id).is_some_and(|new| {
                    new.kind != broker_local::Connection::Direct
                        && (new.mailbox.id == old.mailbox.id
                            || new.mailbox.same_provider_identity(&old.mailbox))
                });
            if !same_owner {
                delivery.replace(None);
                return false;
            }
            // The grant may temporarily be missing from the verified list.
            delivery.replace(clients.get(id).cloned());
        } else if let Some(client) = clients.get(id) {
            delivery.replace(Some(client.clone()));
        }
        true
    });
}

fn awaiting_direct_credential(
    started: u64,
    current: u64,
    id: &str,
    shown: &str,
    connected: bool,
) -> bool {
    started == current && id == shown && !connected
}

#[derive(Debug, PartialEq, Eq)]
enum BackgroundBrokerAction {
    KeepShown,
    RefreshShown,
    SelectFirst,
}

// Only a connected window can have an aggregate mail fetch to refresh. A
// pending native sign-in owns its generation and its selection until it lands.
fn background_broker_action(
    connected: bool,
    status: &Status,
    changed: bool,
) -> BackgroundBrokerAction {
    match (connected, status) {
        (_, Status::SigningIn) => BackgroundBrokerAction::KeepShown,
        (true, _) if changed => BackgroundBrokerAction::RefreshShown,
        (false, Status::SignedOut | Status::Demo | Status::Failed(_)) => {
            BackgroundBrokerAction::SelectFirst
        }
        _ => BackgroundBrokerAction::KeepShown,
    }
}

fn awaiting_other_credential(
    id: &str,
    shown: &str,
    saved: &[crate::settings::AccountRef],
    connected: &HashMap<String, Arc<mail::Client>>,
) -> bool {
    id != shown && !connected.contains_key(id) && saved.iter().any(|account| account.id == id)
}

fn broker_client(
    session: &mail_oauth::BrokerSession,
    mailbox: &mail_oauth::Mailbox,
    id: &str,
    previous: Option<(&broker_local::Grant, &Arc<mail::Client>)>,
) -> anyhow::Result<Arc<mail::Client>> {
    if let Some((grant, client)) = previous
        && grant.mailbox.id == mailbox.id
    {
        return Ok(client.clone());
    }
    session.connection(mailbox, id)
}

// Reconciliation retains the same Arc only for the same authorized session and grant.
fn needs_broker_client(live: Option<&Arc<mail::Client>>, authorized: &Arc<mail::Client>) -> bool {
    live.is_none_or(|client| !Arc::ptr_eq(client, authorized))
}

fn mount_shown_broker(
    live: &mut Option<Arc<mail::Client>>,
    authorized: Option<&Arc<mail::Client>>,
) -> bool {
    if let Some(client) = authorized
        && needs_broker_client(live.as_ref(), client)
    {
        *live = Some(client.clone());
        return true;
    }
    false
}

fn mount_other_brokers(
    shown: &str,
    authorized: &HashMap<String, Arc<mail::Client>>,
    live: &mut HashMap<String, Arc<mail::Client>>,
) -> Vec<String> {
    let mut changed = Vec::new();
    for (id, client) in authorized {
        if id != shown && needs_broker_client(live.get(id), client) {
            live.insert(id.clone(), client.clone());
            changed.push(id.clone());
        }
    }
    changed
}

/// The file the user picked as a picture, read no further than the largest one taken
/// (`accounts::MAX_CHOSEN_PHOTO`), so a huge file is refused without being read whole.
fn read_picture(path: &std::path::Path) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)
        .map_err(|_| anyhow::anyhow!("Nimbra could not open that file. Choose another picture."))?;
    let mut bytes = Vec::new();
    file.take(nimbra_core::accounts::MAX_CHOSEN_PHOTO as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Nimbra could not read that file. Choose another picture."))?;
    Ok(bytes)
}

/// Keeps a picture the user chose (`accounts::choose_photo`, which checks it), giving its
/// bytes back to be shown.
fn keep_picture(store: &crate::store::Store, bytes: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    nimbra_core::accounts::choose_photo(store, &bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_broker_relink_preserves_a_pending_native_sign_in() {
        use BackgroundBrokerAction::*;
        for status in [Status::Loading, Status::SigningIn, Status::Ready] {
            assert_eq!(background_broker_action(false, &status, true), KeepShown);
        }
        assert_eq!(
            background_broker_action(true, &Status::SigningIn, true),
            KeepShown
        );
        assert_eq!(
            background_broker_action(true, &Status::Ready, true),
            RefreshShown
        );
        assert_eq!(
            background_broker_action(true, &Status::Ready, false),
            KeepShown
        );
        assert_eq!(
            background_broker_action(false, &Status::SignedOut, true),
            SelectFirst
        );
    }

    #[test]
    fn broker_relink_replaces_live_clients_once_and_rejects_retired_completions()
    -> anyhow::Result<()> {
        let session =
            mail_oauth::BrokerSession::new("https://fixture.invalid", "sb_publishable_fixture")?;
        let old = mail_oauth::Mailbox {
            id: "b1329e74-4086-463f-854b-bf5d735560e1".into(),
            provider: "google".into(),
            email: "test@example.invalid".into(),
            identity: Some("A".repeat(43)),
        };
        let fresh = mail_oauth::Mailbox {
            id: "051dc9f4-a4f6-4572-9fee-9c70ecd7719c".into(),
            ..old.clone()
        };
        let grant = |mailbox| broker_local::Grant {
            mailbox,
            kind: broker_local::Connection::Reconnected,
        };
        let previous = grant(old.clone());
        let next = grant(fresh.clone());
        for id in ["", "ab01"] {
            let old_client = broker_client(&session, &old, id, None)?;
            // No bearer or authorized grant. The genuine provider client fails
            // inside its token source, before making a provider request.
            let denied = old_client.profile().unwrap_err();
            assert_eq!(mail_oauth::denied_grant(&denied), Some(old.id.as_str()));
            let canonical = broker_client(&session, &fresh, id, Some((&previous, &old_client)))?;
            assert!(!Arc::ptr_eq(&old_client, &canonical));
            let unchanged = broker_client(&session, &fresh, id, Some((&next, &canonical)))?;
            assert!(Arc::ptr_eq(&canonical, &unchanged));
            let grants = HashMap::from([(id.to_owned(), next.clone())]);
            let authorized = HashMap::from([(id.to_owned(), canonical.clone())]);
            let mut shown = Some(old_client.clone());
            assert!(mount_shown_broker(&mut shown, Some(&canonical)));
            assert!(!mount_shown_broker(&mut shown, Some(&unchanged)));
            assert!(Arc::ptr_eq(shown.as_ref().unwrap(), &canonical));
            let mut row = old.account()?;
            row.id = id.into();
            let rows = [row];
            assert!(awaiting_other_credential(
                id,
                "cd02",
                &rows,
                &HashMap::new()
            ));
            let mut others = HashMap::from([(id.to_owned(), old_client)]);
            assert_eq!(mount_other_brokers("cd02", &authorized, &mut others), [id]);
            assert!(mount_other_brokers("cd02", &authorized, &mut others).is_empty());
            assert!(Arc::ptr_eq(&others[id], &canonical));
            assert!(!awaiting_other_credential(id, "cd02", &rows, &others));
            assert_eq!(
                broker_denial(&denied, id, &grants, &authorized),
                Some(BrokerDenial::Retired)
            );
            let direct = anyhow::anyhow!(mail::SignedOut { account: id.into() });
            assert_eq!(
                broker_denial(&direct, id, &grants, &authorized),
                Some(BrokerDenial::Retired)
            );
            assert_eq!(
                broker_denial(&canonical.profile().unwrap_err(), id, &grants, &authorized),
                Some(BrokerDenial::Shown)
            );
            let denied_now = canonical.profile().unwrap_err();
            let mut loading = Status::Loading;
            let background = broker_denial(&denied_now, "other", &grants, &authorized).unwrap();
            assert_eq!(background, BrokerDenial::Background);
            background.update_status(&mut loading);
            broker_denial(&denied, id, &grants, &authorized)
                .unwrap()
                .update_status(&mut loading);
            assert!(loading == Status::Loading);
            let denial = broker_denial(&denied_now, id, &grants, &authorized).unwrap();
            denial.update_status(&mut loading);
            assert!(loading == Status::ReconnectMailbox);
            let mut cached = Status::Ready;
            denial.update_status(&mut cached);
            assert!(cached == Status::Ready);
            assert!(!awaiting_direct_credential(1, 2, id, id, false));
            assert!(!awaiting_direct_credential(2, 2, id, id, shown.is_some()));
            assert!(awaiting_direct_credential(2, 2, id, id, false));
        }
        Ok(())
    }

    #[test]
    fn held_send_uses_the_relinked_provider_once_and_stays_held_across_an_unlink()
    -> anyhow::Result<()> {
        use nimbra_core::testing::Fake;
        let old = Fake::new("one@example.invalid");
        let new = Fake::new("one@example.invalid");
        let grant = |id: &str| broker_local::Grant {
            mailbox: mail_oauth::Mailbox {
                id: id.into(),
                provider: "google".into(),
                email: old.email.clone(),
                identity: Some("A".repeat(43)),
            },
            kind: broker_local::Connection::Reconnected,
        };
        let before = HashMap::from([("local".into(), grant("old"))]);
        let after = HashMap::from([("local".into(), grant("new"))]);
        let client: Arc<mail::Client> = old.clone();
        let routes = || {
            HashMap::from([(
                "local".to_owned(),
                DeliveryClient::scoped(Some(before["local"].owner("user-a")), Some(client.clone())),
            )])
        };
        let authorized: HashMap<String, Arc<mail::Client>> =
            HashMap::from([("local".to_owned(), new.clone() as Arc<mail::Client>)]);
        let store = Arc::new(crate::store::Store::temp());
        let make_job = |route| {
            Job::with_delivery(
                "local".into(),
                1,
                route,
                Some(store.clone()),
                QueuedMail {
                    draft_id: None,
                    outgoing: mail::Outgoing {
                        subject: "Held message".into(),
                        ..Default::default()
                    },
                },
            )
        };
        let mut deliveries = routes();
        let job = make_job(deliveries["local"].clone())?;
        // A claimed job in the undo window and a later catch-up share one durable record.
        reconcile_delivery_clients(
            &mut deliveries,
            true,
            Some("user-a"),
            &before,
            &before,
            &HashMap::new(),
        );
        assert!(job.send().unwrap().unwrap_err().is::<mail::Offline>());
        assert!(job.kept());
        assert_eq!(job.stage(), Stage::Held);
        assert!(Job::left_behind("local", &client, &store).is_empty());
        reconcile_delivery_clients(
            &mut deliveries,
            true,
            Some("user-a"),
            &before,
            &after,
            &authorized,
        );
        let done = crate::outbox::catch_up(new.as_ref(), &[], std::slice::from_ref(&job))?;
        assert_eq!(done.sent, 1);
        assert!(job.send().is_none());
        assert!(old.sent.lock().unwrap().is_empty());
        assert_eq!(new.sent.lock().unwrap().len(), 1);
        for (same_scope, identity) in [(false, "A"), (true, "B")] {
            let mut other = after.clone();
            other.get_mut("local").unwrap().mailbox.identity = Some(identity.repeat(43));
            let mut deliveries = routes();
            let held = make_job(deliveries["local"].clone())?;
            reconcile_delivery_clients(
                &mut deliveries,
                same_scope,
                Some("user-a"),
                &before,
                &other,
                &authorized,
            );
            assert!(held.send().unwrap().unwrap_err().is::<mail::Offline>());
            assert_eq!(held.stage(), Stage::Held);
            assert!(!deliveries.contains_key("local"));
            held.forget();
        }
        assert_eq!(new.sent.lock().unwrap().len(), 1);
        Ok(())
    }

    #[test]
    fn cold_store_recovery_requires_the_workspace_that_authorized_the_message() -> anyhow::Result<()>
    {
        let (store, release) = crate::store::Store::temp_held();
        release.send(()).unwrap();
        let original = nimbra_core::testing::Fake::new("one@example.invalid");
        let replacement = nimbra_core::testing::Fake::new("one@example.invalid");
        let session = |user: &str, grant: &str, subject: &str, client: Arc<mail::Client>| {
            let grant = broker_local::Grant {
                kind: broker_local::Connection::Reconnected,
                mailbox: mail_oauth::Mailbox {
                    provider: "google".into(),
                    email: original.email.clone(),
                    id: grant.into(),
                    identity: Some(subject.repeat(43)),
                },
            };
            DeliveryClient::scoped(Some(grant.owner(user)), Some(client))
        };
        let held = Job::with_delivery(
            "local".into(),
            1,
            session("A", "first", "X", original.clone()),
            Some(store.clone()),
            QueuedMail {
                draft_id: None,
                outgoing: mail::Outgoing {
                    subject: "Held before quit".into(),
                    ..Default::default()
                },
            },
        )?;
        assert!(held.keep());
        drop(held);
        let reopened = Arc::new(crate::store::Store::temp_like(&store));
        drop(store);
        for (profile, grant, subject) in [
            ("B", "first", "X"),
            ("B", "second", "X"),
            ("A", "second", "Y"),
        ] {
            assert!(
                Job::recover(
                    "local",
                    session(profile, grant, subject, replacement.clone()),
                    &reopened,
                    false
                )
                .is_empty()
            );
        }
        // A broker without subject metadata still knows the exact grant.
        // An offline attempt writes Held again before the next process opens it.
        let legacy = Job::recover(
            "local",
            session("A", "first", "", original.clone()),
            &reopened,
            false,
        );
        assert_eq!(legacy.len(), 1);
        original
            .offline
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(legacy[0].send().unwrap().unwrap_err().is::<mail::Offline>());
        assert_eq!(legacy[0].stage(), Stage::Held);
        drop(legacy);
        original
            .offline
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let next_launch = Arc::new(crate::store::Store::temp_like(&reopened));
        drop(reopened);
        let reopened = next_launch;
        let direct: Arc<mail::Client> = replacement.clone();
        assert!(Job::left_behind("local", &direct, &reopened).is_empty());
        let jobs = Job::recover(
            "local",
            session("A", "rotated", "X", original.clone()),
            &reopened,
            false,
        );
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].stage(), Stage::Held);
        jobs[0].send().unwrap()?;
        assert!(jobs[0].send().is_none());
        assert_eq!(original.sent.lock().unwrap().len(), 1);
        assert!(replacement.sent.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn scheduled_draft_keeps_its_workspace_through_quit_reopen_and_dispatch() -> anyhow::Result<()>
    {
        let (store, release) = crate::store::Store::temp_held();
        release.send(()).unwrap();
        // Both profiles can access exactly the same provider mailbox and draft ID.
        let provider = nimbra_core::testing::Fake::new("author@example.invalid");
        let grant = |id: &str| broker_local::Grant {
            mailbox: mail_oauth::Mailbox {
                provider: "google".into(),
                email: provider.email.clone(),
                id: id.into(),
                identity: Some("X".repeat(43)),
            },
            kind: broker_local::Connection::Reconnected,
        };
        let original = grant("first").owner("profile-a");
        let route = |owner| DeliveryClient::scoped(Some(owner), Some(provider.clone()));
        let mail = QueuedMail {
            draft_id: None,
            outgoing: mail::Outgoing {
                subject: "Scheduled across quit".into(),
                to: "other@example.invalid".into(),
                ..Default::default()
            },
        };
        let schedule = Scheduled {
            owner: Some(original.clone()),
            account: Some("ab01".into()),
            draft_id: String::new(),
            at_ms: 123,
            subject: mail.outgoing.subject.clone(),
        };
        let job = Job::checkpoint(
            "ab01".into(),
            1,
            route(original),
            Some(store.clone()),
            mail,
            Stage::Unscheduled,
        )?;
        leaving::Leaving {
            sends: vec![],
            unfinished: vec![leaving::Unfinished {
                job,
                edits: 1,
                saved: Default::default(),
                later: Some(("keeper".into(), Some(store.clone()), schedule)),
            }],
            changes: vec![],
            saves: Default::default(),
            writes: Default::default(),
        }
        .finish(std::time::Instant::now() + Duration::from_secs(5));
        let reopened = crate::store::Store::temp_like(&store);
        drop(store);
        let mut items = scheduled::list(&reopened);
        assert_eq!(items.len(), 1);
        let item = items.pop().unwrap();
        assert_eq!((item.at_ms, item.account.as_deref()), (123, Some("ab01")));
        assert!(provider.drafts.lock().unwrap().contains_key(&item.draft_id));

        let wrong = grant("next").owner("profile-b");
        let wrong_route = route(wrong.clone());
        assert_eq!(
            scheduled::send_authorized(&reopened, &wrong_route, &item),
            None
        );
        let forged = Scheduled {
            owner: Some(wrong),
            ..item.clone()
        };
        assert_eq!(
            scheduled::send_authorized(&reopened, &wrong_route, &forged),
            None
        );
        assert_eq!(
            scheduled::send(&reopened, provider.as_ref(), &item.draft_id),
            None
        );
        assert_eq!(scheduled::list(&reopened), std::slice::from_ref(&item));
        assert!(provider.sent.lock().unwrap().is_empty());
        let current = route(grant("rotated").owner("profile-a"));
        let stale_time = Scheduled {
            at_ms: 122,
            ..item.clone()
        };
        assert_eq!(
            scheduled::send_authorized(&reopened, &current, &stale_time),
            None
        );
        assert_eq!(
            scheduled::send_authorized(&reopened, &current, &item),
            Some(Outcome::Sent)
        );
        assert_eq!(scheduled::send_authorized(&reopened, &current, &item), None);
        assert!(scheduled::list(&reopened).is_empty());
        assert_eq!(provider.sent.lock().unwrap().len(), 1);
        Ok(())
    }

    #[test]
    fn all_inboxes_selects_the_shown_denial_in_either_account_order() -> anyhow::Result<()> {
        let session =
            mail_oauth::BrokerSession::new("https://fixture.invalid", "sb_publishable_fixture")?;
        let mut clients = HashMap::new();
        let mut grants = HashMap::new();
        for (id, remote) in [
            ("ab01", "051dc9f4-a4f6-4572-9fee-9c70ecd7719c"),
            ("cd02", "b1329e74-4086-463f-854b-bf5d735560e1"),
        ] {
            let mailbox = mail_oauth::Mailbox {
                id: remote.into(),
                provider: "google".into(),
                email: format!("{id}@example.invalid"),
                identity: None,
            };
            clients.insert(id.to_owned(), broker_client(&session, &mailbox, id, None)?);
            grants.insert(
                id.to_owned(),
                broker_local::Grant {
                    mailbox,
                    kind: broker_local::Connection::Reconnected,
                },
            );
        }
        for order in [["ab01", "cd02"], ["cd02", "ab01"]] {
            let mut errors = ListingErrors::default();
            for id in order {
                errors.record(
                    clients[id].profile().unwrap_err(),
                    "ab01",
                    &grants,
                    &clients,
                );
            }
            let denial =
                broker_denial(&errors.all_failed.unwrap(), "ab01", &grants, &clients).unwrap();
            let mut status = Status::Loading;
            denial.update_status(&mut status);
            assert!(status == Status::ReconnectMailbox);
        }
        let mut partial = ListingErrors::default();
        partial.record(mail::RateLimited.into(), "ab01", &grants, &clients);
        partial.record(
            clients["ab01"].profile().unwrap_err(),
            "ab01",
            &grants,
            &clients,
        );
        assert!(partial.first_was_busy);
        assert_eq!(
            broker_denial(&partial.all_failed.unwrap(), "ab01", &grants, &clients),
            Some(BrokerDenial::Shown)
        );
        Ok(())
    }

    #[test]
    fn quit_between_grants_recovers_encrypted_writing_as_a_draft_only() -> anyhow::Result<()> {
        let store = Arc::new(crate::store::Store::temp());
        let provider = nimbra_core::testing::Fake::new("author@example.invalid");
        let client: Arc<mail::Client> = provider.clone();
        let mail = QueuedMail {
            draft_id: None,
            outgoing: mail::Outgoing {
                to: "other@example.invalid".into(),
                subject: "On the train".into(),
                body: "Offline edits".into(),
                ..Default::default()
            },
        };
        let waiting = Job::new(
            "local".into(),
            2,
            client.clone(),
            Some(store.clone()),
            mail.clone(),
        )?;
        assert!(waiting.keep());
        drop(waiting);
        let job = Job::checkpoint(
            "local".into(),
            1,
            DeliveryClient::default(),
            Some(store.clone()),
            mail,
            Stage::Writing,
        )?;
        leaving::Leaving {
            sends: vec![],
            unfinished: vec![leaving::Unfinished {
                job,
                edits: 1,
                saved: Default::default(),
                later: None,
            }],
            changes: vec![],
            saves: Default::default(),
            writes: Default::default(),
        }
        .finish(std::time::Instant::now() + Duration::from_secs(5));
        let drafts = Job::recover("local", client.clone().into(), &store, true);
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].stage(), Stage::Writing);
        assert!(drafts[0].send().is_none());
        assert!(drafts[0].to_drafts());
        let remote = provider.drafts.lock().unwrap();
        let restored = remote.values().next().unwrap();
        assert_eq!(
            (&restored.to[..], &restored.subject[..], &restored.body[..]),
            ("other@example.invalid", "On the train", "Offline edits")
        );
        assert!(provider.sent.lock().unwrap().is_empty());
        let pending = Job::left_behind("local", &client, &store);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].stage(), Stage::Held);
        Ok(())
    }

    #[test]
    fn a_picked_file_is_read_no_further_than_the_largest_picture_taken() {
        let dir = std::env::temp_dir().join(format!("nimbra-picture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let most = nimbra_core::accounts::MAX_CHOSEN_PHOTO;
        let small = dir.join("small.png");
        std::fs::write(&small, b"picture").unwrap();
        assert_eq!(read_picture(&small).unwrap(), b"picture");
        // One byte past the most is read, so the engine refuses it as too large.
        let big = dir.join("big.png");
        std::fs::write(&big, vec![0u8; most + 4096]).unwrap();
        assert_eq!(read_picture(&big).unwrap().len(), most + 1);
        // A file that is not there is said plainly.
        let error = read_picture(&dir.join("gone.png")).unwrap_err().to_string();
        assert!(
            error.starts_with("Nimbra could not open that file."),
            "{error}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
