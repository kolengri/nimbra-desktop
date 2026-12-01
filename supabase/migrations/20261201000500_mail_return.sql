-- Record a constrained return target with the one-time authorization grant.
alter table public.mail_oauth_grants add column return_port integer
  check (return_port = 0 or return_port between 1024 and 65535);

drop function public.mail_oauth_start(uuid, text, text, text, text);
create function public.mail_oauth_start(
  caller uuid, provider_name text, state_digest text, proof_digest text, verifier_cipher text,
  requested_return_port integer default null
) returns boolean language plpgsql security invoker set search_path = '' as $$
begin
  perform pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended(caller::text, 931));
  delete from public.mail_oauth_grants where user_id = caller and expires_at <= now();
  if (select count(*) from public.mail_oauth_grants where user_id = caller) >= 8 then
    return false;
  end if;
  insert into public.mail_oauth_grants (state_hash, user_id, provider, proof_hash, verifier, expires_at, return_port)
  values (state_digest, caller, provider_name, proof_digest, verifier_cipher, now() + interval '10 minutes', requested_return_port);
  return true;
end;
$$;
revoke all on function public.mail_oauth_start(uuid, text, text, text, text, integer) from public, anon, authenticated;
grant execute on function public.mail_oauth_start(uuid, text, text, text, text, integer) to service_role;

-- Auth access JWTs can outlive sign-out. Only the server can check session existence.
create function public.mail_oauth_session_active(caller uuid, auth_session uuid)
returns boolean language sql stable security definer set search_path = '' as $$
  select exists (select 1 from auth.sessions s where s.id = auth_session and s.user_id = caller);
$$;
revoke all on function public.mail_oauth_session_active(uuid, uuid) from public, anon, authenticated;
grant execute on function public.mail_oauth_session_active(uuid, uuid) to service_role;

-- This row lock orders an accepted link against deletion of the verified Auth session.
-- An OAuth provider exchange which completes after logout cannot create a fresh link.
create function public.mail_oauth_finish(
  caller uuid, auth_session uuid, bearer_expires_at bigint, provider_name text,
  subject_digest text, mailbox_email text, credentials_cipher text
) returns jsonb language plpgsql security definer set search_path = '' as $$
declare
  linked jsonb;
begin
  perform 1 from auth.sessions s where s.id = auth_session and s.user_id = caller for key share;
  if not found or bearer_expires_at <= extract(epoch from clock_timestamp()) then
    return null;
  end if;
  insert into public.mail_oauth_accounts (user_id, provider, subject_hash, email, credentials)
  values (caller, provider_name, subject_digest, mailbox_email, credentials_cipher)
  on conflict (user_id, provider, subject_hash) do update
    set email = excluded.email, credentials = excluded.credentials,
        revision = gen_random_uuid(), refresh_until = null
  returning jsonb_build_object('id', id, 'provider', provider, 'email', email) into linked;
  return linked;
end;
$$;
revoke all on function public.mail_oauth_finish(uuid, uuid, bigint, text, text, text, text) from public, anon, authenticated;
grant execute on function public.mail_oauth_finish(uuid, uuid, bigint, text, text, text, text) to service_role;
