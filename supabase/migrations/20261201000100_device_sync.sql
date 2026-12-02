begin;

create schema if not exists vault;
create extension if not exists supabase_vault with schema vault;
revoke all on schema vault from public, anon, authenticated;
revoke all on vault.secrets, vault.decrypted_secrets from public, anon, authenticated;
revoke execute on function vault.create_secret(text, text, text, uuid),
  vault.update_secret(uuid, text, text, text, uuid) from public, anon, authenticated;

create schema device_sync_private;
revoke all on schema device_sync_private from public, anon, authenticated;

create table device_sync_private.preferences (
  user_id uuid not null references auth.users(id) on delete cascade,
  key text not null,
  value jsonb not null,
  revision bigint not null check (revision > 0),
  operation uuid not null,
  primary key (user_id, key)
);

create table device_sync_private.mailboxes (
  user_id uuid not null references auth.users(id) on delete cascade,
  id uuid not null,
  config jsonb,
  secret_id uuid unique references vault.secrets(id),
  revision bigint not null check (revision > 0),
  operation uuid not null,
  primary key (user_id, id),
  check ((config is null) = (secret_id is null))
);

create unique index device_sync_active_mailbox_email
  on device_sync_private.mailboxes (user_id, lower((config->>'email') collate "C"))
  where config is not null;

alter table device_sync_private.preferences enable row level security;
alter table device_sync_private.mailboxes enable row level security;
revoke all on device_sync_private.preferences, device_sync_private.mailboxes
  from public, anon, authenticated;

create function device_sync_private.caller() returns uuid
language plpgsql stable set search_path = ''
as $$
declare
  caller_id uuid := auth.uid();
begin
  if caller_id is null or auth.role() is distinct from 'authenticated' then
    raise insufficient_privilege using message = 'A signed-in device sync user is required.';
  end if;
  return caller_id;
end;
$$;

create function device_sync_private.valid_address(address text) returns boolean
language sql immutable set search_path = ''
as $$
  select octet_length(address) between 3 and 320
    and address ~ '^[^@[:space:][:cntrl:]]+@[^@[:space:][:cntrl:]]+$'
$$;

create function device_sync_private.valid_server(server jsonb) returns boolean
language sql immutable set search_path = ''
as $$
  select case when jsonb_typeof(server) = 'object'
    and server->>'port' ~ '^[0-9]{1,5}$'
  then server - array['host', 'port', 'security'] = '{}'::jsonb
    and jsonb_typeof(server->'host') = 'string'
    and octet_length(server->>'host') between 1 and 253
    and server->>'host' ~ '^[a-zA-Z0-9:.\-]+$'
    and jsonb_typeof(server->'port') = 'number'
    and (server->>'port')::integer between 1 and 65535
    and server->>'security' in ('tls', 'starttls')
  else false end
$$;

create function device_sync_private.write_result(applied boolean, revision bigint) returns jsonb
language sql immutable set search_path = ''
as $$
  select jsonb_build_object('applied', applied, 'revision', coalesce(revision, 0))
$$;

create function device_sync_private.put_preference(
  caller_id uuid, p_key text, p_value jsonb, p_expected bigint, p_operation uuid
) returns jsonb
language plpgsql set search_path = ''
as $$
declare
  updated bigint;
  current_row device_sync_private.preferences%rowtype;
begin
  if p_expected is null or p_expected < 0 or p_expected = 9223372036854775807
    or p_operation is null then
    raise invalid_parameter_value using message = 'Invalid setting revision.';
  end if;

  if p_expected = 0 then
    insert into device_sync_private.preferences (user_id, key, value, revision, operation)
      values (caller_id, p_key, p_value, 1, p_operation)
      on conflict (user_id, key) do nothing
      returning revision into updated;
  else
    update device_sync_private.preferences set
      value = p_value, revision = revision + 1, operation = p_operation
      where user_id = caller_id and key = p_key and revision = p_expected
        and operation <> p_operation
      returning revision into updated;
  end if;

  if updated is not null then
    return device_sync_private.write_result(true, updated);
  end if;

  select * into current_row from device_sync_private.preferences
    where user_id = caller_id and key = p_key;
  return device_sync_private.write_result(
    coalesce(current_row.operation = p_operation and current_row.revision = p_expected + 1
      and current_row.value = p_value, false), current_row.revision
  );
end;
$$;

-- Cleanup both a rotated credential and credentials removed by the auth.users cascade.
create function device_sync_private.delete_old_secret() returns trigger
language plpgsql security definer set search_path = ''
as $$
begin
  if old.secret_id is not null then
    delete from vault.secrets where id = old.secret_id;
  end if;
  return null;
end;
$$;

create trigger device_sync_delete_secret after delete on device_sync_private.mailboxes
  for each row execute function device_sync_private.delete_old_secret();

create trigger device_sync_replace_secret after update of secret_id on device_sync_private.mailboxes
  for each row when (old.secret_id is distinct from new.secret_id)
  execute function device_sync_private.delete_old_secret();

create function public.device_sync_snapshot() returns jsonb
language plpgsql stable security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
begin
  return jsonb_build_object(
    'user_id', caller_id,
    'settings', coalesce((
      select jsonb_agg(jsonb_build_object('key', key, 'value', value, 'revision', revision) order by key)
      from device_sync_private.preferences where user_id = caller_id and key not like 'signature:%'
    ), '[]'::jsonb),
    'signatures', coalesce((
      select jsonb_agg(jsonb_build_object(
        'address', substring(key, 11), 'bundle', value, 'revision', revision
      ) order by key)
      from device_sync_private.preferences where user_id = caller_id and key like 'signature:%'
    ), '[]'::jsonb),
    'mailboxes', coalesce((
      select jsonb_agg(jsonb_build_object('sync_id', id, 'config', config, 'revision', revision) order by id)
      from device_sync_private.mailboxes where user_id = caller_id
    ), '[]'::jsonb)
  );
end;
$$;

create function public.device_sync_put_setting(
  p_key text, p_value jsonb, p_expected bigint, p_operation uuid
) returns jsonb
language plpgsql security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
  valid boolean;
begin
  valid := case p_key
    when 'theme' then p_value in ('"system"'::jsonb, '"light"'::jsonb, '"dark"'::jsonb)
    when 'mark_read' then p_value in ('"open"'::jsonb, '"delay"'::jsonb, '"never"'::jsonb)
    when 'reader_text' then p_value in ('"small"'::jsonb, '"default"'::jsonb, '"large"'::jsonb, '"extralarge"'::jsonb)
    when 'undo_send' then jsonb_typeof(p_value) = 'number' and p_value::text ~ '^([0-9]|[1-5][0-9]|60)$'
    else p_key in ('original_view', 'load_images', 'dark_emails', 'newest_first', 'subject_own_line', 'quote_replies')
      and jsonb_typeof(p_value) = 'boolean'
  end;
  if valid is not true then
    raise invalid_parameter_value using message = 'Invalid portable setting.';
  end if;
  return device_sync_private.put_preference(caller_id, p_key, p_value, p_expected, p_operation);
end;
$$;

create function public.device_sync_put_signatures(
  p_address text, p_bundle jsonb, p_expected bigint, p_operation uuid
) returns jsonb
language plpgsql security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
  item jsonb;
  ids text[] := array[]::text[];
begin
  if device_sync_private.valid_address(p_address) is not true
    or p_address <> lower(p_address collate "C")
    or jsonb_typeof(p_bundle) is distinct from 'object'
    or p_bundle - array['items', 'default_id'] <> '{}'::jsonb
    or jsonb_typeof(p_bundle->'items') is distinct from 'array'
    or coalesce(jsonb_typeof(p_bundle->'default_id'), '') not in ('string', 'null') then
    raise invalid_parameter_value using message = 'Invalid signature set.';
  end if;
  if jsonb_array_length(p_bundle->'items') > 20 or octet_length(p_bundle::text) > 262144 then
    raise invalid_parameter_value using message = 'The signature set is too large.';
  end if;

  for item in select value from jsonb_array_elements(p_bundle->'items') loop
    if jsonb_typeof(item) is distinct from 'object' then
      raise invalid_parameter_value using message = 'Invalid signature.';
    end if;
    if item - array['id', 'name', 'html'] <> '{}'::jsonb
      or (item->>'id' ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$') is not true
      or item->>'id' = any(ids)
      or jsonb_typeof(item->'name') is distinct from 'string'
      or octet_length(item->>'name') > 256
      or jsonb_typeof(item->'html') is distinct from 'string'
      or octet_length(item->>'html') > 32768 then
      raise invalid_parameter_value using message = 'Invalid signature.';
    end if;
    ids := array_append(ids, item->>'id');
  end loop;

  if p_bundle->>'default_id' is not null and not (p_bundle->>'default_id' = any(ids)) then
    raise invalid_parameter_value using message = 'Invalid default signature.';
  end if;
  return device_sync_private.put_preference(
    caller_id, 'signature:' || p_address, p_bundle, p_expected, p_operation
  );
end;
$$;

create function public.device_sync_put_mailbox(
  p_id uuid, p_expected bigint, p_operation uuid, p_config jsonb, p_app_password text
) returns jsonb
language plpgsql security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
  current_row device_sync_private.mailboxes%rowtype;
  fresh_secret uuid;
begin
  if p_id is null or p_operation is null or p_expected is null
    or p_expected < 0 or p_expected = 9223372036854775807
    or jsonb_typeof(p_config) is distinct from 'object'
    or octet_length(p_app_password) not between 1 and 4096
    or p_app_password is null or p_app_password ~ '^[[:space:]]*$|[[:cntrl:]]' then
    raise invalid_parameter_value using message = 'Invalid mailbox enrollment.';
  end if;
  if p_config - array['email', 'username', 'imap', 'smtp'] <> '{}'::jsonb
    or jsonb_typeof(p_config->'email') is distinct from 'string'
    or device_sync_private.valid_address(p_config->>'email') is not true
    or jsonb_typeof(p_config->'username') is distinct from 'string'
    or octet_length(p_config->>'username') not between 1 and 512
    or p_config->>'username' ~ '^[[:space:]]*$|[[:cntrl:]]'
    or device_sync_private.valid_server(p_config->'imap') is not true
    or device_sync_private.valid_server(p_config->'smtp') is not true then
    raise invalid_parameter_value using message = 'Invalid mailbox server settings.';
  end if;

  -- Serialize identity checks and Vault changes for this owner only.
  perform pg_advisory_xact_lock(hashtextextended(caller_id::text, 810574));
  select * into current_row from device_sync_private.mailboxes
    where user_id = caller_id and id = p_id for update;

  if current_row.operation = p_operation and current_row.revision = p_expected + 1
    and current_row.config = p_config then
    return device_sync_private.write_result(true, current_row.revision);
  end if;
  if coalesce(current_row.revision, 0) <> p_expected
    or current_row.revision is not null and current_row.config is null then
    return device_sync_private.write_result(false, current_row.revision);
  end if;
  if current_row.config is not null and current_row.config <> p_config then
    raise sqlstate 'NS002' using message = 'Re-enroll to change the mailbox server settings.';
  end if;
  if exists (
    select 1 from device_sync_private.mailboxes
    where user_id = caller_id and id <> p_id and config is not null
      and lower((config->>'email') collate "C") = lower((p_config->>'email') collate "C")
  ) then
    raise sqlstate 'NS001' using message = 'This address is already enrolled.';
  end if;

  -- Vault versions that insert and then encrypt must only insert a non-secret value.
  -- update_secret encrypts the credential before writing the new table value.
  fresh_secret := vault.create_secret('uninitialized');
  perform vault.update_secret(fresh_secret, p_app_password);

  if current_row.revision is null then
    insert into device_sync_private.mailboxes (user_id, id, config, secret_id, revision, operation)
      values (caller_id, p_id, p_config, fresh_secret, 1, p_operation);
  else
    update device_sync_private.mailboxes set
      secret_id = fresh_secret, revision = p_expected + 1, operation = p_operation
      where user_id = caller_id and id = p_id;
  end if;
  return device_sync_private.write_result(true, p_expected + 1);
end;
$$;

create function public.device_sync_remove_mailbox(
  p_id uuid, p_expected bigint, p_operation uuid
) returns jsonb
language plpgsql security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
  current_row device_sync_private.mailboxes%rowtype;
begin
  if p_id is null or p_operation is null or p_expected is null
    or p_expected <= 0 or p_expected = 9223372036854775807 then
    raise invalid_parameter_value using message = 'Invalid mailbox removal.';
  end if;
  perform pg_advisory_xact_lock(hashtextextended(caller_id::text, 810574));
  select * into current_row from device_sync_private.mailboxes
    where user_id = caller_id and id = p_id for update;

  if current_row.operation = p_operation and current_row.revision = p_expected + 1
    and current_row.config is null then
    return device_sync_private.write_result(true, current_row.revision);
  end if;
  if current_row.revision is distinct from p_expected or current_row.config is null then
    return device_sync_private.write_result(false, current_row.revision);
  end if;

  update device_sync_private.mailboxes set
    config = null, secret_id = null, revision = p_expected + 1, operation = p_operation
    where user_id = caller_id and id = p_id;
  return device_sync_private.write_result(true, p_expected + 1);
end;
$$;

create function public.device_sync_mailbox_credential(p_id uuid, p_expected bigint) returns jsonb
language plpgsql stable security definer set search_path = ''
as $$
declare
  caller_id uuid := device_sync_private.caller();
  result jsonb;
begin
  select jsonb_build_object(
    'user_id', caller_id,
    'profile', jsonb_build_object('sync_id', mailbox.id, 'revision', mailbox.revision, 'config', mailbox.config),
    'app_password', secret.decrypted_secret
  ) into result
    from device_sync_private.mailboxes as mailbox
    join vault.decrypted_secrets as secret on secret.id = mailbox.secret_id
    where mailbox.user_id = caller_id and mailbox.id = p_id and mailbox.revision = p_expected;

  if result is not null then
    return result;
  end if;
  if exists (
    select 1 from device_sync_private.mailboxes
    where user_id = caller_id and id = p_id and config is not null
  ) then
    raise sqlstate 'NS003' using message = 'The mailbox enrollment changed.';
  end if;
  raise sqlstate 'NS004' using message = 'The mailbox credential is unavailable.';
end;
$$;

revoke all on all functions in schema device_sync_private from public, anon, authenticated;

revoke all on function public.device_sync_snapshot(),
  public.device_sync_put_setting(text, jsonb, bigint, uuid),
  public.device_sync_put_signatures(text, jsonb, bigint, uuid),
  public.device_sync_put_mailbox(uuid, bigint, uuid, jsonb, text),
  public.device_sync_remove_mailbox(uuid, bigint, uuid),
  public.device_sync_mailbox_credential(uuid, bigint)
  from public, anon, authenticated, service_role;
grant execute on function public.device_sync_snapshot(),
  public.device_sync_put_setting(text, jsonb, bigint, uuid),
  public.device_sync_put_signatures(text, jsonb, bigint, uuid),
  public.device_sync_put_mailbox(uuid, bigint, uuid, jsonb, text),
  public.device_sync_remove_mailbox(uuid, bigint, uuid),
  public.device_sync_mailbox_credential(uuid, bigint)
  to authenticated;

commit;
