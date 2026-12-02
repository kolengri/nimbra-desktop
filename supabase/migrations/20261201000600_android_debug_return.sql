begin;

-- A grant remembers which installed Android build started authorization.
-- Zero is the release app, -1 the debug app, and positive ports are desktop loopback.
alter table public.calendar_grants
  drop constraint calendar_grants_valid_return_port,
  add constraint calendar_grants_valid_return_port
    check (return_port in (-1, 0) or return_port between 1024 and 65535);

alter table public.mail_oauth_grants
  drop constraint mail_oauth_grants_return_port_check,
  add constraint mail_oauth_grants_return_port_check
    check (return_port in (-1, 0) or return_port between 1024 and 65535);

commit;
