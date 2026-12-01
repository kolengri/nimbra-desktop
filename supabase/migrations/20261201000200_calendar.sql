begin;

create table public.calendar_accounts (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references auth.users(id) on delete cascade,
  provider text not null check (provider in ('google', 'microsoft', 'caldav')),
  subject_hash text not null,
  label text not null,
  credentials text not null,
  expires_at timestamptz,
  refresh_nonce uuid,
  refresh_until timestamptz,
  unique (user_id, provider, subject_hash),
  check ((provider = 'caldav') = (expires_at is null)),
  check ((refresh_nonce is null) = (refresh_until is null))
);

create table public.calendar_grants (
  state_hash text primary key,
  user_id uuid not null references auth.users(id) on delete cascade,
  provider text not null check (provider in ('google', 'microsoft')),
  proof_hash text not null,
  verifier text not null,
  expires_at timestamptz not null,
  receipt_hash text unique,
  result text,
  check ((receipt_hash is null) = (result is null))
);

create index calendar_grants_owner_expiry on public.calendar_grants (user_id, expires_at);

alter table public.calendar_accounts enable row level security;
alter table public.calendar_grants enable row level security;
revoke all on public.calendar_accounts, public.calendar_grants from public, anon, authenticated;
grant select, insert, update, delete on public.calendar_accounts, public.calendar_grants to service_role;

commit;
