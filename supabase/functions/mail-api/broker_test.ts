import { digest, makeSecrets, randomToken } from "../calendar-api/secrets.ts";
import {
  type Caller,
  MailError,
  receive,
  runAction,
  type Store,
} from "./broker.ts";
import { makeCallback } from "../mail-oauth/index.ts";
import { makeHandler } from "./index.ts";

const owner = "11aa0000-0000-4000-8000-000000000001";
const stranger = "11aa0000-0000-4000-8000-000000000002";
const linked = "22bb0000-0000-4000-8000-000000000001";
const key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
type Row = Record<string, unknown>;
const sid = "33cc0000-0000-4000-8000-000000000001";
const exp = Math.floor(Date.now() / 1000) + 3600;
const caller = (id: string): Caller => ({
  caller: id,
  auth_session: sid,
  bearer_expires_at: exp,
});
const claims = btoa(JSON.stringify({ sub: owner, session_id: sid, exp }))
  .replaceAll("=", "");
const fixtureBearer = `fixture.${claims}.fixture`;

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error("Unexpected broker response.");
  }
}
async function rejects(action: Promise<unknown>, status: number) {
  try {
    await action;
  } catch (error) {
    if (error instanceof MailError && error.status === status) return;
    throw error;
  }
  throw new Error("The broker accepted a request that should fail.");
}

class Query {
  private conditions: ((row: Row) => boolean)[] = [];
  private projection = "*";
  private action = "read";
  private patch: Row = {};
  constructor(private rows: Row[]) {}
  select(columns: string) {
    this.projection = columns;
    return this;
  }
  update(patch: Row) {
    this.action = "update";
    this.patch = patch;
    return this;
  }
  delete() {
    this.action = "delete";
    return this;
  }
  upsert(patch: Row) {
    this.action = "upsert";
    this.patch = patch;
    return this;
  }
  eq(key: string, value: unknown) {
    this.conditions.push((row) => row[key] === value);
    return this;
  }
  is(key: string, value: unknown) {
    return this.eq(key, value);
  }
  gt(key: string, value: string) {
    this.conditions.push((row) => String(row[key]) > value);
    return this;
  }
  or(_condition: string) {
    this.conditions.push((row) => row.refresh_until === null);
    return this;
  }
  single() {
    return Promise.resolve({ data: this.execute()[0], error: null });
  }
  maybeSingle() {
    return this.single();
  }
  then<T>(callback: (result: { data: Row[]; error: null }) => T) {
    return this.order().then(callback);
  }
  order() {
    return Promise.resolve({ data: this.execute(), error: null });
  }
  private execute() {
    let rows = this.rows.filter((row) =>
      this.conditions.every((test) => test(row))
    );
    if (this.action === "upsert") {
      rows = this.rows.filter((row) =>
        ["user_id", "provider", "subject_hash"].every((key) =>
          row[key] === this.patch[key]
        )
      );
      if (!rows.length) {
        const row = { id: linked };
        this.rows.push(row);
        rows = [row];
      }
    }
    if (this.action === "update" || this.action === "upsert") {
      for (const row of rows) {
        Object.assign(row, this.patch);
      }
    }
    if (this.action === "delete") {
      for (const row of rows) this.rows.splice(this.rows.indexOf(row), 1);
    }
    return rows.map((row) =>
      this.projection === "*" ? { ...row } : Object.fromEntries(
        this.projection.split(",").map((key) => [key, row[key]]),
      )
    );
  }
}

async function fixture() {
  const accounts: Row[] = [];
  const grants: Row[] = [];
  let signedIn = true;
  const store = {
    db: {
      from: (table: string) =>
        new Query(table === "mail_oauth_accounts" ? accounts : grants),
      rpc: (fn: string, params: Row) => {
        const active = signedIn && params.caller === owner &&
          params.auth_session === sid;
        if (fn === "mail_oauth_session_active") {
          return Promise.resolve({ data: active, error: null });
        }
        if (fn === "mail_oauth_finish") {
          if (!active) return Promise.resolve({ data: null, error: null });
          return new Query(accounts).upsert({
            user_id: params.caller,
            provider: params.provider_name,
            subject_hash: params.subject_digest,
            email: params.mailbox_email,
            credentials: params.credentials_cipher,
            revision: crypto.randomUUID(),
            refresh_until: null,
          }).select("id,provider,email").single();
        }
        grants.push({
          user_id: params.caller,
          provider: params.provider_name,
          state_hash: params.state_digest,
          proof_hash: params.proof_digest,
          verifier: params.verifier_cipher,
          return_port: params.requested_return_port ?? null,
          result: null,
          receipt_hash: null,
          expires_at: new Date(Date.now() + 60_000).toISOString(),
        });
        return Promise.resolve({ data: true, error: null });
      },
    },
    auth: {
      getUser: (token: string) =>
        Promise.resolve({
          data: { user: token === fixtureBearer ? { id: owner } : null },
        }),
    },
    secrets: await makeSecrets(key),
  } as unknown as Store;
  return {
    store,
    accounts,
    grants,
    logout: () => {
      signedIn = false;
    },
  };
}

Deno.test("verified list identity follows the provider subject across grant replacement", async () => {
  const { store, accounts } = await fixture();
  const row = {
    id: linked,
    user_id: owner,
    provider: "google",
    email: "same@example.com",
    subject_hash: await digest("one"),
  };
  accounts.push(row);
  const identity = async (user: string) => {
    const list = await runAction(store, caller(user), {
      action: "mailboxes.list",
    }, false);
    if (!("mailboxes" in list) || !list.mailboxes?.length) {
      throw new Error("Missing mailbox list");
    }
    return list.mailboxes[0].identity;
  };
  const initial = await identity(owner);
  equal(
    initial,
    await digest(
      JSON.stringify(["mail-oauth-v1", owner, "google", row.subject_hash]),
    ),
  );
  row.id = crypto.randomUUID();
  equal(await identity(owner), initial);
  row.subject_hash = await digest("two");
  equal(await identity(owner) === initial, false);
  row.subject_hash = await digest("one");
  row.provider = "microsoft";
  equal(await identity(owner) === initial, false);
  row.provider = "google";
  row.user_id = stranger;
  equal(await identity(stranger) === initial, false);
});

for (const provider of ["google", "microsoft"] as const) {
  Deno.test(`${provider} consent binds identity, denies cross-profile access, and releases only access tokens`, async () => {
    const other = provider === "google" ? "microsoft" : "google";
    const env = {
      MAIL_OAUTH_CALLBACK_URL: "https://nimbra.example/functions/v1/mail-oauth",
      [`MAIL_${provider.toUpperCase()}_CLIENT_ID`]: "fixture-client",
      [`MAIL_${provider.toUpperCase()}_CLIENT_SECRET`]: "fixture-secret",
      [`MAIL_${other.toUpperCase()}_CLIENT_ID`]: " ",
      MAIL_OAUTH_PORTAL_ORIGINS: "null",
    };
    for (const [name, value] of Object.entries(env)) Deno.env.set(name, value);
    const original = globalThis.fetch;
    let calls = 0;
    let pkce: string;
    let lastRefresh: string | null = null;
    let pauseRefresh: (() => Promise<void>) | undefined;
    let pauseExchange: (() => Promise<void>) | undefined;
    const scopes = provider === "google"
      ? "https://www.googleapis.com/auth/gmail.modify"
      : "IMAP.AccessAsUser.All SMTP.Send";
    globalThis.fetch = async (target, options) => {
      equal(options?.redirect, "error");
      const url = new URL(String(target));
      if (url.pathname.endsWith("/token")) {
        if (
          url.protocol !== "https:" ||
          !["oauth2.googleapis.com", "login.microsoftonline.com"].includes(
            url.hostname,
          )
        ) throw new Error("Unofficial token endpoint.");
        const body = options?.body as URLSearchParams;
        equal(body.get("client_secret"), "fixture-secret");
        if (body.get("grant_type") === "authorization_code") {
          equal(await digest(body.get("code_verifier")!), pkce);
          await pauseExchange?.();
        } else {
          lastRefresh = body.get("refresh_token");
          await pauseRefresh?.();
        }
        calls++;
        return Response.json({
          token_type: "Bearer",
          access_token: `access-fixture-${calls}`,
          expires_in: 3600,
          scope: body.get("scope")?.includes("graph.microsoft.com")
            ? "User.Read"
            : scopes,
          refresh_token: `refresh-fixture-${calls}`,
        });
      }
      if (url.origin === "https://openidconnect.googleapis.com") {
        return Response.json({
          sub: "provider-subject",
          email_verified: true,
          email: "test@example.com",
        });
      }
      if (url.origin === "https://gmail.googleapis.com") {
        return Response.json({ emailAddress: "test@example.com" });
      }
      if (url.origin === "https://graph.microsoft.com") {
        return Response.json({
          id: "provider-subject",
          mail: "test@example.com",
        });
      }
      throw new Error("Unofficial identity endpoint.");
    };
    try {
      const { store, accounts, grants, logout } = await fixture();
      const callback = makeCallback(() => Promise.resolve(store));
      const handler = makeHandler(() => Promise.resolve(store));
      const call = (action: Row, token = fixtureBearer, origin?: string) =>
        handler(
          new Request("https://nimbra.example/mail-api", {
            method: "POST",
            body: JSON.stringify(action),
            headers: {
              Authorization: `Bearer ${token}`,
              ...(origin ? { Origin: origin } : {}),
            },
          }),
        );
      equal((await call({ action: "mailboxes.list" }, "other")).status, 401);
      const proof = randomToken();
      for (
        const invalidTarget of [
          { kind: "loopback", port: 80 },
          { kind: "loopback", port: 65536 },
          { kind: "loopback", port: 5000.5 },
          { kind: "loopback", port: "45678" },
          { kind: "https", url: "https://outside.example" },
        ]
      ) {
        equal(
          (await call({
            action: "oauth.begin",
            provider,
            proof,
            returnTo: invalidTarget,
          })).status,
          400,
        );
      }
      const returnTo = provider === "google"
        ? { kind: "app" }
        : { kind: "loopback", port: 43220 };
      const started = await call(
        { action: "oauth.begin", provider, proof, returnTo },
        fixtureBearer,
        "null",
      );
      equal(started.status, 200);
      const authorization = new URL((await started.json()).url);
      equal(
        authorization.origin,
        provider === "google"
          ? "https://accounts.google.com"
          : "https://login.microsoftonline.com",
      );
      equal(authorization.searchParams.get("code_challenge_method"), "S256");
      pkce = authorization.searchParams.get("code_challenge")!;
      const granted = authorization.searchParams.get("scope")!.split(" ");
      if (provider === "google") {
        equal(
          granted.includes("https://www.googleapis.com/auth/gmail.modify"),
          true,
        );
        equal(granted.includes("https://mail.google.com/"), false);
      }
      if (JSON.stringify(grants).includes(proof)) {
        throw new Error("Browser proof stored unencrypted.");
      }
      const query = new URLSearchParams({
        state: authorization.searchParams.get("state")!,
        code: "fixture-code",
      });
      await rejects(
        receive(store, provider === "google" ? "microsoft" : "google", query),
        400,
      );
      query.set("returnTo", "https://outside.example");
      const redirected = await callback(
        new Request(
          `https://nimbra.example/functions/v1/mail-oauth/${provider}?${query}`,
        ),
      );
      equal(redirected.status, 303);
      const location = new URL(redirected.headers.get("location")!);
      equal(
        `${location.protocol}//${location.host}${location.pathname}`,
        provider === "google"
          ? "nimbrafork://oauth/complete"
          : "http://127.0.0.1:43220/nimbra/oauth/complete",
      );
      equal(location.searchParams.get("resource"), "mail");
      equal(location.searchParams.get("attempt"), query.get("state"));
      equal(location.searchParams.get("provider"), provider);
      equal(location.searchParams.get("code"), null);
      const receipt = location.searchParams.get("receipt")!;
      await rejects(receive(store, provider, query), 400);
      await rejects(
        runAction(store, caller(stranger), {
          action: "oauth.finish",
          receipt,
          proof,
        }, true),
        400,
      );
      await rejects(
        runAction(store, caller(owner), {
          action: "oauth.finish",
          receipt,
          proof: randomToken(),
        }, true),
        400,
      );
      const finished = await call(
        { action: "oauth.finish", receipt, proof },
        fixtureBearer,
        "null",
      );
      equal(await finished.json(), {
        mailbox: { id: linked, provider, email: "test@example.com" },
      });
      equal(finished.headers.get("Cache-Control"), "no-store");
      const secretName = `MAIL_${provider.toUpperCase()}_CLIENT_SECRET`;
      Deno.env.delete(secretName);
      equal(await (await call({ action: "mailboxes.list" })).json(), {
        user_id: owner,
        oauthAvailable: { google: false, microsoft: false },
        mailboxes: [{
          id: linked,
          provider,
          email: "test@example.com",
          identity: await digest(
            JSON.stringify([
              "mail-oauth-v1",
              owner,
              provider,
              accounts[0].subject_hash,
            ]),
          ),
        }],
      });
      equal(
        (await call({ action: "oauth.begin", provider, proof })).status,
        503,
      );
      Deno.env.set(secretName, "fixture-secret");
      const ciphertext = JSON.stringify(accounts);
      if (/access-fixture-|refresh-fixture-|fixture-code/.test(ciphertext)) {
        throw new Error("Provider credential stored in plaintext.");
      }
      await rejects(
        runAction(store, caller(owner), {
          action: "oauth.finish",
          receipt,
          proof,
        }, true),
        400,
      );
      equal(
        await runAction(
          store,
          caller(stranger),
          { action: "mailboxes.list" },
          false,
        ),
        {
          user_id: stranger,
          oauthAvailable: {
            google: provider === "google",
            microsoft: provider === "microsoft",
          },
          mailboxes: [],
        },
      );
      const access = {
        action: "mailboxes.access",
        id: linked,
        audience: "mail",
      };
      equal((await call(access, fixtureBearer, "null")).status, 403);
      await rejects(runAction(store, caller(stranger), access, false), 404);
      const before = calls;
      equal(Object.keys(await (await call(access)).json()).sort(), [
        "access_token",
        "expires_at",
      ]);
      equal(calls, before);
      equal((await call({ ...access, force: true })).status, 200);
      equal(calls, before + 1);
      equal(lastRefresh, `refresh-fixture-${before}`);
      await runAction(store, caller(stranger), {
        action: "mailboxes.disconnect",
        id: linked,
      }, false);
      equal((await call(access)).status, 200);
      const entered = Promise.withResolvers<void>();
      const resume = Promise.withResolvers<void>();
      pauseRefresh = () => {
        entered.resolve();
        return resume.promise;
      };
      const refreshing = call({ ...access, force: true });
      await entered.promise;
      equal((await call({ ...access, force: true })).status, 503);
      await runAction(store, caller(owner), {
        action: "mailboxes.disconnect",
        id: linked,
      }, false);
      resume.resolve();
      equal((await refreshing).status, 503);
      equal((await call(access)).status, 404);

      const declinedStart = await call({
        action: "oauth.begin",
        provider,
        proof,
        returnTo: { kind: "app" },
      });
      const declined = new URL((await declinedStart.json()).url);
      const denial = new URLSearchParams({
        state: declined.searchParams.get("state")!,
        error: "access_denied",
      });
      const cancelled = await callback(
        new Request(
          `https://nimbra.example/functions/v1/mail-oauth/${provider}?${denial}`,
        ),
      );
      equal(cancelled.status, 303);
      const cancelledLocation = new URL(cancelled.headers.get("location")!);
      equal(cancelledLocation.searchParams.get("cancelled"), "1");
      equal(cancelledLocation.searchParams.get("attempt"), denial.get("state"));
      equal(cancelledLocation.searchParams.get("receipt"), null);
      await rejects(receive(store, provider, denial), 400);

      const legacyStart = await call({
        action: "oauth.begin",
        provider,
        proof,
      });
      const legacy = new URL((await legacyStart.json()).url);
      pkce = legacy.searchParams.get("code_challenge")!;
      const legacyQuery = new URLSearchParams({
        state: legacy.searchParams.get("state")!,
        code: "fixture-code",
      });
      const legacyCallback = await callback(
        new Request(
          `https://nimbra.example/functions/v1/mail-oauth/${provider}?${legacyQuery}`,
        ),
      );
      equal(legacyCallback.status, 200);
      equal(legacyCallback.headers.get("location"), null);
      const legacyReceipt = (await legacyCallback.text()).split("\n").find((
        line,
      ) => /^[A-Za-z0-9_-]{43}$/.test(line));
      const startedExchange = Promise.withResolvers<void>();
      const finishExchange = Promise.withResolvers<void>();
      pauseRefresh = undefined;
      pauseExchange = () => {
        startedExchange.resolve();
        return finishExchange.promise;
      };
      const finishing = call({
        action: "oauth.finish",
        proof,
        receipt: legacyReceipt,
      });
      await startedExchange.promise;
      logout();
      finishExchange.resolve();
      equal((await finishing).status, 401);
      equal(accounts.length, 0);
      equal((await call({ action: "mailboxes.list" })).status, 401);
    } finally {
      globalThis.fetch = original;
      for (const name of Object.keys(env)) Deno.env.delete(name);
    }
  });
}
