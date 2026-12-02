import { createClient } from "npm:@supabase/supabase-js@2.120.0";
import { parseReturnPort } from "../_shared/oauth-return.ts";
import {
  oauthAvailability,
  oauthRegistration,
} from "../_shared/oauth-registration.ts";
import { digest, makeSecrets, randomToken } from "../calendar-api/secrets.ts";

export class MailError extends Error {
  constructor(readonly status: number, readonly code: string, message: string) {
    super(message);
  }
}
const invalid = (message: string) =>
  new MailError(400, "invalid_request", message);
const unavailable = () =>
  new MailError(
    502,
    "provider_unavailable",
    "The provider did not return valid mail access.",
  );
const reconnect = () =>
  new MailError(409, "reconnect", "Connect this mailbox again to continue.");
const expired = () =>
  new MailError(
    400,
    "expired_grant",
    "Start a new mailbox connection from this device.",
  );
const busy = () =>
  new MailError(
    503,
    "busy",
    "Mailbox authorization is busy. Try again shortly.",
  );
const opaque = (value: unknown): value is string =>
  typeof value === "string" && /^[A-Za-z0-9_-]{43}$/.test(value);
const uuid = (value: unknown): value is string =>
  typeof value === "string" &&
  /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(value);

export function failure(error: unknown) {
  if (error instanceof MailError) return error;
  return new MailError(
    500,
    "internal",
    "Mailbox authorization could not be completed.",
  );
}

const googleScope = "https://www.googleapis.com/auth/gmail.modify";
const exchangeScopes = [
  "https://outlook.office.com/IMAP.AccessAsUser.All",
  "https://outlook.office.com/SMTP.Send",
];
const profileScope = "https://graph.microsoft.com/User.Read";
const providers = {
  google: {
    authorization: "https://accounts.google.com/o/oauth2/v2/auth",
    token: "https://oauth2.googleapis.com/token",
    scopes: [googleScope, "openid", "email", "profile"],
  },
  microsoft: {
    authorization:
      "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    scopes: [...exchangeScopes, "offline_access", profileScope],
  },
};
export type Provider = keyof typeof providers;
export type Audience = "mail" | "profile";
export function providerOf(value: unknown): Provider {
  if (value !== "google" && value !== "microsoft") {
    throw invalid("Choose Google or Microsoft.");
  }
  return value;
}
function env(name: string) {
  const value = Deno.env.get(name);
  if (!value) throw new Error(`Missing ${name}.`);
  return value;
}
function configuration(provider: Provider) {
  const registration = oauthRegistration("mail", provider);
  if (!registration) {
    const name = provider === "google" ? "Google" : "Microsoft";
    throw new MailError(
      503,
      "provider_not_configured",
      name + " mail sign-in has not been enabled by the workspace owner.",
    );
  }
  return { ...providers[provider], ...registration };
}

type PublicMailbox = { id: string; provider: Provider; email: string };
type Mailbox = PublicMailbox & {
  user_id: string;
  subject_hash: string;
  credentials: string;
  revision: string;
  refresh_until: string | null;
};
type Grant = {
  user_id: string;
  provider: Provider;
  state_hash: string;
  proof_hash: string;
  verifier: string;
  expires_at: string;
  receipt_hash: string | null;
  result: string | null;
  return_port: number | null;
};
type Row<T, Generated extends keyof T> = {
  Row: T;
  Insert: Omit<T, Generated> & Partial<Pick<T, Generated>>;
  Update: Partial<T>;
  Relationships: [];
};
type StartArgs = {
  caller: string;
  provider_name: Provider;
  state_digest: string;
  proof_digest: string;
  verifier_cipher: string;
  requested_return_port: number | null;
};
type SessionArgs = { caller: string; auth_session: string };
export type Caller = SessionArgs & { bearer_expires_at: number };
type FinishArgs = Caller & {
  provider_name: Provider;
  subject_digest: string;
  mailbox_email: string;
  credentials_cipher: string;
};
type Database = {
  public: {
    Tables: {
      mail_oauth_accounts: Row<Mailbox, "id" | "revision" | "refresh_until">;
      mail_oauth_grants: Row<Grant, "result" | "receipt_hash">;
    };
    Views: Record<never, never>;
    Functions: {
      mail_oauth_start: { Args: StartArgs; Returns: boolean };
      mail_oauth_session_active: { Args: SessionArgs; Returns: boolean };
      mail_oauth_finish: { Args: FinishArgs; Returns: PublicMailbox | null };
    };
  };
};
const accountBinding = (
  row: Pick<Mailbox, "user_id" | "provider" | "subject_hash">,
) =>
  JSON.stringify([
    "mail-oauth-v1",
    row.user_id,
    row.provider,
    row.subject_hash,
  ]);
const grantBinding = (kind: string, state: string) =>
  `mail-oauth-v1:${kind}:${state}`;
interface Access {
  access_token: string;
  expires_at: number;
}
interface Credentials {
  refresh: string;
  mail?: Access;
  profile?: Access;
}

export async function openStore() {
  const url = env("SUPABASE_URL");
  const key = Deno.env.get("SUPABASE_SERVICE_ROLE_KEY") ??
    JSON.parse(env("SUPABASE_SECRET_KEYS")).default;
  const publicKey = Deno.env.get("SUPABASE_ANON_KEY") ??
    JSON.parse(env("SUPABASE_PUBLISHABLE_KEYS")).default;
  const options = {
    auth: {
      persistSession: false,
      autoRefreshToken: false,
      detectSessionInUrl: false,
    },
  };
  return {
    db: createClient<Database>(url, key, options),
    auth: createClient(url, publicKey, options).auth,
    secrets: await makeSecrets(env("MAIL_OAUTH_ENCRYPTION_KEY")),
  };
}
export type Store = Awaited<ReturnType<typeof openStore>>;
function stored<T>(response: { data: T; error: unknown }): T {
  if (response.error) throw new Error("Mail storage request failed.");
  return response.data;
}
const unauthenticated = () =>
  new MailError(401, "unauthenticated", "Sign in to restore your mailboxes.");

export async function assertActive(store: Store, caller: Caller) {
  if (
    caller.bearer_expires_at <= Date.now() / 1000 ||
    !stored(
      await store.db.rpc("mail_oauth_session_active", {
        caller: caller.caller,
        auth_session: caller.auth_session,
      }),
    )
  ) throw unauthenticated();
}

export async function owner(store: Store, req: Request): Promise<Caller> {
  const match = /^Bearer ([!-~]{1,8192})$/i.exec(
    req.headers.get("authorization") ?? "",
  );
  if (!match) throw unauthenticated();
  const { data: { user }, error } = await store.auth.getUser(match[1]);
  if (error || !user || !uuid(user.id)) throw unauthenticated();
  // Auth has verified the bearer. Read its session identifier and expiry to detect logout
  // even while the signed access JWT would otherwise still be valid.
  let claims: { sub?: unknown; session_id?: unknown; exp?: unknown };
  try {
    const parts = match[1].split(".");
    if (parts.length !== 3) throw unauthenticated();
    claims = JSON.parse(
      atob(parts[1].replaceAll("-", "+").replaceAll("_", "/")),
    );
  } catch {
    throw unauthenticated();
  }
  if (
    claims?.sub !== user.id || !uuid(claims.session_id) ||
    typeof claims.exp !== "number" || !Number.isSafeInteger(claims.exp)
  ) throw unauthenticated();
  const caller = {
    caller: user.id,
    auth_session: claims.session_id,
    bearer_expires_at: claims.exp,
  };
  await assertActive(store, caller);
  return caller;
}

async function providerJson(
  url: string,
  init?: RequestInit,
): Promise<Record<string, unknown>> {
  let response: Response;
  try {
    response = await fetch(url, {
      ...init,
      redirect: "error",
      signal: AbortSignal.timeout(10_000),
    });
  } catch {
    throw unavailable();
  }
  // Read only a bounded response, including provider errors. Never propagate their text.
  const body = await readObject(response.body, 64 * 1024).catch(() => {
    throw unavailable();
  });
  if (!response.ok) {
    if (response.status === 400 && body.error === "invalid_grant") {
      throw reconnect();
    }
    if (response.status === 429) throw busy();
    throw unavailable();
  }
  return body;
}
export async function readObject(
  body: ReadableStream<Uint8Array> | null,
  limit: number,
): Promise<Record<string, unknown>> {
  if (!body) throw invalid("Expected a JSON object.");
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const reader = body.getReader();
  let bytes = 0;
  let text = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      bytes += value.length;
      if (bytes > limit) {
        await reader.cancel();
        throw invalid("The request is too large.");
      }
      text += decoder.decode(value, { stream: true });
    }
    const parsed: unknown = JSON.parse(text + decoder.decode());
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw invalid("Expected a JSON object.");
    }
    return parsed as Record<string, unknown>;
  } catch (error) {
    if (error instanceof MailError) throw error;
    throw invalid("Expected a JSON object.");
  } finally {
    reader.releaseLock();
  }
}
function token(value: unknown): value is string {
  return typeof value === "string" && /^[!-~]{1,16384}$/.test(value);
}
function covered(scope: unknown, required: string[], provider: Provider) {
  if (typeof scope !== "string") return false;
  const granted = new Set(scope.toLowerCase().split(/\s+/));
  if (provider === "google" && granted.has("https://mail.google.com/")) {
    return false;
  }
  return required.every((want) =>
    granted.has(want.toLowerCase()) || (
      provider === "microsoft" &&
      granted.has(want.split("/").at(-1)!.toLowerCase())
    )
  );
}
async function grantToken(
  provider: Provider,
  audience: Audience,
  form: Record<string, string>,
  first = false,
) {
  const cfg = configuration(provider);
  const required = provider === "google"
    ? [googleScope]
    : (audience === "mail" ? exchangeScopes : [profileScope]);
  const reply = await providerJson(cfg.token, {
    method: "POST",
    body: new URLSearchParams({
      client_id: cfg.id,
      client_secret: cfg.secret,
      ...form,
      ...(provider === "microsoft"
        ? {
          scope: [
            ...required,
            ...(first && audience === "mail" ? ["offline_access"] : []),
          ].join(" "),
        }
        : {}),
    }),
  });
  if (
    !token(reply.access_token) || typeof reply.token_type !== "string" ||
    reply.token_type.toLowerCase() !== "bearer" ||
    typeof reply.expires_in !== "number" ||
    !Number.isSafeInteger(reply.expires_in) || reply.expires_in <= 0 ||
    reply.expires_in > 7200 ||
    ((first || reply.scope !== undefined) &&
      !covered(reply.scope, required, provider)) ||
    (reply.refresh_token !== undefined && !token(reply.refresh_token))
  ) throw unavailable();
  return {
    access: {
      access_token: reply.access_token,
      expires_at: Date.now() + reply.expires_in * 1000,
    },
    refresh: reply.refresh_token as string | undefined,
  };
}

async function begin(
  store: Store,
  user: string,
  provider: Provider,
  proof: string,
  returnPort: number | null,
) {
  const cfg = configuration(provider);
  const state = randomToken();
  const verifier = randomToken();
  const stateHash = await digest(state);
  const inserted = stored(
    await store.db.rpc("mail_oauth_start", {
      caller: user,
      provider_name: provider,
      state_digest: stateHash,
      proof_digest: await digest(proof),
      requested_return_port: returnPort,
      verifier_cipher: await store.secrets.seal(
        verifier,
        grantBinding("verifier", stateHash),
      ),
    }),
  );
  if (!inserted) {
    throw new MailError(
      429,
      "too_many_grants",
      "Wait for an earlier connection attempt to expire.",
    );
  }
  const url = new URL(cfg.authorization);
  url.search = new URLSearchParams({
    response_type: "code",
    client_id: cfg.id,
    redirect_uri: cfg.redirect,
    state,
    scope: cfg.scopes.join(" "),
    code_challenge_method: "S256",
    code_challenge: await digest(verifier),
    ...(provider === "google"
      ? { access_type: "offline", prompt: "consent select_account" }
      : { prompt: "select_account" }),
  }).toString();
  return { url: url.href };
}

export async function receive(
  store: Store,
  provider: Provider,
  query: URLSearchParams,
): Promise<{ receipt: string | null; returnPort: number | null }> {
  for (const name of ["state", "code", "error", "iss"]) {
    if (query.getAll(name).length > 1) throw expired();
  }
  const state = query.get("state");
  const code = query.get("code");
  const denial = query.get("error") === "access_denied" && !code;
  if (
    !opaque(state) ||
    (!denial && (!code || code.length > 4096 || query.has("error")))
  ) throw expired();
  // Bind the response to a provider-specific registered callback and a provider-bound PKCE grant.
  if (
    query.has("iss") &&
    (provider === "google"
      ? query.get("iss") !== "https://accounts.google.com"
      : !/^https:\/\/login\.microsoftonline\.com\/[0-9a-f-]{36}\/v2\.0$/.test(
        query.get("iss")!,
      ))
  ) throw expired();
  const stateHash = await digest(state);
  if (denial) {
    const row = stored(
      await store.db.from("mail_oauth_grants").delete().eq(
        "state_hash",
        stateHash,
      ).eq("provider", provider)
        .is("receipt_hash", null).gt("expires_at", new Date().toISOString())
        .select("return_port").maybeSingle(),
    );
    if (!row) throw expired();
    return { receipt: null, returnPort: row.return_port };
  }
  const receipt = randomToken();
  const row = stored(
    await store.db.from("mail_oauth_grants").update({
      receipt_hash: await digest(receipt),
      result: await store.secrets.seal(
        code,
        grantBinding("callback", stateHash),
      ),
    }).eq("state_hash", stateHash).eq("provider", provider).is(
      "receipt_hash",
      null,
    ).gt("expires_at", new Date().toISOString())
      .select("return_port").maybeSingle(),
  );
  if (!row) throw expired();
  return { receipt, returnPort: row.return_port };
}

async function getIdentity(
  provider: Provider,
  access: string,
): Promise<{ subject: string; email: string }> {
  const headers = { Authorization: `Bearer ${access}` };
  let subject: unknown;
  let email: unknown;
  if (provider === "google") {
    const identity = await providerJson(
      "https://openidconnect.googleapis.com/v1/userinfo",
      { headers },
    );
    const mailbox = await providerJson(
      "https://gmail.googleapis.com/gmail/v1/users/me/profile",
      { headers },
    );
    if (
      identity.email_verified !== true || typeof identity.email !== "string" ||
      typeof mailbox.emailAddress !== "string" ||
      mailbox.emailAddress.toLowerCase() !== identity.email.toLowerCase()
    ) throw unavailable();
    subject = identity.sub;
    email = mailbox.emailAddress;
  } else {
    const identity = await providerJson(
      "https://graph.microsoft.com/v1.0/me?$select=id,mail,userPrincipalName",
      { headers },
    );
    subject = identity.id;
    email = identity.mail ?? identity.userPrincipalName;
  }
  if (
    typeof subject !== "string" || !/^[A-Za-z0-9._-]{1,256}$/.test(subject) ||
    typeof email !== "string" || email.length > 254 ||
    !/^[^\s\p{Cc}@<>]+@[^\s\p{Cc}@<>]+$/u.test(email)
  ) throw unavailable();
  return { subject, email };
}
async function finish(
  store: Store,
  caller: Caller,
  proof: string,
  receipt: string,
) {
  const row = stored(
    await store.db.from("mail_oauth_grants").delete().eq(
      "user_id",
      caller.caller,
    )
      .eq("proof_hash", await digest(proof)).eq(
        "receipt_hash",
        await digest(receipt),
      )
      .gt("expires_at", new Date().toISOString()).select("*").maybeSingle(),
  );
  if (!row?.result) throw expired();
  const { provider, state_hash: state } = row;
  const cfg = configuration(provider);
  const mail = await grantToken(provider, "mail", {
    grant_type: "authorization_code",
    redirect_uri: cfg.redirect,
    code: await store.secrets.open<string>(
      row.result,
      grantBinding("callback", state),
    ),
    code_verifier: await store.secrets.open<string>(
      row.verifier,
      grantBinding("verifier", state),
    ),
  }, true);
  if (!mail.refresh) throw reconnect();
  const profile = provider === "microsoft"
    ? await grantToken(provider, "profile", {
      grant_type: "refresh_token",
      refresh_token: mail.refresh,
    }, true)
    : null;
  const identity = await getIdentity(
    provider,
    (profile ?? mail).access.access_token,
  );
  const key = {
    user_id: caller.caller,
    provider,
    subject_hash: await digest(identity.subject),
  };
  const credentials: Credentials = {
    refresh: profile?.refresh ?? mail.refresh,
    mail: mail.access,
    profile: profile?.access,
  };
  const linked = stored(
    await store.db.rpc("mail_oauth_finish", {
      ...caller,
      provider_name: provider,
      subject_digest: key.subject_hash,
      mailbox_email: identity.email,
      credentials_cipher: await store.secrets.seal(
        credentials,
        accountBinding(key),
      ),
    }),
  );
  if (!linked) throw unauthenticated();
  return linked;
}

const live = (access: Access | undefined): access is Access =>
  !!access && access.expires_at > Date.now() + 60_000;
async function access(
  store: Store,
  user: string,
  id: string,
  audience: Audience,
  force: boolean,
) {
  const current = stored(
    await store.db.from("mail_oauth_accounts").select("*").eq("user_id", user)
      .eq("id", id).maybeSingle(),
  );
  if (!current) {
    throw new MailError(
      404,
      "not_found",
      "The mailbox is not connected to this Nimbra account.",
    );
  }
  if (audience === "profile" && current.provider !== "microsoft") {
    throw invalid("This provider has no separate profile token.");
  }
  const binding = accountBinding(current);
  const credentials = await store.secrets.open<Credentials>(
    current.credentials,
    binding,
  );
  const cached = credentials[audience];
  if (!force && live(cached)) return cached;
  const revision = crypto.randomUUID();
  const now = new Date();
  const lease = stored(
    await store.db.from("mail_oauth_accounts").update({
      revision,
      refresh_until: new Date(+now + 45_000).toISOString(),
    })
      .eq("user_id", user).eq("id", id).eq("revision", current.revision).or(
        `refresh_until.is.null,refresh_until.lt.${now.toISOString()}`,
      )
      .select("id").maybeSingle(),
  );
  if (!lease) throw busy();
  try {
    const renewed = await grantToken(current.provider, audience, {
      grant_type: "refresh_token",
      refresh_token: credentials.refresh,
    });
    const updated = stored(
      await store.db.from("mail_oauth_accounts").update({
        credentials: await store.secrets.seal({
          ...credentials,
          refresh: renewed.refresh ?? credentials.refresh,
          [audience]: renewed.access,
        }, binding),
        refresh_until: null,
      }).eq("user_id", user).eq("id", id).eq("revision", revision).select("id")
        .maybeSingle(),
    );
    if (!updated) throw busy();
    return renewed.access;
  } catch (error) {
    // Never resurrect a disconnected or relinked grant with a delayed refresh result.
    await store.db.from("mail_oauth_accounts").update({ refresh_until: null })
      .eq("user_id", user).eq("id", id).eq("revision", revision);
    throw error;
  }
}

export async function runAction(
  store: Store,
  caller: Caller,
  data: Record<string, unknown>,
  browser: boolean,
) {
  const user = caller.caller;
  switch (data.action) {
    case "mailboxes.list": {
      const rows = stored(
        await store.db.from("mail_oauth_accounts")
          .select("id,provider,email,subject_hash").eq("user_id", user).order(
            "id",
          ),
      );
      if (!rows) throw new Error("Mail storage returned no mailbox list.");
      return {
        user_id: user,
        oauthAvailable: oauthAvailability("mail"),
        mailboxes: await Promise.all(
          rows.map(async ({ id, provider, email, subject_hash }) => ({
            id,
            provider,
            email,
            // Stable across relinks within this profile and provider.
            identity: await digest(
              accountBinding({ user_id: user, provider, subject_hash }),
            ),
          })),
        ),
      };
    }
    case "oauth.begin":
      if (!opaque(data.proof)) {
        throw invalid("Start the connection again from this device.");
      }
      {
        let returnPort: number | null;
        try {
          returnPort = parseReturnPort(data.returnTo);
        } catch {
          throw invalid("Choose a valid app return target.");
        }
        return await begin(
          store,
          user,
          providerOf(data.provider),
          data.proof,
          returnPort,
        );
      }
    case "oauth.finish":
      if (!opaque(data.proof) || !opaque(data.receipt)) throw expired();
      return { mailbox: await finish(store, caller, data.proof, data.receipt) };
    case "mailboxes.disconnect":
      if (!uuid(data.id)) throw invalid("Choose a linked mailbox.");
      stored(
        await store.db.from("mail_oauth_accounts").delete().eq("user_id", user)
          .eq("id", data.id),
      );
      return { ok: true };
    case "mailboxes.access": {
      if (browser) {
        throw new MailError(
          403,
          "native_only",
          "Open this mailbox in Nimbra to use its mail connection.",
        );
      }
      if (
        !uuid(data.id) ||
        (data.audience !== "mail" && data.audience !== "profile") ||
        (data.force !== undefined && typeof data.force !== "boolean")
      ) throw invalid("Choose a linked mailbox and access type.");
      const credential = await access(
        store,
        user,
        data.id,
        data.audience,
        data.force === true,
      );
      await assertActive(store, caller);
      return credential;
    }
    default:
      throw invalid("Unknown mail authorization action.");
  }
}
