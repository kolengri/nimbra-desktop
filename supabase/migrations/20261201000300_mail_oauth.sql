-- OAuth grants and tokens are visible only to the backend. The Edge function verifies the
-- caller using Auth and filters every authenticated query by that caller's user_id.
create table public.mail_oauth_accounts (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references auth.users(id) on delete cascade,
  provider text not null check (provider in ('google', 'microsoft')),
  subject_hash text not null,
  email text not null,
  credentials text not null,
  revision uuid not null default gen_random_uuid(),
  refresh_until timestamptz,
  unique (user_id, provider, subject_hash)
);

create table public.mail_oauth_grants (
  state_hash text primary key,
  user_id uuid not null references auth.users(id) on delete cascade,
  provider text not null check (provider in ('google', 'microsoft')),
  proof_hash text not null,
  verifier text not null,
  receipt_hash text unique,
  result text,
  expires_at timestamptz not null,
  check ((receipt_hash is null) = (result is null))
);
create index mail_oauth_grants_owner_expiry on public.mail_oauth_grants (user_id, expires_at);

alter table public.mail_oauth_accounts enable row level security;
alter table public.mail_oauth_grants enable row level security;
revoke all on public.mail_oauth_accounts, public.mail_oauth_grants from public, anon, authenticated;
grant select, insert, update, delete on public.mail_oauth_accounts, public.mail_oauth_grants to service_role;

create function public.mail_oauth_start(
  caller uuid, provider_name text, state_digest text, proof_digest text, verifier_cipher text
) returns boolean language plpgsql security invoker set search_path = '' as $$
begin
  perform pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended(caller::text, 931));
  delete from public.mail_oauth_grants where user_id = caller and expires_at <= now();
  if (select count(*) from public.mail_oauth_grants where user_id = caller) >= 8 then
    return false;
  end if;
  insert into public.mail_oauth_grants (state_hash, user_id, provider, proof_hash, verifier, expires_at)
  values (state_digest, caller, provider_name, proof_digest, verifier_cipher, now() + interval '10 minutes');
  return true;
end;
$$;
revoke all on function public.mail_oauth_start(uuid, text, text, text, text) from public, anon, authenticated;
grant execute on function public.mail_oauth_start(uuid, text, text, text, text) to service_role;
