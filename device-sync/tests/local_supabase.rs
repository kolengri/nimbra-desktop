//! Run only against a disposable loopback Supabase project with email signups enabled.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use device_sync::{
    AppPassword, DeviceLocal, DeviceRequest, DeviceState, EnrollmentCredentials, MailboxLink,
    MailboxUpload, SettingKey, SyncClient, SyncConfig, SyncError, SyncOperation, SyncResult,
    new_mailbox_id,
};
use nimbra_core::{
    servers,
    settings::{AccountRef, Settings, ThemeChoice},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
struct Session {
    access_token: String,
    user: User,
}

#[derive(Deserialize)]
struct User {
    id: String,
}

struct PasswordSource(AtomicUsize, &'static str);

impl EnrollmentCredentials for PasswordSource {
    fn app_password(&self, local_id: String) -> Result<Option<Arc<AppPassword>>, SyncError> {
        assert_eq!(
            local_id, "a10001",
            "credential callback crossed the enrollment selection"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        AppPassword::new(self.1.into()).map(Some)
    }
}

fn loopback(url: &str) {
    let url = url::Url::parse(url).unwrap();
    assert!(matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]")
    ));
}

fn session(auth_url: &str, anon_key: &str) -> (String, String, Session) {
    let email = format!("fixture-{}@example.net", Uuid::new_v4().simple());
    let password = format!("FixturePassword-{}", Uuid::new_v4().simple());
    let data = json!({"email":email,"password":password});
    ureq::post(&format!("{auth_url}/signup"))
        .set("apikey", anon_key)
        .send_json(&data)
        .expect("disposable Auth signup");
    let session = login(auth_url, anon_key, &email, &password);
    (email, password, session)
}

fn login(auth_url: &str, anon_key: &str, email: &str, password: &str) -> Session {
    ureq::post(&format!("{auth_url}/token?grant_type=password"))
        .set("apikey", anon_key)
        .send_json(json!({"email":email,"password":password}))
        .expect("disposable Auth login")
        .into_json()
        .unwrap()
}

fn request(session: &Session, settings: &Settings, state: Option<DeviceState>) -> DeviceRequest {
    DeviceRequest {
        expected_user_id: session.user.id.clone(),
        state,
        local: DeviceLocal::from_settings(settings),
        setting_keys: vec![SettingKey::Theme],
        restore_mailboxes: true,
        mailbox_uploads: Vec::new(),
        restore_signatures: true,
        signature_upload_local_ids: Vec::new(),
        removed_local_ids: Vec::new(),
    }
}

#[test]
#[ignore = "requires disposable loopback Supabase, run with --ignored and documented env vars"]
fn two_users_and_two_devices_restore_and_compete() {
    let endpoint = std::env::var("NIMBRA_DEVICE_SYNC_URL").unwrap();
    let auth_url = std::env::var("NIMBRA_DEVICE_SYNC_AUTH_URL")
        .unwrap_or_else(|_| format!("{endpoint}/auth/v1"));
    let anon_key = std::env::var("NIMBRA_DEVICE_SYNC_PUBLIC_KEY").unwrap();
    loopback(&endpoint);
    loopback(&auth_url);
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());

    let (email, password, a) = session(&auth_url, &anon_key);
    let b = login(&auth_url, &anon_key, &email, &password);
    let (_, _, outsider) = session(&auth_url, &anon_key);
    assert_eq!(a.user.id, b.user.id);
    assert_ne!(a.access_token, b.access_token);

    let client = || {
        SyncClient::new(SyncConfig {
            endpoint: endpoint.clone(),
            publishable_key: anon_key.clone(),
        })
        .unwrap()
    };
    let device_a = client();
    let device_b = client();
    assert!(matches!(
        device_a.run(String::new(), SyncOperation::Snapshot),
        Err(SyncError::SignInRequired)
    ));

    let mut local_a = Settings {
        theme: ThemeChoice::Dark,
        accounts: vec![
            AccountRef {
                id: "a10001".into(),
                email: "FixtureSender@example.net".into(),
                servers: Some(servers::gmail("FixtureSender@example.net")),
                oauth: None,
            },
            AccountRef {
                id: "a10002".into(),
                email: "KeepLocal@example.net".into(),
                servers: Some(servers::gmail("KeepLocal@example.net")),
                oauth: None,
            },
        ],
        ..Settings::default()
    };
    let signature_id = local_a.add_signature("a10001").unwrap();
    local_a.signatures[0].html = "<b>From Device A</b>".into();
    local_a.set_default_signature("a10001", Some(&signature_id));

    let sync_id = new_mailbox_id();
    let make_upload = || MailboxUpload {
        local_id: "a10001".into(),
        sync_id: sync_id.clone(),
        expected_revision: 0,
    };
    let mut setup = request(&a, &local_a, None);
    setup.mailbox_uploads.push(make_upload());
    setup.signature_upload_local_ids.push("a10001".into());
    let passwords = PasswordSource(AtomicUsize::new(0), "synthetic-nimbra-fixture-password");
    let first = device_a
        .sync_device(&a.access_token, setup, Some(&passwords))
        .unwrap();
    assert!(first.issues.is_empty());
    assert_eq!(passwords.0.load(Ordering::SeqCst), 1);
    assert_eq!(first.state.mailboxes[0].sync_id, sync_id);

    let mut retry = request(&a, &local_a, None);
    retry.mailbox_uploads.push(make_upload());
    let retry = device_a
        .sync_device(&a.access_token, retry, Some(&passwords))
        .unwrap();
    assert_eq!(retry.state.mailboxes[0].revision, 1);
    assert_eq!(passwords.0.load(Ordering::SeqCst), 1);

    let mut wrong_user = request(&a, &local_a, Some(first.state));
    wrong_user.mailbox_uploads.push(make_upload());
    assert!(matches!(
        device_a.sync_device(&outsider.access_token, wrong_user, Some(&passwords)),
        Err(SyncError::ScopeMismatch)
    ));
    assert_eq!(passwords.0.load(Ordering::SeqCst), 1);
    let isolated = device_b.snapshot(&outsider.access_token).unwrap();
    assert!(
        isolated.mailboxes.is_empty()
            && isolated.settings.is_empty()
            && isolated.signatures.is_empty()
    );
    assert!(matches!(
        device_b.run(
            outsider.access_token,
            SyncOperation::MailboxCredential {
                sync_id: sync_id.clone(),
                expected_revision: 1,
            }
        ),
        Err(SyncError::MailboxUnavailable)
    ));

    let mut local_b = Settings {
        theme: ThemeChoice::Light,
        recent_searches: vec!["local cache".into()],
        ..Settings::default()
    };
    let mut restore = device_b
        .sync_device(&b.access_token, request(&b, &local_b, None), None)
        .unwrap();
    assert!(restore.issues.is_empty());
    assert_eq!(restore.mailboxes.len(), 1);
    assert_eq!(restore.signatures.len(), 1);
    assert_eq!(restore.settings.len(), 1);
    let change = &restore.settings[0];
    local_b.theme = ThemeChoice::System;
    assert!(!change.apply_to(&mut local_b).unwrap());
    assert_eq!(local_b.theme, ThemeChoice::System);
    local_b.theme = ThemeChoice::Light;
    assert!(change.apply_to(&mut local_b).unwrap());
    restore.state.accept_setting(change.next.clone());
    assert_eq!(local_b.theme, ThemeChoice::Dark);
    assert_eq!(local_b.recent_searches, vec!["local cache"]);

    let journal = device_sync::encode_device_state(restore.state.clone()).unwrap();
    let reload = || device_sync::decode_device_state(journal.clone()).unwrap();
    let reserved_id = reload().mailbox_reservations[0].local_id.clone();
    assert_eq!(reserved_id.len(), 12);
    // Keychain write completed but the new settings instance was lost before save.
    let mut unsaved = local_b.clone();
    assert_eq!(
        restore.mailboxes[0].apply_to(&mut unsaved).unwrap(),
        reserved_id
    );
    let resume = |live: &Settings, state: Option<DeviceState>| {
        device_b
            .sync_device(&b.access_token, request(&b, live, state), None)
            .unwrap()
    };
    let reinstall = resume(&local_b, Some(reload()));
    assert_eq!(
        reinstall.state.mailbox_reservations[0].local_id,
        reserved_id
    );
    let new_account = reinstall.mailboxes[0].apply_to(&mut local_b).unwrap();
    // Also recover a persisted account with no acknowledged link after restart.
    let mut restarted: Settings =
        serde_json::from_slice(&serde_json::to_vec(&local_b).unwrap()).unwrap();
    let adopted = resume(&restarted, Some(reload()));
    assert_eq!(
        adopted.mailboxes[0].apply_to(&mut restarted).unwrap(),
        new_account
    );
    assert_eq!(restarted.accounts.len(), 1);
    assert!(
        resume(&restarted, None).mailboxes.is_empty(),
        "identical unreserved mailbox"
    );
    let mut other_id = restarted.clone();
    other_id.accounts[0].id = "f00002".into();
    // The local account was saved, removed offline, then manually re-added with
    // the same address. No acknowledged link existed when the removal happened.
    let suppressed = device_sync::suppress_device_mailboxes(reload(), vec![reserved_id.clone()]);
    assert!(suppressed.mailbox_reservations.is_empty());
    assert_eq!(
        suppressed.mailboxes,
        [MailboxLink {
            sync_id: sync_id.clone(),
            local_id: reserved_id.clone(),
            revision: 1,
            suppressed: true,
        }]
    );
    let resume_removed = |live: &Settings, state: DeviceState| {
        let mut req = request(&b, live, Some(state));
        req.setting_keys.clear();
        device_b.sync_device(&b.access_token, req, None).unwrap()
    };
    for live in [&Settings::default(), &other_id] {
        let offline_removal = resume_removed(live, suppressed.clone());
        assert!(offline_removal.mailboxes.is_empty() && offline_removal.issues.is_empty());
        assert_eq!(offline_removal.state.mailboxes, suppressed.mailboxes);
    }
    let mut other_servers = restarted.clone();
    other_servers.accounts[0]
        .servers
        .as_mut()
        .unwrap()
        .imap
        .port += 1;
    let mut duplicates = restarted.clone();
    duplicates.accounts.push(other_id.accounts[0].clone());
    for mut unrelated in [other_id, other_servers, duplicates] {
        let denied = resume(&unrelated, Some(reload()));
        assert!(denied.mailboxes.is_empty());
        assert!(
            denied
                .issues
                .iter()
                .any(|issue| matches!(issue, device_sync::SyncIssue::MailboxConflict { .. }))
        );
        assert_eq!(
            adopted.mailboxes[0].apply_to(&mut unrelated),
            Err(SyncError::LocalMailboxConflict)
        );
    }
    assert_ne!(new_account, "a10001");
    assert_ne!(new_account, sync_id);
    assert_eq!(local_b.accounts.len(), 1);
    restore.state.accept_mailbox(MailboxLink {
        sync_id: sync_id.clone(),
        local_id: new_account.clone(),
        revision: 1,
        suppressed: false,
    });
    assert!(restore.state.mailbox_reservations.is_empty());
    let installed = restore.signatures[0]
        .apply_to(&mut local_b)
        .unwrap()
        .unwrap();
    assert_eq!(installed.local_account_id, new_account);
    assert_ne!(local_b.signatures[0].id, signature_id);
    assert_eq!(local_b.signatures[0].html, "<b>From Device A</b>");
    assert_eq!(
        local_b.default_signature(&new_account).unwrap().id,
        local_b.signatures[0].id
    );
    restore.state.accept_signatures(installed);

    let revision = restore.state.settings[0].revision;
    let barrier = Barrier::new(2);
    let competing_writes = std::thread::scope(|scope| {
        let write = |client: &SyncClient, token: &str, value: &str| {
            barrier.wait();
            let operation = SyncOperation::PutSetting {
                setting: device_sync::PortableSetting {
                    key: SettingKey::Theme,
                    value_json: value.into(),
                },
                expected_revision: revision,
            };
            let SyncResult::Write { outcome } = client.run(token.into(), operation).unwrap() else {
                panic!("expected receipt")
            };
            outcome
        };
        let (first_client, first_token) = (&device_a, a.access_token.as_str());
        let (second_client, second_token) = (&device_b, b.access_token.as_str());
        let one = scope.spawn(move || write(first_client, first_token, "\"system\""));
        let two = scope.spawn(move || write(second_client, second_token, "\"light\""));
        [one.join().unwrap(), two.join().unwrap()]
    });
    assert_eq!(
        competing_writes
            .iter()
            .filter(|write| write.applied)
            .count(),
        1
    );
    assert!(
        competing_writes
            .iter()
            .all(|write| write.revision == revision + 1)
    );

    let rotated = PasswordSource(AtomicUsize::new(0), "synthetic-rotated-fixture");
    let mut rotate = request(&a, &local_a, Some(retry.state));
    rotate.mailbox_uploads.push(MailboxUpload {
        expected_revision: 1,
        ..make_upload()
    });
    let result = device_a
        .sync_device(&a.access_token, rotate, Some(&rotated))
        .unwrap();
    assert_eq!(
        result.state.mailboxes[0].revision, 1,
        "wait for native installation"
    );
    assert_eq!(result.mailboxes.len(), 1);
    let updated = &result.mailboxes[0];
    assert_eq!(updated.profile.revision, 2);
    assert_eq!(updated.app_password.for_mail_engine(), rotated.1);
    assert_eq!(updated.apply_to(&mut local_a).unwrap(), "a10001");
    for state in [
        suppressed.clone(),
        device_sync::suppress_device_mailboxes(restore.state.clone(), vec![reserved_id.clone()]),
    ] {
        let later_rotation = resume_removed(&restarted, state);
        assert!(later_rotation.mailboxes.is_empty() && later_rotation.issues.is_empty());
        assert_eq!(later_rotation.state.mailboxes, suppressed.mailboxes);
    }
    let recovered_rotation = resume(&restarted, Some(reload()));
    assert_eq!(recovered_rotation.state.mailbox_reservations[0].revision, 2);
    assert_eq!(
        recovered_rotation.mailboxes[0]
            .app_password
            .for_mail_engine(),
        rotated.1
    );
    assert_eq!(
        recovered_rotation.mailboxes[0]
            .apply_to(&mut restarted)
            .unwrap(),
        reserved_id
    );
    assert_eq!(restarted.accounts.len(), 1);
    let second = device_b
        .sync_device(
            &b.access_token,
            request(&b, &local_b, Some(restore.state.clone())),
            None,
        )
        .unwrap();
    assert_eq!(second.mailboxes[0].local_id.as_ref(), Some(&new_account));
    assert_eq!(
        second.mailboxes[0].app_password.for_mail_engine(),
        rotated.1
    );
    let signed_out = device_b
        .sync_device(
            &b.access_token,
            request(&b, &Settings::default(), Some(restore.state.clone())),
            None,
        )
        .unwrap();
    assert!(signed_out.mailboxes.is_empty());
    let mut remaining = request(&b, &local_b, Some(restore.state));
    let SyncResult::Write { outcome } = device_a
        .run(
            a.access_token,
            SyncOperation::RemoveMailbox {
                sync_id,
                expected_revision: 2,
            },
        )
        .unwrap()
    else {
        panic!("expected receipt")
    };
    assert!(outcome.applied);
    remaining.setting_keys.clear();
    let detached = device_b
        .sync_device(&b.access_token, remaining, None)
        .unwrap();
    assert!(detached.mailboxes.is_empty());
    assert!(detached.state.mailboxes[0].suppressed);
    assert_eq!(local_b.accounts[0].id, new_account);
    let removed_before_ack = resume(&restarted, Some(reload()));
    assert!(removed_before_ack.mailboxes.is_empty());
    assert!(removed_before_ack.state.mailbox_reservations.is_empty());
}

#[test]
#[ignore = "requires disposable loopback Supabase"]
fn workspace_switch_restores_a_b_a_and_recovers_an_interrupted_apply() {
    let endpoint = std::env::var("NIMBRA_DEVICE_SYNC_URL").unwrap();
    let key = std::env::var("NIMBRA_DEVICE_SYNC_PUBLIC_KEY").unwrap();
    let auth_url = std::env::var("NIMBRA_DEVICE_SYNC_AUTH_URL")
        .unwrap_or_else(|_| format!("{endpoint}/auth/v1"));
    loopback(&endpoint);
    loopback(&auth_url);
    let (_, _, a) = session(&auth_url, &key);
    let (_, _, b) = session(&auth_url, &key);
    let client = SyncClient::new(SyncConfig {
        endpoint,
        publishable_key: key,
    })
    .unwrap();

    let mut local = Settings {
        theme: ThemeChoice::Light,
        recent_searches: vec!["private local history".into()],
        accounts: vec![AccountRef {
            id: "abcdef".into(),
            email: "sender@example.net".into(),
            servers: None,
            oauth: None,
        }],
        ..Settings::default()
    };
    local.add_signature("abcdef").unwrap();
    local.signatures[0].html = "signature already on device".into();
    let run = |who: &Session,
               local: &Settings,
               base: Option<&DeviceState>,
               owner: Option<&device_sync::SyncScope>| {
        let mut req = request(who, local, base.cloned());
        req.signature_upload_local_ids.push("abcdef".into());
        client
            .reconcile_device(who.access_token.clone(), req, None, owner.cloned())
            .unwrap()
    };
    fn ack(mut delta: device_sync::DeviceDelta, local: &mut Settings) -> DeviceState {
        assert!(delta.issues.is_empty());
        for change in delta.settings {
            assert!(change.apply_to(local).unwrap());
            delta.state.accept_setting(change.next);
        }
        delta.state
    }
    let cloud = |who: &Session| client.snapshot(&who.access_token).unwrap();
    let assert_theme = |who: &Session, theme, revision| {
        let actual = cloud(who).settings;
        assert_eq!(actual.len(), 1);
        assert_eq!(actual[0].revision, revision);
        assert_eq!(
            actual[0].setting,
            SettingKey::Theme.read_from(&Settings {
                theme,
                ..Settings::default()
            })
        );
    };

    let first = ack(run(&a, &local, None, None), &mut local);
    assert_eq!(local.theme, Settings::default().theme);
    assert!(cloud(&a).settings.is_empty());
    local.theme = ThemeChoice::Dark;
    let a_base = ack(
        run(&a, &local, Some(&first), Some(&first.scope)),
        &mut local,
    );
    assert_theme(&a, ThemeChoice::Dark, 1);

    // Empty B must not absorb A's live theme or a signature already on this device.
    let first_b = ack(run(&b, &local, None, Some(&a_base.scope)), &mut local);
    let empty_b = ack(
        run(&b, &local, Some(&first_b), Some(&first_b.scope)),
        &mut local,
    );
    assert!(cloud(&b).settings.is_empty());
    assert!(cloud(&b).signatures.is_empty());
    local.theme = ThemeChoice::Light;
    let b_base = ack(
        run(&b, &local, Some(&empty_b), Some(&empty_b.scope)),
        &mut local,
    );
    assert_theme(&b, ThemeChoice::Light, 1);

    // Both targets have a saved baseline; stale local values must never become CAS writes.
    let a_back = ack(
        run(&a, &local, Some(&a_base), Some(&b_base.scope)),
        &mut local,
    );
    assert_eq!(local.theme, ThemeChoice::Dark);
    assert_theme(&a, ThemeChoice::Dark, 1);
    let pending = run(&b, &local, Some(&b_base), Some(&a_back.scope));
    assert!(pending.settings[0].apply_to(&mut local).unwrap());
    assert_eq!(local.theme, ThemeChoice::Light);
    // Simulate process loss after saving live fields, before saving baseline/settled.
    // The global restoring slot reads as no settled owner, even when returning to A.
    let recovered = ack(run(&a, &local, Some(&a_back), None), &mut local);
    assert_eq!(local.theme, ThemeChoice::Dark);
    assert_theme(&a, ThemeChoice::Dark, 1);
    // Retrying B with an already applied local value and old bookkeeping is idempotent.
    local.theme = ThemeChoice::Light;
    let retried = ack(run(&b, &local, Some(&b_base), None), &mut local);
    assert_eq!(local.theme, ThemeChoice::Light);
    assert_theme(&b, ThemeChoice::Light, 1);

    let mut other_project = recovered.scope.clone();
    other_project.project = "https://other-project.invalid".into();
    let cross_project = ack(
        run(&a, &local, Some(&recovered), Some(&other_project)),
        &mut local,
    );
    assert_eq!(cross_project.scope, recovered.scope);
    assert_eq!(local.theme, ThemeChoice::Dark);
    assert_theme(&a, ThemeChoice::Dark, 1);
    assert_ne!(retried.scope, recovered.scope);
    assert_eq!(local.recent_searches, vec!["private local history"]);
    assert_eq!(local.signatures[0].html, "signature already on device");

    // A owns a new footer. Switch to B, then edit the local copy. When A returns,
    // the footer changes again during apply. Let preference settlement succeed.
    let footer = local.add_signature("abcdef").unwrap();
    local.signatures.last_mut().unwrap().html = "A footer".into();
    let a_saved = ack(
        run(&a, &local, Some(&cross_project), Some(&cross_project.scope)),
        &mut local,
    );
    let original_remote = cloud(&a).signatures;
    assert_eq!(original_remote[0].bundle.items.len(), 1);
    let b_active = ack(
        run(&b, &local, Some(&b_base), Some(&a_saved.scope)),
        &mut local,
    );
    local
        .signatures
        .iter_mut()
        .find(|s| s.id == footer)
        .unwrap()
        .html = "B footer".into();
    let switch = run(&a, &local, Some(&a_saved), Some(&b_active.scope));
    assert_eq!(switch.signatures.len(), 1);
    local
        .signatures
        .iter_mut()
        .find(|s| s.id == footer)
        .unwrap()
        .html = "local edit during apply".into();
    assert!(switch.signatures[0].apply_to(&mut local).unwrap().is_none());
    let partial = ack(switch, &mut local);
    assert!(partial.signatures.is_empty());
    let mut repair = run(&a, &local, Some(&partial), Some(&partial.scope));
    assert_eq!(repair.signatures.len(), 1);
    let restored = repair.signatures[0].apply_to(&mut local).unwrap().unwrap();
    repair.state.accept_signatures(restored);
    let repaired = ack(repair, &mut local);
    let next = run(&a, &local, Some(&repaired), Some(&repaired.scope));
    assert!(next.issues.is_empty() && next.signatures.is_empty());
    assert_eq!(cloud(&a).signatures, original_remote);
    assert!(
        local
            .signatures
            .iter()
            .any(|s| s.id == footer && s.html == "local edit during apply")
    );
    assert!(
        local
            .signatures
            .iter()
            .any(|s| s.id != footer && s.html == "A footer")
    );
}

#[test]
#[ignore = "requires disposable loopback Supabase"]
fn signature_ownership_survives_exit_on_either_side_of_the_settings_write() {
    let endpoint = std::env::var("NIMBRA_DEVICE_SYNC_URL").unwrap();
    let key = std::env::var("NIMBRA_DEVICE_SYNC_PUBLIC_KEY").unwrap();
    let auth_url = std::env::var("NIMBRA_DEVICE_SYNC_AUTH_URL")
        .unwrap_or_else(|_| format!("{endpoint}/auth/v1"));
    loopback(&endpoint);
    loopback(&auth_url);
    let (_, _, user) = session(&auth_url, &key);
    let client = SyncClient::new(SyncConfig {
        endpoint,
        publishable_key: key,
    })
    .unwrap();
    let account = |id: &str| Settings {
        accounts: vec![AccountRef {
            id: id.into(),
            email: "sender@example.net".into(),
            servers: None,
            oauth: None,
        }],
        ..Settings::default()
    };
    let run = |local: &Settings, base: Option<&DeviceState>, settled: bool| {
        let mut req = request(&user, local, base.cloned());
        req.setting_keys.clear();
        req.signature_upload_local_ids
            .push(local.accounts[0].id.clone());
        let owner = base.filter(|_| settled).map(|s| s.scope.clone());
        let plan = client
            .reconcile_device(user.access_token.clone(), req, None, owner)
            .unwrap();
        assert!(plan.issues.is_empty());
        plan
    };
    let add = |live: &mut Settings, body: &str| {
        let account = live.accounts[0].id.clone();
        let id = live.add_signature(&account).unwrap();
        live.signatures.last_mut().unwrap().html = body.into();
        id
    };
    let journal = |state: DeviceState| {
        device_sync::decode_device_state(device_sync::encode_device_state(state).unwrap()).unwrap()
    };
    let mut writer = account("aaa");
    let empty = run(&writer, None, false).state;
    let edit = add(&mut writer, "old body");
    let delete = add(&mut writer, "to be deleted");
    let writer_base = run(&writer, Some(&empty), true).state;

    let mut device = account("bbb");
    let personal = add(&mut device, "local only");
    let mut first = run(&device, None, false);
    let base = first.signatures[0].apply_to(&mut device).unwrap().unwrap();
    first.state.accept_signatures(base);
    let original = device
        .signatures
        .iter()
        .find(|s| s.html == "old body")
        .unwrap()
        .id
        .clone();
    writer.delete_signature(&delete);
    writer
        .signatures
        .iter_mut()
        .find(|s| s.id == edit)
        .unwrap()
        .html = "new body".into();
    let added = add(&mut writer, "additional");
    let writer_next = run(&writer, Some(&writer_base), true).state;

    let switch = run(&device, Some(&first.state), false);
    let disk = journal(switch.state);
    assert!(disk.signatures.is_empty());
    assert_eq!(disk.signature_restores.len(), 1);
    // Exit after saving the journal, before settings. Preferences may already have settled.
    let preapply = run(&device, Some(&disk), true);
    let mut preapply_live = device.clone();
    preapply.signatures[0]
        .apply_to(&mut preapply_live)
        .unwrap()
        .unwrap();
    assert_eq!(preapply_live.signatures.len(), 3);
    assert_eq!(preapply_live.signature(&original).unwrap().html, "new body");
    assert!(preapply_live.signature(&personal).is_some());
    assert!(
        preapply_live
            .signatures
            .iter()
            .all(|s| s.html != "to be deleted")
    );

    // Exit on the other side of the write. Advance the cloud again while offline.
    let installed = switch.signatures[0].apply_to(&mut device).unwrap().unwrap();
    let installed_new = device
        .signatures
        .iter()
        .find(|s| s.html == "additional")
        .unwrap()
        .id
        .clone();
    assert!(
        installed
            .links
            .iter()
            .any(|l| l.local_id == installed_new && l.managed)
    );
    writer.delete_signature(&edit);
    writer
        .signatures
        .iter_mut()
        .find(|s| s.id == added)
        .unwrap()
        .html = "additional edited".into();
    let written = run(&writer, Some(&writer_next), true).state;
    let retry = run(&device, Some(&disk), false);
    let baseline = retry.signatures[0].apply_to(&mut device).unwrap().unwrap();
    assert_eq!(device.signatures.len(), 2);
    assert!(device.signature(&original).is_none());
    assert_eq!(
        device.signature(&installed_new).unwrap().html,
        "additional edited"
    );
    assert_eq!(device.signature(&personal).unwrap().html, "local only");
    let complete = device_sync::acknowledge_device_signatures(retry.state, baseline);
    assert!(complete.signature_restores.is_empty());
    assert!(run(&device, Some(&complete), true).signatures.is_empty());
    assert_eq!(
        client.snapshot(&user.access_token).unwrap().signatures[0],
        written.signatures[0].remote
    );
}

#[test]
#[ignore = "requires disposable loopback Supabase"]
fn interrupted_preference_conflict_survives_auto_sync_until_explicit_restore() {
    let endpoint = std::env::var("NIMBRA_DEVICE_SYNC_URL").unwrap();
    let auth_url = std::env::var("NIMBRA_DEVICE_SYNC_AUTH_URL")
        .unwrap_or_else(|_| format!("{endpoint}/auth/v1"));
    let key = std::env::var("NIMBRA_DEVICE_SYNC_PUBLIC_KEY").unwrap();
    loopback(&endpoint);
    loopback(&auth_url);
    let (_, _, a) = session(&auth_url, &key);
    let (_, _, b) = session(&auth_url, &key);
    let old_owner = device_sync::SyncScope {
        project: endpoint.clone(),
        user_id: a.user.id,
    };
    let client = SyncClient::new(SyncConfig {
        endpoint,
        publishable_key: key,
    })
    .unwrap();
    let mut local = Settings {
        theme: ThemeChoice::Dark,
        ..Settings::default()
    };
    let saved = SettingKey::Theme.read_from(&Settings {
        theme: ThemeChoice::Light,
        ..Settings::default()
    });
    client
        .run(
            b.access_token.clone(),
            SyncOperation::PutSetting {
                setting: saved.clone(),
                expected_revision: 0,
            },
        )
        .unwrap();
    let prepare = |local: &Settings, state: Option<DeviceState>| {
        let mut req = request(&b, local, state);
        req.setting_keys.push(SettingKey::UndoSend);
        req
    };
    let mut transition = client
        .reconcile_device(
            b.access_token.clone(),
            prepare(&local, None),
            None,
            Some(old_owner),
        )
        .unwrap();
    let scope = transition.state.scope.clone();
    let durable = |state: DeviceState| {
        device_sync::decode_device_state(device_sync::encode_device_state(state).unwrap()).unwrap()
    };
    // Persist the plan, then change the live field while B is being restored.
    let journal = durable(transition.state.clone());
    local.theme = ThemeChoice::System;
    for change in transition.settings {
        if change.apply_to(&mut local).unwrap() {
            transition.state.accept_setting(change.next);
        } else {
            assert_eq!(change.expected.key, SettingKey::Theme);
            transition.state.reject_setting(change.expected.key);
        }
    }
    for (state, owner) in [
        (journal, None),
        (durable(transition.state), Some(scope.clone())),
    ] {
        let mut live = local.clone();
        let mut state = state;
        for previous in [owner, Some(scope.clone())] {
            let retry = client
                .reconcile_device(
                    b.access_token.clone(),
                    prepare(&live, Some(state)),
                    None,
                    previous,
                )
                .unwrap();
            assert!(retry.issues.iter().any(|issue| matches!(issue, device_sync::SyncIssue::SettingConflict { local, .. } if local.key == SettingKey::Theme)));
            assert!(
                !retry
                    .settings
                    .iter()
                    .any(|s| s.expected.key == SettingKey::Theme)
            );
            state = retry.state;
            for change in retry.settings {
                assert!(change.apply_to(&mut live).unwrap());
                state.accept_setting(change.next);
            }
            state = durable(state);
        }
        // A held field does not prevent independent same-profile edits.
        live.undo_send = if live.undo_send == 31 { 32 } else { 31 };
        let other_edit = client
            .reconcile_device(
                b.access_token.clone(),
                prepare(&live, Some(state)),
                None,
                Some(scope.clone()),
            )
            .unwrap();
        assert!(other_edit.settings.is_empty());
        state = other_edit.state;
        let remote = client.snapshot(&b.access_token).unwrap().settings;
        let theme = remote
            .iter()
            .find(|r| r.setting.key == SettingKey::Theme)
            .unwrap();
        assert_eq!(theme.setting, saved);
        assert_eq!(theme.revision, 1);
        assert!(
            remote
                .iter()
                .any(|r| r.setting == SettingKey::UndoSend.read_from(&live))
        );
        assert_eq!(live.theme, ThemeChoice::System);
        assert!(
            state
                .setting_guards
                .iter()
                .any(|g| g.blocked && g.expected.key == SettingKey::Theme)
        );
        let mut resolved = client
            .resolve_workspace_settings(
                b.access_token.clone(),
                prepare(&live, Some(state)),
                Some(scope.clone()),
            )
            .unwrap();
        assert_eq!(resolved.settings.len(), 1);
        let change = resolved.settings.pop().unwrap();
        assert!(change.apply_to(&mut live).unwrap());
        resolved.state.accept_setting(change.next);
        assert!(resolved.state.setting_guards.is_empty());
        assert_eq!(live.theme, ThemeChoice::Light);
        assert_eq!(client.snapshot(&b.access_token).unwrap().settings, remote);
    }
}

#[test]
#[ignore = "requires disposable loopback Supabase, run with --ignored and documented env vars"]
fn lost_first_enrollment_ack_then_offline_removal_survives_remote_rotations() {
    use device_sync::{MailboxConfig, SyncScope, project_mailbox_removals};
    use std::collections::HashMap;

    let endpoint = std::env::var("NIMBRA_DEVICE_SYNC_URL").unwrap();
    let auth_url = std::env::var("NIMBRA_DEVICE_SYNC_AUTH_URL")
        .unwrap_or_else(|_| format!("{endpoint}/auth/v1"));
    let key = std::env::var("NIMBRA_DEVICE_SYNC_PUBLIC_KEY").unwrap();
    loopback(&endpoint);
    loopback(&auth_url);
    let (_, _, user) = session(&auth_url, &key);
    let scope = SyncScope {
        project: endpoint.clone(),
        user_id: user.user.id.clone(),
    };
    let client = SyncClient::new(SyncConfig {
        endpoint,
        publishable_key: key,
    })
    .unwrap();
    let original = "a10001";
    let address = "mail@example.invalid";
    let mut local = Settings::default();
    let account = AccountRef {
        id: original.into(),
        email: address.into(),
        servers: Some(servers::gmail(address)),
        oauth: None,
    };
    let config = MailboxConfig::from_account(&account).unwrap();
    local.accounts.push(account);
    let make_request = |local: &Settings, state| {
        let mut req = request(&user, local, state);
        req.setting_keys.clear();
        req.restore_signatures = false;
        req
    };
    let cloud = new_mailbox_id();
    let mut req = make_request(&local, None);
    req.mailbox_uploads.push(MailboxUpload {
        local_id: original.into(),
        sync_id: cloud.clone(),
        expected_revision: 0,
    });
    let credential = PasswordSource(AtomicUsize::new(0), "fixture-enrollment");
    let committed = client
        .sync_device(&user.access_token, req, Some(&credential))
        .unwrap();
    assert_eq!(credential.0.load(Ordering::SeqCst), 1);
    assert_eq!(committed.state.mailboxes[0].sync_id, cloud);
    drop(committed); // Exit after the cloud write, before the first local link ACK.

    let old_journal = HashMap::from([(original.to_owned(), cloud.clone())]);
    local.accounts.clear(); // Explicit offline removal records this exact ID.
    let mut saved =
        project_mailbox_removals(scope.clone(), None, vec![original.into()], old_journal).unwrap();
    assert!(saved.mailboxes[0].suppressed);
    let replace_id = "b20002";
    for revision in 1..=3 {
        if revision > 1 {
            let SyncResult::Write { outcome } = client
                .run(
                    user.access_token.clone(),
                    SyncOperation::PutAppPasswordMailbox {
                        sync_id: cloud.clone(),
                        expected_revision: revision - 1,
                        config: config.clone(),
                        app_password: AppPassword::new(format!("fixture-rotation-{revision}"))
                            .unwrap(),
                    },
                )
                .unwrap()
            else {
                panic!("expected mailbox write")
            };
            assert!(outcome.applied && outcome.revision == revision);
        }
        if revision == 3 {
            local.accounts.push(AccountRef {
                id: replace_id.into(),
                email: address.into(),
                servers: Some(servers::gmail(address)),
                oauth: None,
            });
        }
        // The journal can be cleaned once this baseline is durable.
        let encoded = device_sync::encode_device_state(saved).unwrap();
        let recovered = device_sync::decode_device_state(encoded).unwrap();
        let planned = client
            .sync_device(
                &user.access_token,
                make_request(&local, Some(recovered)),
                None,
            )
            .unwrap();
        assert!(planned.mailboxes.is_empty() && planned.issues.is_empty());
        assert!(planned.state.mailbox_reservations.is_empty());
        assert_eq!(planned.state.mailboxes.len(), 1);
        let link = &planned.state.mailboxes[0];
        assert!(link.suppressed && link.local_id == original && link.sync_id == cloud);
        saved = planned.state;
    }

    // A genuinely new UUID can enroll the independently re-added same-address mailbox.
    let next_cloud = new_mailbox_id();
    for op in [
        SyncOperation::RemoveMailbox {
            sync_id: cloud.clone(),
            expected_revision: 3,
        },
        SyncOperation::PutAppPasswordMailbox {
            sync_id: next_cloud.clone(),
            expected_revision: 0,
            config,
            app_password: AppPassword::new("fixture-new-enrollment".into()).unwrap(),
        },
    ] {
        assert!(
            matches!(client.run(user.access_token.clone(), op).unwrap(), SyncResult::Write { outcome } if outcome.applied)
        );
    }
    let mut req = make_request(&local, Some(saved));
    req.mailbox_uploads.push(MailboxUpload {
        local_id: replace_id.into(),
        sync_id: next_cloud.clone(),
        expected_revision: 0,
    });
    let retried = client.sync_device(&user.access_token, req, None).unwrap();
    assert!(retried.mailboxes.is_empty() && retried.issues.is_empty());
    assert!(
        retried
            .state
            .mailboxes
            .iter()
            .any(|l| l.local_id == original && l.sync_id == cloud && l.suppressed)
    );
    assert!(
        retried
            .state
            .mailboxes
            .iter()
            .any(|l| l.local_id == replace_id && l.sync_id == next_cloud && !l.suppressed)
    );

    let other = SyncScope {
        user_id: Uuid::new_v4().to_string(),
        ..scope
    };
    assert!(matches!(
        project_mailbox_removals(
            other.clone(),
            Some(retried.state),
            vec![original.into()],
            HashMap::new()
        ),
        Err(SyncError::ScopeMismatch)
    ));
    assert!(
        project_mailbox_removals(other, None, vec![original.into()], HashMap::new())
            .unwrap()
            .mailboxes
            .is_empty()
    );
}
