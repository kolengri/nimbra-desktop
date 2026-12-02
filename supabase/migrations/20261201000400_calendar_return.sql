begin;

alter table public.calendar_grants
  add column return_port integer
  constraint calendar_grants_valid_return_port
  check (return_port = 0 or return_port between 1024 and 65535);

commit;
