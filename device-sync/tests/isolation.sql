-- Local Supabase only. All synthetic auth rows and writes roll back.
begin;

insert into auth.users (id, email) values
  ('f0000000-0000-4000-8000-000000000001', 'device-sync-fixture-a@example.invalid'),
  ('f0000000-0000-4000-8000-000000000002', 'device-sync-fixture-b@example.invalid');

set local role anon;
do $$
begin
  begin
    perform public.device_sync_snapshot();
    raise exception 'anonymous RPC succeeded';
  exception when insufficient_privilege then null;
  end;
end;
$$;
reset role;

set local role authenticated;
do $$
declare
  user_a uuid := 'f0000000-0000-4000-8000-000000000001';
  user_b uuid := 'f0000000-0000-4000-8000-000000000002';
  mailbox_id uuid := gen_random_uuid();
  enrollment uuid := gen_random_uuid();
  rotation uuid := gen_random_uuid();
  removal uuid := gen_random_uuid();
  setting_operation uuid := gen_random_uuid();
  config jsonb := '{
    "email":"fixture@example.invalid","username":"fixture",
    "imap":{"host":"imap.example.invalid","port":993,"security":"tls"},
    "smtp":{"host":"smtp.example.invalid","port":587,"security":"starttls"}
  }';
  a_password text := 'device-sync-a-fixture-only';
  b_password text := 'device-sync-b-fixture-only';
  rotated_password text := 'device-sync-rotated-fixture-only';
  result jsonb;
begin
  perform set_config('request.jwt.claims', jsonb_build_object('role', 'authenticated', 'sub', user_a)::text, true);
  if public.device_sync_snapshot()->>'user_id' <> user_a::text then
    raise exception 'incorrect caller';
  end if;
  result := public.device_sync_put_setting('theme', '"dark"', 0, setting_operation);
  if result <> '{"applied":true,"revision":1}'::jsonb then raise exception 'initial CAS failed'; end if;
  if public.device_sync_put_setting('theme', '"dark"', 0, setting_operation) <> result then
    raise exception 'setting write was not idempotent';
  end if;
  if public.device_sync_put_setting('theme', '"light"', 0, gen_random_uuid()) <> '{"applied":false,"revision":1}'::jsonb then
    raise exception 'stale setting write succeeded';
  end if;
  if public.device_sync_put_signatures(
    'fixture@example.invalid', '{"items":[],"default_id":null}', 0, gen_random_uuid()
  ) <> '{"applied":true,"revision":1}'::jsonb then
    raise exception 'signature CAS failed';
  end if;

  result := public.device_sync_put_mailbox(mailbox_id, 0, enrollment, config, a_password);
  if result <> '{"applied":true,"revision":1}'::jsonb then raise exception 'enrollment failed'; end if;
  if public.device_sync_put_mailbox(mailbox_id, 0, enrollment, config, a_password) <> result then
    raise exception 'enrollment retry changed revision';
  end if;
  if public.device_sync_put_mailbox(mailbox_id, 0, gen_random_uuid(), config, 'stale') <> '{"applied":false,"revision":1}'::jsonb then
    raise exception 'stale enrollment succeeded';
  end if;
  if (public.device_sync_snapshot())::text like '%' || a_password || '%' then
    raise exception 'snapshot disclosed credential';
  end if;
  if public.device_sync_mailbox_credential(mailbox_id, 1)->>'app_password' <> a_password then
    raise exception 'owner credential mismatch';
  end if;
  begin
    perform count(*) from vault.decrypted_secrets;
    raise exception 'authenticated role accessed Vault directly';
  exception when insufficient_privilege then null;
  end;
  begin
    perform count(*) from device_sync_private.mailboxes;
    raise exception 'authenticated role accessed private rows directly';
  exception when insufficient_privilege then null;
  end;

  perform set_config('request.jwt.claims', jsonb_build_object('role', 'authenticated', 'sub', user_b)::text, true);
  result := public.device_sync_snapshot();
  if result <> jsonb_build_object('user_id', user_b, 'settings', '[]'::jsonb,
    'mailboxes', '[]'::jsonb, 'signatures', '[]'::jsonb) then
    raise exception 'another user saw private metadata';
  end if;
  begin
    perform public.device_sync_mailbox_credential(mailbox_id, 1);
    raise exception 'another user read the credential';
  exception when sqlstate 'NS004' then null;
  end;
  if public.device_sync_remove_mailbox(mailbox_id, 1, gen_random_uuid()) <> '{"applied":false,"revision":0}'::jsonb then
    raise exception 'another user touched the enrollment';
  end if;
  if public.device_sync_put_mailbox(mailbox_id, 0, gen_random_uuid(), config, b_password) <> '{"applied":true,"revision":1}'::jsonb then
    raise exception 'cloud ID could not be reused across users';
  end if;

  perform set_config('request.jwt.claims', jsonb_build_object('role', 'authenticated', 'sub', user_a)::text, true);
  result := public.device_sync_put_mailbox(mailbox_id, 1, rotation, config, rotated_password);
  if result <> '{"applied":true,"revision":2}'::jsonb then raise exception 'rotation failed'; end if;
  if public.device_sync_put_mailbox(mailbox_id, 1, rotation, config, rotated_password) <> result then
    raise exception 'rotation retry changed revision';
  end if;
  if public.device_sync_put_mailbox(mailbox_id, 1, gen_random_uuid(), config, 'stale') <> '{"applied":false,"revision":2}'::jsonb then
    raise exception 'stale rotation succeeded';
  end if;
  begin
    perform public.device_sync_mailbox_credential(mailbox_id, 1);
    raise exception 'stale fetch succeeded';
  exception when sqlstate 'NS003' then null;
  end;
  if public.device_sync_mailbox_credential(mailbox_id, 2)->>'app_password' <> rotated_password then
    raise exception 'rotated credential mismatch';
  end if;
  if public.device_sync_remove_mailbox(mailbox_id, 1, removal) <> '{"applied":false,"revision":2}'::jsonb then
    raise exception 'stale deletion succeeded';
  end if;
  result := public.device_sync_remove_mailbox(mailbox_id, 2, removal);
  if result <> '{"applied":true,"revision":3}'::jsonb or public.device_sync_remove_mailbox(mailbox_id, 2, removal) <> result then
    raise exception 'deletion or deletion retry failed';
  end if;
  if public.device_sync_snapshot()->'mailboxes'->0->'config' is distinct from 'null'::jsonb then
    raise exception 'tombstone retained the mailbox profile';
  end if;
  if public.device_sync_put_mailbox(mailbox_id, 3, gen_random_uuid(), config, a_password) <> '{"applied":false,"revision":3}'::jsonb then
    raise exception 'tombstone was resurrected';
  end if;
  begin
    perform public.device_sync_mailbox_credential(mailbox_id, 3);
    raise exception 'deleted credential was accessible';
  exception when sqlstate 'NS004' then null;
  end;

  perform set_config('request.jwt.claims', jsonb_build_object('role', 'authenticated', 'sub', user_b)::text, true);
  if public.device_sync_mailbox_credential(mailbox_id, 1)->>'app_password' <> b_password then
    raise exception 'other user credential changed';
  end if;
end;
$$;
reset role;

do $$
begin
  if exists (select from vault.decrypted_secrets where decrypted_secret in (
    'device-sync-a-fixture-only', 'device-sync-rotated-fixture-only'
  )) then
    raise exception 'rotation or deletion left an orphaned Vault credential';
  end if;
  if not exists (select from vault.decrypted_secrets where decrypted_secret = 'device-sync-b-fixture-only') then
    raise exception 'other user Vault credential is missing';
  end if;
  delete from auth.users where id = 'f0000000-0000-4000-8000-000000000002';
  if exists (select from vault.decrypted_secrets where decrypted_secret = 'device-sync-b-fixture-only') then
    raise exception 'auth deletion left an orphaned Vault credential';
  end if;
end;
$$;

rollback;
