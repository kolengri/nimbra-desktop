import { createClient } from "npm:@supabase/supabase-js@2.120.0";
import { CalendarError, type OAuthName, type ProviderName } from "./core.ts";
import { makeSecrets, type Secrets } from "./secrets.ts";

export interface OAuthCredentials {
  access: string;
  refresh: string;
}
export interface DavCredentials {
  url: string;
  username: string;
  password: string;
}

export type Account = {
  id: string;
  user_id: string;
  provider: ProviderName;
  subject_hash: string;
  label: string;
  credentials: string;
  expires_at: string | null;
  refresh_nonce: string | null;
  refresh_until: string | null;
};
export const accountFields = "id,provider,label";
export type PublicAccount = Pick<Account, "id" | "provider" | "label">;
export type Grant = {
  state_hash: string;
  user_id: string;
  provider: OAuthName;
  proof_hash: string;
  verifier: string;
  return_port: number | null;
  expires_at: string;
  receipt_hash: string | null;
  result: string | null;
};

type Row<T, Generated extends keyof T> = {
  Row: T;
  Insert: Omit<T, Generated> & Partial<Pick<T, Generated>>;
  Update: Partial<T>;
  Relationships: [];
};
type Database = {
  public: {
    Tables: {
      calendar_accounts: Row<Account, "id" | "refresh_nonce" | "refresh_until">;
      calendar_grants: Row<Grant, "receipt_hash" | "result">;
    };
    Views: Record<never, never>;
    Functions: Record<never, never>;
  };
};

export function env(name: string): string {
  const value = Deno.env.get(name);
  if (!value) throw new Error(`Missing ${name}.`);
  return value;
}

function credentialsBinding(
  account: Pick<Account, "user_id" | "provider" | "subject_hash">,
): string {
  return JSON.stringify([
    "account",
    account.user_id,
    account.provider,
    account.subject_hash,
  ]);
}

export type Store = Awaited<ReturnType<typeof openStore>>;
export async function openStore() {
  const url = env("SUPABASE_URL");
  const secret = Deno.env.get("SUPABASE_SERVICE_ROLE_KEY") ??
    JSON.parse(env("SUPABASE_SECRET_KEYS")).default;
  const publishable = Deno.env.get("SUPABASE_ANON_KEY") ??
    JSON.parse(env("SUPABASE_PUBLISHABLE_KEYS")).default;
  const fetchWithoutRedirects: typeof fetch = (input, init) =>
    fetch(input, { ...init, redirect: "error" });
  return {
    db: createClient<Database>(url, secret, {
      global: { fetch: fetchWithoutRedirects },
      auth: {
        persistSession: false,
        autoRefreshToken: false,
        detectSessionInUrl: false,
      },
    }),
    auth: createClient(url, publishable, {
      global: { fetch: fetchWithoutRedirects },
      auth: {
        persistSession: false,
        autoRefreshToken: false,
        detectSessionInUrl: false,
      },
    }).auth,
    secrets: await makeSecrets(env("CALENDAR_ENCRYPTION_KEY")),
  };
}

export function stored<T>(response: { data: T; error: unknown }): T {
  if (response.error) throw new Error("Calendar storage request failed.");
  return response.data;
}

export async function owner(store: Store, req: Request): Promise<string> {
  const match = /^Bearer ([^\s]+)$/i.exec(
    req.headers.get("authorization") ?? "",
  );
  if (!match) {
    throw new CalendarError(
      401,
      "unauthenticated",
      "Sign in to open your calendars.",
    );
  }
  const { data: { user }, error } = await store.auth.getUser(match[1]);
  if (error || !user) {
    throw new CalendarError(
      401,
      "unauthenticated",
      "Sign in to open your calendars.",
    );
  }
  return user.id;
}

export async function getAccount(
  store: Store,
  user: string,
  id: string,
): Promise<Account> {
  const account = stored(
    await store.db.from("calendar_accounts").select("*").eq("user_id", user).eq(
      "id",
      id,
    ).maybeSingle(),
  );
  if (!account) {
    throw new CalendarError(
      404,
      "not_found",
      "Calendar account was not found.",
    );
  }
  return account;
}

export function openCredentials<T>(
  secrets: Secrets,
  account: Account,
): Promise<T> {
  return secrets.open<T>(account.credentials, credentialsBinding(account));
}

export function sealCredentials(
  secrets: Secrets,
  account: Pick<Account, "user_id" | "provider" | "subject_hash">,
  value: unknown,
) {
  return secrets.seal(value, credentialsBinding(account));
}

export async function saveAccount(
  store: Store,
  user: string,
  provider: ProviderName,
  subjectHash: string,
  label: string,
  credentials: OAuthCredentials | DavCredentials,
  expiresAt: string | null,
) {
  const identity = { user_id: user, provider, subject_hash: subjectHash };
  return stored(
    await store.db.from("calendar_accounts").upsert({
      ...identity,
      label: label.slice(0, 255),
      credentials: await sealCredentials(store.secrets, identity, credentials),
      expires_at: expiresAt,
      refresh_nonce: null,
      refresh_until: null,
    }, { onConflict: "user_id,provider,subject_hash" }).select(accountFields)
      .single(),
  );
}
