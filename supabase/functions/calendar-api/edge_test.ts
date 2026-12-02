import { parseReturnPort, returnResponse } from "../_shared/oauth-return.ts";
import { handleCallback } from "../calendar-oauth/index.ts";
import { makeHandler } from "./index.ts";
import { digest, randomToken } from "./secrets.ts";

function assert(
  condition: unknown,
  detail = "Assertion failed",
): asserts condition {
  if (!condition) throw new Error(detail);
}

type RecordValue = Record<string, string | number | null>;
const alice = "9a968f68-e3ff-48b0-8904-ae94c67839d4";
const bob = "12f096a1-44b2-42d7-ad6f-47b244cb4be5";
const serviceKey = "fixture-service-key";
const publishableKey = "fixture-publishable-key";
const project = "https://calendar-fixture.invalid";
const portal = "https://portal-fixture.invalid";
const prefix = project + "/functions/v1/";
const values = {
  SUPABASE_URL: project,
  SUPABASE_ANON_KEY: publishableKey,
  SUPABASE_SERVICE_ROLE_KEY: serviceKey,
  CALENDAR_ENCRYPTION_KEY: randomToken(),
  CALENDAR_PORTAL_ORIGINS: portal,
  CALENDAR_OAUTH_CALLBACK_URL: prefix + "calendar-oauth",
  CALENDAR_MICROSOFT_CLIENT_ID: "fixture-microsoft-id",
  CALENDAR_MICROSOFT_CLIENT_SECRET: "fixture-microsoft-secret",
  CALENDAR_GOOGLE_CLIENT_ID: "fixture-google-id",
  CALENDAR_GOOGLE_CLIENT_SECRET: "fixture-google-secret",
};

function dbHttp(url: URL, init: RequestInit, rows: RecordValue[]) {
  const request = new Headers(init.headers);
  assert(request.get("authorization") === "Bearer " + serviceKey);
  const wantsRows = request.get("prefer")?.includes("return=representation") ||
    !init.method || init.method === "GET";
  const single = request.get("accept") === "application/vnd.pgrst.object+json";
  const match = rows.filter((row) => {
    for (const [key, value] of url.searchParams) {
      const actual = row[key];
      if (value.startsWith("eq.") && actual !== value.slice(3)) return false;
      if (
        value.startsWith("gt.") &&
        (typeof actual !== "string" || actual <= value.slice(3))
      ) return false;
      if (
        value.startsWith("lt.") &&
        (typeof actual !== "string" || actual >= value.slice(3))
      ) return false;
      if (value === "is.null" && actual !== null) return false;
      if (
        key === "or" && typeof row.refresh_until === "string" &&
        row.refresh_until >= value.match(/refresh_until\.lt\.([^)]*)/)?.[1]!
      ) return false;
    }
    return true;
  });
  const body = init.body ? JSON.parse(String(init.body)) as RecordValue : {};
  if (init.method === "POST") {
    const conflict = url.searchParams.get("on_conflict")?.split(",");
    const existing = conflict &&
      rows.find((row) => conflict.every((key) => row[key] === body[key]));
    const row = existing ??
      { receipt_hash: null, result: null, id: crypto.randomUUID() };
    Object.assign(row, body);
    if (!existing) rows.push(row);
    match.push(row);
  }
  if (init.method === "PATCH") {
    for (const row of match) Object.assign(row, body);
  }
  if (init.method === "DELETE") {
    for (const row of match) rows.splice(rows.indexOf(row), 1);
  }
  if (!wantsRows) return new Response(null, { status: 204 });
  const columns = url.searchParams.get("select")?.split(",");
  const projected = match.map((row) =>
    columns && !columns.includes("*")
      ? Object.fromEntries(columns.map((key) => [key, row[key]]))
      : row
  );
  return Response.json(single ? projected[0] : projected);
}

Deno.test("edge auth isolates service-role reads and OAuth receipts; only one concurrent refresh can rotate", async () => {
  const originalFetch = globalThis.fetch;
  const previous = Object.keys(values).map((key) =>
    [key, Deno.env.get(key)] as const
  );
  for (const [key, value] of Object.entries(values)) Deno.env.set(key, value);
  const accounts: RecordValue[] = [];
  const grants: RecordValue[] = [];
  let exchange = 0;
  let refresh = 0;
  let providerCalls = 0;
  let authorizationChallenge = "";
  let refreshStarted!: () => void;
  let releaseRefresh!: () => void;
  const enteredRefresh = new Promise<void>((resolve) => {
    refreshStarted = resolve;
  });
  const continueRefresh = new Promise<void>((resolve) => {
    releaseRefresh = resolve;
  });
  globalThis.fetch = async (target, init = {}) => {
    const url = new URL(target instanceof Request ? target.url : target);
    const headers = new Headers(init.headers);
    if (url.origin === project) {
      assert(init.redirect === "error");
      if (url.pathname === "/auth/v1/user") {
        assert(headers.get("apikey") === publishableKey);
        const token = headers.get("authorization");
        if (token === "Bearer alice-token" || token === "Bearer bob-token") {
          return Response.json({
            id: token === "Bearer alice-token" ? alice : bob,
            aud: "authenticated",
            role: "authenticated",
          });
        }
        return Response.json({ msg: "invalid JWT" }, { status: 401 });
      }
      if (url.pathname === "/rest/v1/calendar_accounts") {
        return dbHttp(url, init, accounts);
      }
      if (url.pathname === "/rest/v1/calendar_grants") {
        return dbHttp(url, init, grants);
      }
    }
    if (
      url.origin === "https://login.microsoftonline.com" &&
      url.pathname.endsWith("/token")
    ) {
      assert(init.redirect === "manual");
      const data = new URLSearchParams(String(init.body));
      assert(data.get("client_secret") === "fixture-microsoft-secret");
      if (data.get("grant_type") === "authorization_code") {
        exchange++;
        assert(data.get("code") === "provider-code");
        assert(
          await digest(data.get("code_verifier")!) === authorizationChallenge,
          "The PKCE challenge did not bind the exchange.",
        );
        assert(
          data.get("redirect_uri") === prefix + "calendar-oauth/microsoft",
        );
        return Response.json({
          access_token: "fixture-original-access",
          refresh_token: "fixture-original-refresh",
          token_type: "Bearer",
          expires_in: 3600,
          scope: "Calendars.ReadWrite User.Read",
        });
      }
      refresh++;
      assert(data.get("refresh_token") === "fixture-original-refresh");
      refreshStarted();
      await continueRefresh;
      return Response.json({
        access_token: "fixture-new-access",
        refresh_token: "fixture-new-refresh",
        token_type: "Bearer",
        expires_in: 3600,
      });
    }
    if (url.href === "https://oauth2.googleapis.com/token") {
      assert(init.redirect === "manual");
      const data = new URLSearchParams(String(init.body));
      assert(data.get("client_secret") === "fixture-google-secret");
      assert(data.get("code") === "google-code");
      assert(data.get("redirect_uri") === prefix + "calendar-oauth/google");
      assert(
        await digest(data.get("code_verifier")!) === authorizationChallenge,
      );
      return Response.json({
        access_token: "fixture-google-access",
        refresh_token: "fixture-google-refresh",
        token_type: "Bearer",
        expires_in: 3600,
        scope:
          "openid email https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly",
      });
    }
    if (url.href === "https://openidconnect.googleapis.com/v1/userinfo") {
      assert(
        init.redirect === "manual" &&
          headers.get("authorization") === "Bearer fixture-google-access",
      );
      return Response.json({
        sub: "stable-google-subject",
        email: "google-account@example.invalid",
      });
    }
    if (url.origin === "https://graph.microsoft.com") {
      providerCalls++;
      assert(init.redirect === "manual");
      if (url.pathname === "/v1.0/me") {
        assert(
          headers.get("authorization") === "Bearer fixture-original-access",
        );
        return Response.json({
          id: "graph-user",
          userPrincipalName: "calendar@example.invalid",
        });
      }
      if (url.pathname === "/v1.0/me/calendars") {
        assert(headers.get("authorization") === "Bearer fixture-new-access");
        return Response.json({
          value: [{ id: "live", name: "Main Calendar", canEdit: true }],
        });
      }
    }
    throw new Error("Unplanned fake request " + url.origin + url.pathname);
  };

  const handle = makeHandler();
  const call = (
    action: string,
    token: string | null,
    fields = {},
    path = "",
    origin = portal,
  ) =>
    handle(
      new Request(prefix + "calendar-api" + path, {
        method: "POST",
        headers: {
          Origin: origin,
          ...(token ? { Authorization: "Bearer " + token } : {}),
        },
        body: JSON.stringify({ action, ...fields }),
      }),
    );
  const proof = randomToken();
  try {
    assert((await call("accounts.list", null)).status === 401);
    assert((await call("accounts.list", "invalid")).status === 401);
    assert(
      (await call(
        "accounts.list",
        "alice-token",
        {},
        "",
        "https://outside.invalid",
      )).status === 403,
    );
    const preflight = await handle(
      new Request(prefix + "calendar-api", {
        method: "OPTIONS",
        headers: { Origin: portal },
      }),
    );
    assert(
      preflight.status === 204 &&
        preflight.headers.get("Access-Control-Allow-Origin") === portal,
    );

    const opened = await call("oauth.begin", "alice-token", {
      provider: "microsoft",
      proof,
    });
    const authorization = new URL((await opened.json()).url);
    assert(authorization.origin === "https://login.microsoftonline.com");
    assert(authorization.searchParams.get("code_challenge_method") === "S256");
    authorizationChallenge = authorization.searchParams.get("code_challenge")!;
    const state = authorization.searchParams.get("state")!;
    const callback = prefix + "calendar-oauth/microsoft?state=" + state +
      "&code=provider-code";
    assert(grants.length === 1 && grants[0].state_hash === await digest(state));
    assert(
      grants[0].proof_hash === await digest(proof) &&
        !JSON.stringify(grants).includes(proof),
    );
    assert(
      (await handleCallback(
        new Request(callback.replace("/microsoft?", "/google?")),
      )).status === 400,
    );
    const response = await handleCallback(new Request(callback));
    assert(
      response.status === 200 &&
        response.headers.get("Cache-Control") === "no-store",
    );
    const page = await response.text();
    const receipt = page.match(/^[-_A-Za-z0-9]{43}$/m)?.[0];
    assert(receipt && !page.includes("provider-code"));
    assert(exchange === 0 && !JSON.stringify(grants).includes("provider-code"));
    assert((await handleCallback(new Request(callback))).status === 400);
    assert(
      (await call("oauth.finish", "bob-token", { proof, receipt })).status ===
        400,
    );
    assert(
      (await call("oauth.finish", "alice-token", {
        proof: randomToken(),
        receipt,
      })).status === 400,
    );
    const attempts = await Promise.all([
      call("oauth.finish", "alice-token", { proof, receipt }),
      call("oauth.finish", "alice-token", { proof, receipt }),
    ]);
    assert(
      attempts.map((result) => result.status).sort().join() === "200,400",
      "The receipt must be consumed once.",
    );
    const account = (await attempts.find((response) =>
      response.ok
    )!.json()).account;
    assert(
      Number(exchange) === 1 && accounts.length === 1 &&
        !JSON.stringify(accounts).includes("fixture-original-refresh"),
    );
    assert(Object.keys(account).sort().join() === "id,label,provider");
    const listAccounts = async () =>
      (await call("accounts.list", "alice-token")).json();
    Deno.env.delete("CALENDAR_GOOGLE_CLIENT_SECRET");
    Deno.env.set("CALENDAR_MICROSOFT_CLIENT_ID", " ");
    const disabled = await listAccounts();
    assert(
      JSON.stringify(disabled.oauthAvailable) ===
          '{"google":false,"microsoft":false}' &&
        JSON.stringify(disabled.items) === JSON.stringify([account]),
    );
    assert(
      (await call("oauth.begin", "alice-token", { provider: "google", proof }))
        .status === 503,
    );
    Deno.env.set(
      "CALENDAR_GOOGLE_CLIENT_SECRET",
      values.CALENDAR_GOOGLE_CLIENT_SECRET,
    );
    const partial = await listAccounts();
    assert(
      JSON.stringify(partial.oauthAvailable) ===
        '{"google":true,"microsoft":false}',
    );
    Deno.env.set(
      "CALENDAR_MICROSOFT_CLIENT_ID",
      values.CALENDAR_MICROSOFT_CLIENT_ID,
    );
    assert(
      JSON.stringify((await listAccounts()).oauthAvailable) ===
        '{"google":true,"microsoft":true}',
    );
    const isolated = await call("accounts.list", "bob-token", {}, "/read");
    assert((await isolated.json()).items.length === 0);
    assert(
      (await call(
        "calendars.list",
        "bob-token",
        { accountId: account.id },
        "/read",
      )).status === 404,
    );
    assert(
      (await call("accounts.disconnect", "alice-token", {
        accountId: account.id,
      }, "/read")).status === 400,
    );
    assert(
      (await call("accounts.disconnect", "bob-token", {
        accountId: account.id,
      })).ok && accounts.length === 1,
    );
    assert(
      (await (await call("accounts.list", "alice-token", {}, "/read")).json())
        .items[0].id === account.id,
    );

    accounts[0].expires_at = "2021-01-01T00:00:00.000Z";
    const first = call("calendars.list", "alice-token", {
      accountId: account.id,
    }, "/read");
    await Promise.race([
      enteredRefresh,
      first.then((result) => {
        throw new Error("Refresh did not start. HTTP " + result.status);
      }),
    ]);
    const competing = await call("calendars.list", "alice-token", {
      accountId: account.id,
    }, "/read");
    assert(
      competing.status === 503 &&
        (await competing.json()).code === "refresh_busy",
    );
    releaseRefresh();
    const firstRead = await first;
    const calendar = (await firstRead.json()).items[0];
    assert(calendar.name === "Main Calendar" && calendar.id !== "live");
    assert(refresh === 1 && providerCalls === 2);
    assert(
      accounts[0].refresh_nonce === null && accounts[0].refresh_until === null,
    );
    assert(!JSON.stringify(accounts).includes("fixture-new-refresh"));
    assert(
      (await call(
        "calendars.list",
        "alice-token",
        { accountId: account.id },
        "/read",
      )).ok && refresh === 1,
    );
    assert(
      (await call("events.list", "alice-token", {
        accountId: account.id,
        calendarId: calendar.id + "x",
      }, "/read")).status === 400,
    );
    assert(
      (await call("accounts.disconnect", "alice-token", {
        accountId: account.id,
      })).ok && Number(accounts.length) === 0,
    );
    const googleProof = randomToken();
    const googleStart = await call("oauth.begin", "bob-token", {
      provider: "google",
      proof: googleProof,
    });
    const googleAuthorization = new URL((await googleStart.json()).url);
    assert(
      googleAuthorization.origin === "https://accounts.google.com" &&
        googleAuthorization.searchParams.get("access_type") === "offline",
    );
    authorizationChallenge = googleAuthorization.searchParams.get(
      "code_challenge",
    )!;
    const googleState = googleAuthorization.searchParams.get("state")!;
    const googleCallback = await handleCallback(
      new Request(
        prefix + "calendar-oauth/google?state=" +
          googleState + "&code=google-code&return_port=0&resource=mail",
      ),
    );
    const googleReceipt = (await googleCallback.text()).match(
      /^[-_A-Za-z0-9]{43}$/m,
    )?.[0];
    assert(
      googleCallback.ok && googleReceipt &&
        !googleCallback.headers.has("Location"),
    );
    const googleGrant = await call("oauth.finish", "bob-token", {
      proof: googleProof,
      receipt: googleReceipt,
    });
    const googleAccount = (await googleGrant.json()).account;
    assert(
      googleGrant.ok && googleAccount.provider === "google" &&
        !JSON.stringify(accounts).includes("fixture-google-refresh"),
    );
    assert(
      (await (await call("accounts.list", "alice-token")).json()).items
        .length === 0,
    );
    const startReturn = async (returnTo: unknown, provider = "google") => {
      const flowProof = randomToken();
      const response = await call("oauth.begin", "bob-token", {
        provider,
        proof: flowProof,
        returnTo,
      });
      assert(response.ok);
      const start = new URL((await response.json()).url);
      const state = start.searchParams.get("state")!;
      const stateHash = await digest(state);
      const row = grants.find((grant) => grant.state_hash === stateHash);
      assert(row?.proof_hash === await digest(flowProof));
      assert(
        start.searchParams.get("redirect_uri") ===
          prefix + "calendar-oauth/" + provider,
      );
      return {
        respond: prefix + "calendar-oauth/" + provider + "?state=" + state,
        proof: flowProof,
        start,
        row,
      };
    };

    const beforeInvalid = grants.length;
    const invalidReturn = await call("oauth.begin", "bob-token", {
      provider: "google",
      proof: randomToken(),
      returnTo: { kind: "loopback", port: 4321, host: "evil.invalid" },
    });
    assert(invalidReturn.status === 400 && grants.length === beforeInvalid);

    const mobile = await startReturn({ kind: "app" });
    assert(mobile.row?.return_port === 0);
    authorizationChallenge = mobile.start.searchParams.get("code_challenge")!;
    const mobileCallback = await handleCallback(
      new Request(
        mobile.respond +
          "&code=google-code&return_port=65535&resource=mail&receipt=provider-receipt",
      ),
    );
    assert(
      mobileCallback.status === 303 &&
        mobileCallback.headers.get("Cache-Control") === "no-store" &&
        mobileCallback.headers.get("Referrer-Policy") === "no-referrer",
    );
    const app = new URL(mobileCallback.headers.get("Location")!);
    const appReceipt = app.searchParams.get("receipt");
    assert(
      app.protocol === "nimbrafork:" && app.hostname === "oauth" &&
        app.pathname === "/complete",
    );
    assert(
      app.searchParams.size === 4 &&
        app.searchParams.get("resource") === "calendar" &&
        app.searchParams.get("provider") === "google" &&
        app.searchParams.get("attempt") ===
          mobile.start.searchParams.get("state"),
    );
    assert(
      appReceipt?.length === 43 && !app.href.includes("google-code") &&
        !app.href.includes("provider-receipt"),
    );
    const mobileReplay = await handleCallback(
      new Request(mobile.respond + "&code=google-code"),
    );
    assert(
      mobileReplay.status === 400 && !mobileReplay.headers.has("Location"),
    );
    assert(
      (await call("oauth.finish", "alice-token", {
        receipt: appReceipt,
        proof: mobile.proof,
      })).status === 400,
    );
    assert(
      (await call("oauth.finish", "bob-token", {
        receipt: appReceipt,
        proof: randomToken(),
      })).status === 400,
    );
    assert(
      (await call("oauth.finish", "bob-token", {
        receipt: appReceipt,
        proof: mobile.proof,
      })).ok,
    );

    const debugStart = await startReturn({ kind: "app-debug" });
    assert(debugStart.row?.return_port === -1);
    const debugDenied = await handleCallback(
      new Request(debugStart.respond + "&error=access_denied&return_port=0"),
    );
    assert(debugDenied.status === 303);
    const debugLocation = new URL(debugDenied.headers.get("Location")!);
    assert(
      debugLocation.protocol === "nimbrafork-debug:" &&
        debugLocation.searchParams.get("cancelled") === "1",
    );

    const desktop = await startReturn(
      { kind: "loopback", port: 65535 },
      "microsoft",
    );
    assert(desktop.row?.return_port === 65535);
    const desktopCallback = await handleCallback(
      new Request(
        desktop.respond +
          "&code=staged-desktop-code&return_port=0&redirect_uri=https%3A%2F%2Fevil.invalid",
      ),
    );
    assert(desktopCallback.status === 303);
    const loopback = new URL(desktopCallback.headers.get("Location")!);
    assert(
      loopback.origin === "http://127.0.0.1:65535" &&
        loopback.pathname === "/nimbra/oauth/complete",
    );
    assert(
      loopback.searchParams.get("provider") === "microsoft" &&
        loopback.searchParams.get("receipt")?.length === 43,
    );
    assert(
      loopback.searchParams.size === 4 &&
        loopback.searchParams.get("attempt") ===
          desktop.start.searchParams.get("state") &&
        !loopback.href.includes("staged-desktop-code"),
    );

    const declined = await startReturn({ kind: "loopback", port: 1024 });
    const wrongProvider = await handleCallback(
      new Request(
        declined.respond.replace("/google?", "/microsoft?") +
          "&error=access_denied",
      ),
    );
    assert(
      wrongProvider.status === 400 && !wrongProvider.headers.has("Location"),
    );
    const cancellation = await handleCallback(
      new Request(declined.respond + "&error=access_denied&return_port=0"),
    );
    const deniedUrl = new URL(cancellation.headers.get("Location")!);
    assert(
      cancellation.status === 303 &&
        deniedUrl.origin === "http://127.0.0.1:1024" &&
        deniedUrl.pathname === "/nimbra/oauth/complete" &&
        deniedUrl.searchParams.get("attempt") ===
          declined.start.searchParams.get("state") &&
        deniedUrl.searchParams.get("cancelled") === "1" &&
        !deniedUrl.searchParams.has("receipt"),
    );
    assert(
      (await handleCallback(
        new Request(declined.respond + "&error=access_denied"),
      )).status === 400,
    );

    const expired = await startReturn({ kind: "app" });
    expired.row!.expires_at = "2021-01-01T00:00:00.000Z";
    const expiredCallback = await handleCallback(
      new Request(expired.respond + "&code=google-code"),
    );
    assert(
      expiredCallback.status === 400 &&
        !expiredCallback.headers.has("Location"),
    );
  } finally {
    releaseRefresh();
    globalThis.fetch = originalFetch;
    for (const [key, value] of previous) {
      if (value === undefined) Deno.env.delete(key);
      else Deno.env.set(key, value);
    }
  }
});

Deno.test("shared OAuth return accepts only fixed app and IPv4 loopback routes", () => {
  assert(parseReturnPort(undefined) === null);
  assert(parseReturnPort({ kind: "app" }) === 0);
  assert(parseReturnPort({ kind: "app-debug" }) === -1);
  assert(parseReturnPort({ kind: "loopback", port: 1024 }) === 1024);
  assert(parseReturnPort({ kind: "loopback", port: 65535 }) === 65535);
  for (
    const value of [
      null,
      "app",
      { kind: "desktop" },
      { kind: "app", port: 0 },
      { kind: "app-debug", url: "https://outside.invalid" },
      { kind: "loopback", port: -1 },
      { kind: "loopback", port: "1024" },
      { kind: "loopback", port: 0 },
      { kind: "loopback", port: 1023 },
      { kind: "loopback", port: 65536 },
      { kind: "loopback", port: 1024.5 },
      { kind: "loopback", port: 1024, host: "127.0.0.2" },
      { kind: "app", url: "https://evil.invalid" },
    ]
  ) {
    try {
      parseReturnPort(value);
      throw new Error("Expected invalid return destination");
    } catch (error) {
      assert(error instanceof TypeError);
    }
  }
  assert(returnResponse(null, "calendar", "google", null, null) === null);
  const receipt = randomToken();
  const attempt = randomToken();
  for (
    const [port, scheme] of [[0, "nimbrafork:"], [
      -1,
      "nimbrafork-debug:",
    ]] as const
  ) {
    for (const receiptValue of [receipt, null]) {
      const callback = returnResponse(
        port,
        "calendar",
        "google",
        receiptValue,
        attempt,
      );
      const destination = new URL(callback!.headers.get("Location")!);
      assert(
        destination.protocol === scheme && destination.host === "oauth" &&
          destination.pathname === "/complete" &&
          destination.searchParams.get("attempt") === attempt,
      );
    }
  }
  const mail = returnResponse(42135, "mail", "microsoft", receipt, attempt);
  assert(
    mail?.status === 303 && mail.headers.get("Location") ===
        `http://127.0.0.1:42135/nimbra/oauth/complete?resource=mail&provider=microsoft&attempt=${attempt}&receipt=${receipt}`,
  );
  for (const [port, value] of [[443, receipt], [0, "a&cancelled=1"]] as const) {
    try {
      returnResponse(port, "calendar", "google", value, attempt);
      throw new Error("Expected invalid return response");
    } catch (error) {
      assert(error instanceof TypeError);
    }
  }
});
