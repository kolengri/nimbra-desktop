import * as oauth from "npm:oauth4webapi@3.8.9";
import { oauthRegistration } from "../_shared/oauth-registration.ts";
import { graphBase } from "./cloud.ts";
import {
  CalendarError,
  json,
  type OAuthName,
  request,
  upstream,
} from "./core.ts";
import { digest, randomToken } from "./secrets.ts";
import {
  type Account,
  type OAuthCredentials,
  openCredentials,
  saveAccount,
  sealCredentials,
  type Store,
  stored,
} from "./store.ts";

const grantAge = 10 * 60_000;
const providerSettings = {
  google: {
    issuer: "https://accounts.google.com",
    authorization_endpoint: "https://accounts.google.com/o/oauth2/v2/auth",
    token_endpoint: "https://oauth2.googleapis.com/token",
    scope:
      "openid email https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly",
  },
  microsoft: {
    issuer: "https://login.microsoftonline.com/common/v2.0",
    authorization_endpoint:
      "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token_endpoint:
      "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    scope: "offline_access User.Read Calendars.ReadWrite",
  },
};

function configuration(provider: OAuthName) {
  const as = providerSettings[provider];
  const registration = oauthRegistration("calendar", provider);
  if (!registration) {
    const name = provider === "google" ? "Google" : "Microsoft";
    throw new CalendarError(
      503,
      "provider_not_configured",
      name + " calendar sign-in has not been enabled by the workspace owner.",
    );
  }
  const client = { client_id: registration.id };
  const secret = oauth.ClientSecretPost(registration.secret);
  return { as, client, secret, redirect: registration.redirect };
}

export function oauthName(value: unknown): OAuthName {
  if (value !== "google" && value !== "microsoft") {
    throw new CalendarError(
      400,
      "invalid_provider",
      "Choose Google or Microsoft.",
    );
  }
  return value;
}

function expiry(token: oauth.TokenEndpointResponse) {
  if (
    typeof token.expires_in !== "number" || token.expires_in <= 0 ||
    token.token_type !== "bearer"
  ) upstream();
  return new Date(Date.now() + token.expires_in * 1000).toISOString();
}

export async function begin(
  store: Store,
  user: string,
  provider: OAuthName,
  proof: string,
  returnPort: number | null,
) {
  const { as, client, redirect } = configuration(provider);
  const state = oauth.generateRandomState();
  const verifier = oauth.generateRandomCodeVerifier();
  const stateHash = await digest(state);
  stored(
    await store.db.from("calendar_grants").delete().eq("user_id", user).lt(
      "expires_at",
      new Date().toISOString(),
    ),
  );
  stored(
    await store.db.from("calendar_grants").insert({
      state_hash: stateHash,
      user_id: user,
      provider,
      proof_hash: await digest(proof),
      return_port: returnPort,
      verifier: await store.secrets.seal(verifier, "verifier:" + stateHash),
      expires_at: new Date(Date.now() + grantAge).toISOString(),
    }),
  );
  const url = new URL(as.authorization_endpoint);
  url.search = new URLSearchParams({
    response_type: "code",
    client_id: client.client_id,
    redirect_uri: redirect,
    state,
    scope: as.scope,
    code_challenge_method: "S256",
    code_challenge: await oauth.calculatePKCECodeChallenge(verifier),
    ...(provider === "google"
      ? { access_type: "offline", prompt: "consent select_account" }
      : { prompt: "select_account" }),
  }).toString();
  return { url: url.href };
}

export async function receive(
  store: Store,
  provider: OAuthName,
  query: URLSearchParams,
) {
  const state = query.get("state");
  if (!state || !opaque(state)) {
    throw new CalendarError(
      400,
      "expired_grant",
      "Start a new calendar connection.",
    );
  }
  const stateHash = await digest(state);
  const { as, client } = configuration(provider);
  let code: string | null;
  try {
    const params = oauth.validateAuthResponse(as, client, query, state);
    code = params.get("code");
    if (!code || code.length > 4096) {
      throw new Error("Missing authorization code.");
    }
  } catch (error) {
    if (
      error instanceof oauth.AuthorizationResponseError &&
      error.error === "access_denied"
    ) {
      code = null;
    } else {
      throw new CalendarError(
        400,
        "invalid_grant",
        "The provider did not return a valid authorization.",
      );
    }
  }
  const receipt = randomToken();
  const row = stored(
    await store.db.from("calendar_grants").update({
      receipt_hash: await digest(receipt),
      result: await store.secrets.seal({ code }, "callback:" + stateHash),
    }).eq("state_hash", stateHash).eq("provider", provider).is(
      "receipt_hash",
      null,
    )
      .gt("expires_at", new Date().toISOString()).select("return_port")
      .maybeSingle(),
  );
  if (!row) {
    throw new CalendarError(
      400,
      "expired_grant",
      "This authorization expired or was already used. Start a new connection.",
    );
  }
  return { receipt, approved: Boolean(code), returnPort: row.return_port };
}

export function opaque(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9_-]{43}$/.test(value);
}

export async function finish(
  store: Store,
  user: string,
  receipt: string,
  proof: string,
) {
  const grant = stored(
    await store.db.from("calendar_grants").delete().eq("user_id", user)
      .eq("receipt_hash", await digest(receipt)).eq(
        "proof_hash",
        await digest(proof),
      )
      .gt("expires_at", new Date().toISOString()).select("*").maybeSingle(),
  );
  if (!grant || !grant.result) {
    throw new CalendarError(
      400,
      "expired_grant",
      "This code expired, was already used, or belongs to another calendar tab.",
    );
  }
  const { code } = await store.secrets.open<{ code: string | null }>(
    grant.result,
    "callback:" + grant.state_hash,
  );
  if (!code) {
    throw new CalendarError(400, "denied", "Calendar access was declined.");
  }
  const verifier = await store.secrets.open<string>(
    grant.verifier,
    "verifier:" + grant.state_hash,
  );
  const { as, client, secret, redirect } = configuration(grant.provider);
  // The token request takes a validated parameter set. The callback was already
  // checked and its encrypted result was bound to this single-use grant.
  const parameters = oauth.validateAuthResponse(
    as,
    client,
    new URLSearchParams({ code }),
  );
  let token: oauth.TokenEndpointResponse;
  try {
    const response = await oauth.authorizationCodeGrantRequest(
      as,
      client,
      secret,
      parameters,
      redirect,
      verifier,
      { signal: AbortSignal.timeout(10_000) },
    );
    token = await oauth.processAuthorizationCodeResponse(as, client, response);
  } catch {
    return upstream(
      "The provider could not complete authorization. Start a new connection.",
    );
  }
  if (!token.refresh_token) {
    throw new CalendarError(
      403,
      "offline_access",
      "The provider did not grant offline access. Reconnect and allow calendar access.",
    );
  }
  const google = grant.provider === "google";
  const required = as.scope.split(" ").filter((scope) =>
    scope.includes("calendar") || scope === "Calendars.ReadWrite"
  );
  if (
    token.scope &&
    required.some((scope) =>
      !token.scope!.toLowerCase().split(" ").includes(scope.toLowerCase())
    )
  ) {
    throw new CalendarError(
      403,
      "provider_permission",
      "Grant the requested calendar permissions and reconnect.",
    );
  }
  const url = google
    ? "https://openidconnect.googleapis.com/v1/userinfo"
    : graphBase + "me?$select=id,displayName,userPrincipalName";
  const profile = await json<
    {
      sub?: string;
      id?: string;
      email?: string;
      userPrincipalName?: string;
      displayName?: string;
    }
  >(
    await request(url, {
      headers: { Authorization: "Bearer " + token.access_token },
    }),
  );
  const subject = google ? profile.sub : profile.id;
  if (!subject) upstream();
  const label =
    (google
      ? profile.email
      : profile.userPrincipalName ?? profile.displayName) ??
      (google ? "Google Calendar" : "Microsoft Calendar");
  return await saveAccount(
    store,
    user,
    grant.provider,
    await digest(subject),
    label,
    { access: token.access_token, refresh: token.refresh_token },
    expiry(token),
  );
}

export async function access(
  store: Store,
  account: Account,
  force = false,
): Promise<string> {
  const previous = await openCredentials<OAuthCredentials>(
    store.secrets,
    account,
  );
  if (!force && Date.parse(account.expires_at!) > Date.now() + 60_000) {
    return previous.access;
  }

  const nonce = crypto.randomUUID();
  const now = new Date();
  const lease = stored(
    await store.db.from("calendar_accounts").update({
      refresh_nonce: nonce,
      refresh_until: new Date(now.getTime() + 30_000).toISOString(),
    }).eq("id", account.id).eq("user_id", account.user_id).eq(
      "credentials",
      account.credentials,
    )
      .or(`refresh_until.is.null,refresh_until.lt.${now.toISOString()}`).select(
        "id",
      ).maybeSingle(),
  );
  if (!lease) {
    throw new CalendarError(
      503,
      "refresh_busy",
      "This account is refreshing. Try again shortly.",
    );
  }

  const matchLease = () =>
    store.db.from("calendar_accounts").update({
      refresh_nonce: null,
      refresh_until: null,
    }).eq("id", account.id).eq("user_id", account.user_id).eq(
      "refresh_nonce",
      nonce,
    );
  try {
    const { as, client, secret } = configuration(oauthName(account.provider));
    let token: oauth.TokenEndpointResponse;
    try {
      const response = await oauth.refreshTokenGrantRequest(
        as,
        client,
        secret,
        previous.refresh,
        {
          signal: AbortSignal.timeout(10_000),
        },
      );
      token = await oauth.processRefreshTokenResponse(as, client, response);
    } catch (error) {
      if (
        error instanceof oauth.ResponseBodyError &&
        error.error === "invalid_grant"
      ) {
        throw new CalendarError(
          403,
          "reconnect",
          "The provider revoked this grant. Reconnect the calendar account.",
        );
      }
      return upstream(
        "The provider could not refresh this account. Try again shortly.",
      );
    }
    const credentials = await sealCredentials(store.secrets, account, {
      access: token.access_token,
      refresh: token.refresh_token ?? previous.refresh,
    });
    const updated = stored(
      await store.db.from("calendar_accounts").update({
        credentials,
        expires_at: expiry(token),
        refresh_nonce: null,
        refresh_until: null,
      }).eq("id", account.id).eq("user_id", account.user_id).eq(
        "refresh_nonce",
        nonce,
      ).select("id").maybeSingle(),
    );
    if (!updated) {
      throw new CalendarError(
        503,
        "refresh_busy",
        "This account was updated. Try again shortly.",
      );
    }
    return token.access_token;
  } finally {
    await matchLease();
  }
}
